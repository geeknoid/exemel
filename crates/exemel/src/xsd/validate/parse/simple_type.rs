//! `xs:simpleType` parsing: atomic/list/union variety resolution and simple-type derivation-cycle checks.

use super::complex_type::*;
use super::facets::*;
use super::*;
use crate::xsd::schema_options::SchemaVersion;
use alloc::vec;

#[cfg(test)]
std::thread_local! {
    static CACHE_PUBLICATIONS: Cell<usize> = const { Cell::new(0) };
}

/// If a simpleType node's variety is `list` or `union`, returns that keyword; else `None` (atomic
/// restriction).
pub(super) fn inline_list_or_union(st: SchemaRef<'_>) -> Option<&'static str> {
    xsd_children(st).find_map(|c| match c.local_name() {
        Some("list") => Some("list"),
        Some("union") => Some("union"),
        _ => None,
    })
}

/// A `restriction` deriving a simpleType may only contain an annotation, an optional single inline
/// simpleType, and facets; its `base` must denote a simple type (not `anyType` or a complex type)
/// (XSTS `SimpleType_w3c/stC003,stC011,stC029,stF007,stF008`).
pub(super) fn check_simple_type_restriction(node: SchemaRef<'_>, ctx: &Ctx) {
    let mut inline = 0usize;
    for c in xsd_children(node) {
        match c.local_name() {
            Some("annotation") => {}
            Some("simpleType") => inline += 1,
            Some(l) if is_facet(l) => {}
            _ => ctx.error("invalid child in a simpleType restriction".to_string()),
        }
    }
    if inline > 1 {
        ctx.error("a simpleType restriction has at most one inline simpleType".to_string());
    }
    match attr(node, "base") {
        None if inline == 0 => {
            ctx.error(
                "a simpleType restriction needs a 'base' or an inline simpleType".to_string(),
            );
        }
        Some(b) => {
            let lref = local_ref(b.trim());
            let key = type_reference_key(ctx, node, &b);
            if (lref == "anyType" && key_ns(&key) == Some(XSD_NS))
                || ctx.complex_types_ns.contains_key(&key)
            {
                ctx.error("a simpleType restriction base must be a simple type".to_string());
            }
            // A user `<restriction base="xs:anySimpleType">` is invalid: the simple ur-type has an
            // absent {variety}, so it cannot be the base of a restriction (only the built-in
            // primitives derive from it, via a special mechanism) (XSTS SimpleType_w3c/stZ005/006,
            // Additional_w3c/addB014/addB064/addB110/addD003). The atomic ur-type `xs:anyAtomicType`
            // is likewise abstract and cannot be a restriction base (XSTS Simple/simple051).
            if lref == "anySimpleType" && key_ns(&key) == Some(XSD_NS) {
                ctx.error("xs:anySimpleType may not be the base of a restriction".to_string());
            }
            if lref == "anyAtomicType" && key_ns(&key) == Some(XSD_NS) {
                ctx.error("xs:anyAtomicType may not be used directly as a base type".to_string());
            }
            // A type derived from xs:NOTATION by restriction is only usable if it specifies an
            // enumeration facet; restricting NOTATION with only other facets yields an unusable type
            // (XSD Datatypes §3.2.19; XSTS Simple/simple094).
            if lref == "NOTATION"
                && key_ns(&key) == Some(XSD_NS)
                && !xsd_children(node).any(|c| is_xsd(c, "enumeration"))
            {
                ctx.error("a restriction of xs:NOTATION requires an enumeration facet".to_string());
            }
            if ctx.ref_is_knowable(node, b.trim())
                && simple_type_final_blocks(ctx, &key, "restriction")
            {
                ctx.error("the base simple type is 'final' for restriction".to_string());
            }
            check_facet_value_lexical(node, builtin_of_key(&key), ctx);
            check_facet_bound_consistency(node, builtin_of_key(&key), ctx);
        }
        None => {}
    }
}

/// Whether the named simple type resolves (directly, or through its restriction chain) to a `union`.
pub(super) fn declared_is_union(ctx: &Ctx, name: &str) -> bool {
    let mut current = name.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        if !ctx.admit_derivation_depth(seen.len()) {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        let location = if current.contains('\u{1f}') {
            ctx.simple_types_ns.get(current.as_str())
        } else {
            ctx.simple_types.get(current.as_str())
        };
        let Some(&(idx, node)) = location else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        let effective = unwrap_inline_simple_restriction(NodeRef::new(ctx.doc(idx), node));
        if xsd_children(effective).any(|c| is_xsd(c, "union")) {
            return true;
        }
        match type_derivation_base(ctx, &current) {
            Some(next) => current = next,
            None => {
                return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
            }
        }
    }
    false
}

/// Whether a type local name names a built-in XSD type, or a simple/complex type known in this
/// schema — used to gate the element-restriction derivation check so it never fires on an
/// unresolvable (e.g. imported) type name.
pub(super) fn type_local_is_known(ctx: &Ctx, local: &str) -> bool {
    !matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
        || ctx.simple_types.contains_key(local)
        || ctx.complex_types.contains_key(local)
}

/// The (named) member type local names of a simple type that is — directly or through its
/// restriction chain (including inline `<xs:simpleType>` bases) — a `union`. In XSD 1.1 every
/// intervening restriction must have no facets (Type Derivation OK (Simple), clause 2.2.4.3).
/// Empty for a non-union type. Inline (anonymous) members contribute nothing to derivation.
pub(super) fn union_member_locals(ctx: &Ctx, name: &str) -> Vec<String> {
    if name.contains('\u{1f}') {
        let mut current = name.to_string();
        let mut seen = BTreeSet::new();
        while seen.insert(current.clone()) {
            if !ctx.admit_derivation_depth(seen.len()) {
                return Vec::new();
            }
            let Some(&(idx, node)) = ctx.simple_types_ns.get(&current) else {
                return Vec::new();
            };
            let Some(effective) = union_member_definition(
                NodeRef::new(ctx.doc(idx), node),
                ctx.version() == SchemaVersion::Xsd11,
            ) else {
                return Vec::new();
            };
            if let Some(union) = xsd_children(effective).find(|&c| is_xsd(c, "union")) {
                return attr(union, "memberTypes").map_or_else(Vec::new, |members| {
                    members
                        .split_whitespace()
                        .map(|name| type_reference_key(ctx, union, name))
                        .collect()
                });
            }
            let Some(base) = type_derivation_base(ctx, &current) else {
                return Vec::new();
            };
            current = base;
        }
        return Vec::new();
    }
    let mut current = local_ref(name).to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        if !ctx.admit_derivation_depth(seen.len()) {
            return Vec::new();
        }
        let Some(&(idx, node)) = ctx.simple_types.get(current.as_str()) else {
            return Vec::new();
        };
        let Some(effective) = union_member_definition(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            ctx.version() == SchemaVersion::Xsd11,
        ) else {
            return Vec::new();
        };
        if let Some(union) = xsd_children(effective).find(|&c| is_xsd(c, "union")) {
            return attr(union, "memberTypes")
                .map(|m| {
                    m.split_whitespace()
                        .map(|t| local_ref(t).to_string())
                        .collect()
                })
                .unwrap_or_default();
        }
        match type_derivation_base(ctx, &current) {
            Some(next) => current = local_ref(&next).to_string(),
            None => return Vec::new(),
        }
    }
    Vec::new()
}

fn union_member_definition(mut node: SchemaRef<'_>, xsd11: bool) -> Option<SchemaRef<'_>> {
    for _ in 0..MAX_COMPILE_DEPTH {
        let Some(restriction) = xsd_children(node).find(|&child| is_xsd(child, "restriction"))
        else {
            return Some(node);
        };
        if xsd11 && xsd_children(restriction).any(|child| child.local_name().is_some_and(is_facet))
        {
            return None;
        }
        if attr(restriction, "base").is_some() {
            return Some(node);
        }
        node = xsd_children(restriction).find(|&child| is_xsd(child, "simpleType"))?;
    }
    None
}

/// A simpleType may only contain a restriction/list/union derivation (XSTS `ComplexType_w3c/ctD009`).
pub(super) fn check_simple_type_children(node: SchemaRef<'_>, ctx: &Ctx) {
    let mut derivations = 0usize;
    let mut foreign = false;
    for c in xsd_children(node) {
        match c.local_name() {
            Some("restriction" | "list" | "union") => derivations += 1,
            Some("annotation") => {}
            _ => foreign = true,
        }
    }
    if derivations != 1 || foreign {
        ctx.error("xs:simpleType must contain exactly one restriction/list/union".to_string());
    }
}

/// `xs:list` needs exactly one of `itemType` / an inline `simpleType`; `xs:union` needs
/// `memberTypes` and/or at least one inline `simpleType` (XSD src-list / src-union).
pub(super) fn check_list_or_union(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    let inline = xsd_children(node)
        .filter(|&c| c.local_name() == Some("simpleType"))
        .count();
    // list/union may only contain an annotation and inline simpleType(s) (XSTS SimpleType_w3c/
    // stD015, stC029); a list has at most one inline member type.
    if xsd_children(node).any(|c| !matches!(c.local_name(), Some("annotation" | "simpleType"))) {
        ctx.error(format!(
            "xs:{local} may only contain an annotation and inline simpleType(s)"
        ));
    }
    match local {
        "list" if attr(node, "itemType").is_some() == (inline > 0) => {
            ctx.error(
                "xs:list needs exactly one of 'itemType' or an inline simpleType".to_string(),
            );
        }
        "list" if inline > 1 => {
            ctx.error("xs:list has at most one inline simpleType".to_string());
        }
        "union"
            if attr(node, "memberTypes").is_none_or(|m| m.split_whitespace().next().is_none())
                && inline == 0 =>
        {
            ctx.error("xs:union needs 'memberTypes' or at least one inline simpleType".to_string());
        }
        _ => {}
    }
    // A list's itemType and a union's memberTypes must denote simple types, never complex ones
    // (XSTS SimpleType_w3c/stJ003, stK003). Each reference is resolved only when its namespace is
    // knowable to this compile.
    {
        if local == "list"
            && let Some(item) = attr(node, "itemType")
            && ctx.ref_is_knowable(node, item.trim())
        {
            let key = type_reference_key(ctx, node, &item);
            if ctx.complex_types_ns.contains_key(&key) {
                ctx.error("xs:list itemType must be a simple type".to_string());
            }
            if simple_type_final_blocks(ctx, &key, "list") {
                ctx.error("xs:list itemType is 'final' for list derivation".to_string());
            }
            // The item type must be atomic or union; `xs:anySimpleType` (·variety· absent),
            // directly or via a facetless restriction chain, is neither (XSD cos-list-of-atomic;
            // XSTS SimpleType_w3c/stZ011). The abstract atomic ur-type `xs:anyAtomicType` is also
            // not a usable item type (XSTS Simple/simple052).
            if (key_ns(&key) == Some(XSD_NS) && key_local(&key) == "anySimpleType")
                || (ctx.type_locals_unambiguous()
                    && resolves_to_any_simple_type(ctx, &item, &mut BTreeSet::new()))
            {
                ctx.error("xs:list itemType may not be xs:anySimpleType".to_string());
            }
            if key_ns(&key) == Some(XSD_NS) && key_local(&key) == "anyAtomicType" {
                ctx.error("xs:list itemType may not be xs:anyAtomicType".to_string());
            }
            // xs:NOTATION may not be used directly (only a type derived from it by restriction with
            // an enumeration facet) (XSD Datatypes §3.2.19; XSTS Simple/simple092).
            if key_ns(&key) == Some(XSD_NS) && key_local(&key) == "NOTATION" {
                ctx.error("xs:NOTATION may not be used directly as a list itemType".to_string());
            }
        }
        if local == "union"
            && let Some(members) = attr(node, "memberTypes")
        {
            let knowable = |m: &&str| ctx.ref_is_knowable(node, m.trim());
            if members.split_whitespace().filter(knowable).any(|m| {
                ctx.complex_types_ns
                    .contains_key(&type_reference_key(ctx, node, m))
            }) {
                ctx.error("xs:union memberTypes must be simple types".to_string());
            }
            // The abstract ur-types may not be union member types in XSD 1.1 (XSTS Simple/simple053);
            // XSD 1.0 permitted an `xs:anySimpleType` member (XSTS SimpleType_w3c/stE053 valid in 1.0).
            if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
                && members.split_whitespace().filter(knowable).any(|m| {
                    let key = type_reference_key(ctx, node, m);
                    key_ns(&key) == Some(XSD_NS)
                        && matches!(key_local(&key), "anyAtomicType" | "anySimpleType")
                })
            {
                ctx.error("xs:union memberTypes may not be an abstract ur-type".to_string());
            }
            if members
                .split_whitespace()
                .filter(knowable)
                .any(|m| simple_type_final_blocks(ctx, &type_reference_key(ctx, node, m), "union"))
            {
                ctx.error("an xs:union member type is 'final' for union derivation".to_string());
            }
        }
    }
}

/// Whether the named simple type `name` reaches `target_local` through a chain of `xs:restriction`
/// `base` steps (i.e. it derives from that type by restriction). Supports both expanded (`\u{1f}`)
/// keys and legacy local names.
pub(super) fn simple_restriction_reaches(
    ctx: &Ctx,
    name: &str,
    target_local: &str,
    visited: &mut BTreeSet<String>,
) -> bool {
    if name.contains('\u{1f}') || target_local.contains('\u{1f}') {
        let mut current = name.to_string();
        loop {
            if ctx.depth_exhausted.get() || !visited.insert(current.clone()) {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                    false;
            }
            if visited.len() > MAX_COMPILE_DEPTH {
                ctx.depth_exhausted.set(true);
                ctx.error(format!(
                    "simple-type ancestry exceeds {MAX_COMPILE_DEPTH} levels"
                ));
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                    false;
            }
            if key_ns(&current) == Some(XSD_NS) && key_ns(target_local) == Some(XSD_NS) {
                let d = BuiltIn::resolve(key_local(&current));
                let b = BuiltIn::resolve(key_local(target_local));
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "builtin_derived_from returns false whenever either operand is BuiltIn::Unsupported and d != b.")]
                let known = d != BuiltIn::Unsupported && b != BuiltIn::Unsupported;
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "builtin_derived_from returns false whenever either operand is BuiltIn::Unsupported and d != b.")]
                let distinct_known = known && d != b;
                if distinct_known && builtin_derived_from(d, b) {
                    return true;
                }
            }
            let Some(&(idx, node)) = ctx.simple_types_ns.get(&current) else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                    false;
            };
            let effective = unwrap_inline_simple_restriction(NodeRef::new(
                ctx.doc(idx) as &dyn Navigator,
                node,
            ));
            let Some(restriction) = xsd_children(effective)
                .find(|c| matches!(c.local_name(), Some("restriction" | "list" | "union")))
                .filter(|c| c.local_name() == Some("restriction"))
            else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                    false;
            };
            let Some(base) = attr(restriction, "base") else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                    false;
            };
            let base_key = type_reference_key(ctx, restriction, &base);
            if base_key == target_local {
                return true;
            }
            current = base_key;
        }
    }
    let mut name = CompactString::new(name);
    // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "This ancestry loop exits only through function-level returns; its never-produced expression value cannot be negated")]
    loop {
        let lref = local_ref(&name);
        if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring visited and depth guards repeats cyclic simple-type restrictions until timeout")]
        ctx.depth_exhausted.get() || !visited.insert(lref.to_string()) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
        if visited.len() > MAX_COMPILE_DEPTH {
            ctx.depth_exhausted.set(true);
            ctx.error(format!(
                "simple-type ancestry exceeds {MAX_COMPILE_DEPTH} levels"
            ));
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
        let Some(&(idx, node)) = ctx.simple_types.get(lref) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        };
        let effective =
            unwrap_inline_simple_restriction(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node));
        let Some(base) = xsd_children(effective)
            .find(|c| matches!(c.local_name(), Some("restriction" | "list" | "union")))
            .filter(|c| c.local_name() == Some("restriction"))
            .and_then(|c| attr(c, "base"))
        else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        };
        if local_ref(&base) == target_local {
            return true;
        }
        name = base;
    }
}

/// Whether a type reference denotes `xs:anySimpleType`, directly or through a chain of restrictions
/// whose `base` ultimately reaches it (its ·variety· is "absent"). Conservative: an inline (no
/// `base` attribute) or `list`/`union` member stops the walk without flagging.
pub(super) fn resolves_to_any_simple_type(
    ctx: &Ctx,
    name: &str,
    visited: &mut BTreeSet<String>,
) -> bool {
    local_ref(name) == "anySimpleType"
        || simple_restriction_reaches(ctx, name, "anySimpleType", visited)
}

/// Whether a referenced simple type's `final` attribute blocks the given derivation `method`
/// (`restriction`/`list`/`union`) (XSD Derivation Valid; XSTS `SimpleType_w3c/stZ003+`). Import-free.
/// `name` is an expanded type key, as [`type_reference_key`] returns.
pub(super) fn simple_type_final_blocks(ctx: &Ctx, name: &str, method: &str) -> bool {
    let Some(&(idx, node)) = ctx.simple_types_ns.get(name) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let doc = ctx.doc(idx);
    // An explicit `final` on the type, else the schema's `finalDefault`.
    let Some(final_attr) = attr(NodeRef::new(doc as &dyn Navigator, node), "final").or_else(|| {
        doc.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .and_then(|root| attr(root, "finalDefault"))
    }) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let f = final_attr.trim();
    f == "#all" || f.split_whitespace().any(|t| t == method)
}

pub(super) fn parse_simple_type(node: SchemaRef<'_>, ctx: &Ctx) -> SimpleType {
    let st = parse_shared_simple_type(node, ctx);
    if !ctx.charge_simple_type_copy(&st) {
        return SimpleType::atomic(BuiltIn::String);
    }
    (*st).clone()
}

pub(super) fn parse_shared_simple_type(node: SchemaRef<'_>, ctx: &Ctx) -> Rc<SimpleType> {
    let Some(_depth) = ctx.enter_type(node) else {
        // Recursion limit hit (e.g. a `restriction base` that resolves to itself): stop and treat
        // the type as a plain string rather than overflowing the stack. An *acyclic* over-deep
        // descent is recorded as a schema error by `enter_type`, so this placeholder can never
        // silently drop the chain's facets.
        return Rc::new(SimpleType::atomic(BuiltIn::String));
    };
    let key = ctx.parsing.borrow().last().copied().filter(|(index, _)| {
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "The enter_type guard just pushed this index: docs.iter().position yields strictly less than docs.len(), and a foreign document uses usize::MAX; a nonzero-sized Vec cannot have usize::MAX elements, so equality with docs.len() is unreachable")]
        *index < ctx.docs.len()
    });
    let hit = key.and_then(|key| ctx.simple_type_cache.borrow().get(&key).cloned());
    let cache_miss = hit.is_none();
    let start = ctx.depth.get();
    let previous_peak = ctx.type_peak_depth.replace(start);
    let cycle_failures = ctx.type_cycle_failures.get();
    let st = if let Some((st, span)) = hit {
        if ctx.admit_cached_type_depth(span) {
            st
        } else {
            Rc::new(SimpleType::atomic(BuiltIn::String))
        }
    } else {
        let mut st = parse_simple_type_inner(node, ctx);
        model_storage::simple(&mut st);
        Rc::new(st)
    };
    let deepest = ctx.type_peak_depth.get();
    ctx.type_peak_depth.set(previous_peak.max(deepest));
    if cache_miss
        && !ctx.resource_exhausted()
        && ctx.type_cycle_failures.get() == cycle_failures
        && let Some(key) = key
    {
        ctx.simple_type_cache
            .borrow_mut()
            .insert(key, (Rc::clone(&st), deepest - start + 1));
        #[cfg(test)]
        CACHE_PUBLICATIONS.with(|count| count.set(count.get() + 1));
    }
    st
}

#[expect(
    clippy::too_many_lines,
    reason = "each simple-type variety has distinct representation constraints"
)]
fn parse_simple_type_inner(node: SchemaRef<'_>, ctx: &Ctx) -> SimpleType {
    if let Some(restriction) = xsd_children(node).find(|&c| is_xsd(c, "restriction")) {
        let base = attr(restriction, "base");
        let (variety, base_facets, base_id_kind, base_key) = if let Some(inline) =
            xsd_children(restriction).find(|&c| is_xsd(c, "simpleType"))
        {
            let st = parse_simple_type(inline, ctx);
            (st.variety, st.facets, st.id_kind, st.base)
        } else if let Some(base) = base.as_deref()
            && !base_is_builtin(restriction, base)
            && let Some((bidx, bnode)) = redefine_original_simple_type(ctx, restriction, base)
                .or_else(|| simple_type_loc(ctx, restriction, base))
        {
            let st = parse_simple_type(NodeRef::new(ctx.doc(bidx) as &dyn Navigator, bnode), ctx);
            let key = type_reference_key(ctx, restriction, base);
            (st.variety, st.facets, st.id_kind, Some(key.into()))
        } else {
            let name = base.as_deref().unwrap_or("xs:string");
            let key = type_reference_key(ctx, restriction, name);
            let builtin = key_ns(&key) == Some(XSD_NS);
            let recorded_base = base.as_deref().map(|_| CompactString::from(key.as_str()));
            (
                SimpleVariety::Atomic(if builtin {
                    BuiltIn::resolve(key_local(&key))
                } else {
                    BuiltIn::Unsupported
                }),
                Facets::default(),
                if builtin {
                    builtin_id_kind(key_local(&key))
                } else {
                    IdKind::None
                },
                recorded_base,
            )
        };
        let own_facets = parse_facets(restriction, ctx);
        let base_builtin = match variety {
            SimpleVariety::Atomic(bi) => {
                validate_facet_values_against_base(bi, restriction, ctx);
                Some(bi)
            }
            _ => None,
        };
        // Facet applicability is checked only against a base that *directly* names a built-in (not
        // a user type, whose resolved primitive can be unreliable in the self-referential
        // schema-for-schemas), so no valid restriction is rejected.
        if let Some(bn) = base.as_deref() {
            let local = local_ref(bn);
            let direct = BuiltIn::resolve(bn);
            if !matches!(direct, BuiltIn::Unsupported)
                && !ctx.simple_types.contains_key(local)
                && !ctx.complex_types.contains_key(local)
            {
                check_facet_applicability(direct, restriction, ctx);
            }
        }
        // Facets applicable to a list or union variety are restricted: a list admits only
        // length-family, pattern, enumeration and whiteSpace; a union only pattern and enumeration
        // (XSD Datatypes §4.1.5/§4.2; XSTS SimpleType_w3c/stF018,stF019,stF024).
        match &variety {
            SimpleVariety::List(_) => check_variety_facets(restriction, ctx, true),
            SimpleVariety::Union(_) => check_variety_facets(restriction, ctx, false),
            SimpleVariety::Atomic(_) => {}
        }
        check_facet_consistency(&own_facets, base_builtin, ctx);
        check_facet_restriction(&own_facets, &base_facets, base_builtin, ctx);
        // A base facet marked `fixed` may not be given a different value by this restriction.
        if base
            .as_deref()
            .is_some_and(|b| ctx.ref_is_knowable(restriction, b.trim()))
        {
            check_fixed_facet_override(restriction, base.as_deref(), ctx);
        }
        let mut facets = merge_facets(base_facets, own_facets);
        if let Some(base) = base_builtin {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This optional cache stores pure parsed bounds; check_range reconstructs the same ordered values from the unchanged facet strings when the cache is absent.")]
            facets.prepare_ordered_range(base);
        }
        return SimpleType {
            variety,
            facets,
            id_kind: base_id_kind,
            base: base_key,
        };
    }
    if let Some(list) = xsd_children(node).find(|&c| is_xsd(c, "list")) {
        let item = if let Some(ty) = attr(list, "itemType") {
            simple_type_reference(ctx, list, &ty)
        } else if let Some(st) = xsd_children(list).find(|&c| is_xsd(c, "simpleType")) {
            SimpleRef::Inline(parse_shared_simple_type(st, ctx))
        } else {
            SimpleRef::Inline(ctx.model_pool.default_string())
        };
        // The item type of a list must not itself be a list (XSD cos-list-of-atomic; XSTS
        // SimpleType_w3c/stJ019). Resolved only when the item type's namespace is knowable.
        if simple_ref_is_knowable(&item, list, ctx) && simple_ref_is_list(&item, ctx) {
            ctx.error("the item type of an xs:list may not itself be a list".to_string());
        }
        // A list of xs:ID declares each item as an ID; a list of xs:IDREF is (the value space of)
        // xs:IDREFS. Recover the item's identity kind so the tokens participate in ID validation.
        let item_kind = simple_ref_id_kind(&item, ctx);
        let id_kind = list_id_kind(item_kind);
        return SimpleType {
            variety: SimpleVariety::List(Box::new(item)),
            facets: Facets::default(),
            id_kind,
            base: None,
        };
    }

    if let Some(union) = xsd_children(node).find(|&c| is_xsd(c, "union")) {
        let mut members: Vec<SimpleRef> = Vec::new();
        if let Some(names) = attr(union, "memberTypes") {
            for name in names.split_whitespace() {
                members.push(simple_type_reference(ctx, union, name));
            }
        }
        for st in xsd_children(union).filter(|&c| is_xsd(c, "simpleType")) {
            members.push(SimpleRef::Inline(parse_shared_simple_type(st, ctx)));
        }
        return SimpleType {
            variety: SimpleVariety::Union(members),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
    }
    SimpleType::atomic(BuiltIn::String)
}

/// Whether a simple-type reference resolves to the list variety (used to reject a list whose item
/// type is itself a list). Named references to built-ins or imported types resolve to non-list.
/// The identity kind a list acquires from its item type: a list of `xs:ID` declares each item as an
/// ID, a list of `xs:IDREF` is (the value space of) `xs:IDREFS`, and so on.
fn list_id_kind(item: IdKind) -> IdKind {
    match item {
        IdKind::Id => IdKind::Ids,
        IdKind::IdRef => IdKind::IdRefs,
        IdKind::Entity => IdKind::Entities,
        _ => IdKind::None,
    }
}

/// Whether a simple-type reference can be resolved without risk of a false positive: an inline type
/// is always known, a named one only when its namespace is loaded by this compile.
fn simple_ref_is_knowable(sr: &SimpleRef, at: SchemaRef<'_>, ctx: &Ctx) -> bool {
    match sr {
        SimpleRef::Named(ty) => {
            if ty.contains('\u{1f}') {
                ctx.ns_is_knowable(key_ns(ty))
            } else {
                ctx.ref_is_knowable(at, ty.trim())
            }
        }
        SimpleRef::Inline(_) => true,
    }
}

/// Whether a list item type is itself a list. A named item is an expanded key from
/// [`simple_type_reference`], so it resolves through the expanded-name table only.
fn simple_ref_is_list(sr: &SimpleRef, ctx: &Ctx) -> bool {
    match sr {
        SimpleRef::Inline(st) => matches!(st.variety, SimpleVariety::List(_)),
        SimpleRef::Named(name) => {
            ctx.simple_types_ns
                .get(name.as_str())
                .is_some_and(|&(idx, node)| {
                    matches!(
                        parse_simple_type(NodeRef::new(ctx.doc(idx), node), ctx).variety,
                        SimpleVariety::List(_)
                    )
                })
        }
    }
}

/// A simple type must not be defined (transitively) in terms of itself through its `restriction`
/// base, `list` item type, or `union` member types (XSD src-simple-type / no circular type
/// definitions; XSTS `union/s3_16_2si*`). The single-successor [`check_type_cycles`] follows only
/// the restriction/extension base, so a cycle that runs through a `union memberTypes` or `list
/// itemType` edge is missed; this pass follows every edge.
///
/// Edges are resolved namespace-aware to `(document, node)` identities, so this runs even when the
/// schema imports another namespace: a same-local-name type in a different namespace is a different
/// node and cannot forge a phantom cycle, regardless of imports.
///
/// Each reachable definition is expanded once, charged to the component-expansion budget, and the
/// strongly connected component pass finds every cycle in one linear walk.
pub(super) fn check_simple_type_cycles(ctx: &Ctx) {
    let mut index: BTreeMap<Loc, usize> = BTreeMap::new();
    let mut nodes: Vec<Loc> = Vec::new();
    let mut intern = |loc: Loc, nodes: &mut Vec<Loc>| {
        *index.entry(loc).or_insert_with(|| {
            nodes.push(loc);
            nodes.len() - 1
        })
    };
    for &loc in ctx.simple_types_ns.values() {
        intern(loc, &mut nodes);
    }
    let starts = nodes.len();
    let mut offsets = vec![0];
    let mut edges = Vec::new();
    let mut next = 0;
    while let Some(&(idx, handle)) = nodes.get(next) {
        next += 1;
        if !ctx.charge_expansions(1) {
            return;
        }
        let successors = simple_type_successors(ctx, idx, NodeRef::new(ctx.doc(idx), handle));
        if !ctx.charge_expansions(successors.len()) {
            return;
        }
        for succ in successors {
            edges.push(intern(succ, &mut nodes));
        }
        offsets.push(edges.len());
    }
    let cyclic = cyclic_nodes(nodes.len(), |node, targets| {
        targets.extend_from_slice(&edges[offsets[node]..offsets[node + 1]]);
    });
    for (&(idx, handle), _) in nodes[..starts]
        .iter()
        .zip(cyclic)
        .filter(|(_, cyclic)| *cyclic)
    {
        let node = NodeRef::new(ctx.doc(idx), handle);
        // A self-reference under xs:redefine denotes the original definition, not a cycle.
        if node
            .parent()
            .is_some_and(|p| p.local_name() == Some("redefine"))
        {
            continue;
        }
        let name = attr(node, "name").unwrap_or_default();
        ctx.error(format!(
            "simple type {name:?} is defined in terms of itself"
        ));
    }
}

#[cfg(test)]
std::thread_local! {
    /// How many definitions [`simple_type_successors`] has expanded on this thread.
    static SIMPLE_TYPE_EXPANSIONS: Cell<usize> = const { Cell::new(0) };
}

/// The user-defined simple types that `name`'s definition references through a *forced* edge.
///
/// A forced edge is a `restriction`/`list` `base`/`itemType`, or a `union memberTypes` **only when
/// the union has a single member**. A multi-member union has a potential valid resolution through
/// its other members, so it is not treated as forcing a cycle: that keeps the disputed valid
/// circular-union `SimpleType_w3c/stE110` from being rejected while still catching the purely
/// circular `union/s3_16_2si01/02/04/05`.
pub(super) fn simple_type_successors(ctx: &Ctx, idx: usize, node: SchemaRef<'_>) -> Vec<Loc> {
    #[cfg(test)]
    SIMPLE_TYPE_EXPANSIONS.with(|expansions| expansions.set(expansions.get().saturating_add(1)));
    let mut out = Vec::new();
    let push_local = |v: &str, at: SchemaRef<'_>, out: &mut Vec<Loc>| {
        if let Some(target) = resolve_user_type_loc(ctx, idx, at, v)
            && NodeRef::new(ctx.doc(target.0), target.1).local_name() == Some("simpleType")
        {
            out.push(target);
        }
    };
    for d in node.descendants_and_self() {
        match d.local_name() {
            Some("union") => {
                // Every member type is a successor for cycle detection: a union that transitively
                // includes itself (directly or through another union/derivation) is invalid
                // regardless of how many members it has (XSTS Simple/simple017-020). Inline member
                // simpleTypes are reached by the `descendants_and_self` walk below.
                if let Some(member_tokens) = attr(d, "memberTypes") {
                    for v in member_tokens.split_whitespace() {
                        push_local(v, d, &mut out);
                    }
                }
            }
            _ => {
                for a in ["base", "itemType"] {
                    if let Some(v) = attr(d, a) {
                        push_local(&v, d, &mut out);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::format_push_string,
        clippy::panic,
        clippy::unwrap_used,
        clippy::useless_format,
        reason = "test code"
    )]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn zero_dec11_cycle_successors_scan_base_before_item_type_even_for_malformed_inputs() {
        let mut ctx = ctx_with_types(
            "<xs:simpleType name='A'><xs:restriction base='xs:string'/></xs:simpleType><xs:simpleType name='B'><xs:restriction base='xs:int'/></xs:simpleType><xs:simpleType name='Bad'><xs:restriction base='A' itemType='B'/></xs:simpleType>",
        );
        register_top_level(&mut ctx, 0);
        let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 2));
        let successors = simple_type_successors(&ctx, 0, node);
        let names: Vec<_> = successors
            .iter()
            .map(|&(index, handle)| {
                attr(NodeRef::new(ctx.doc(index), handle), "name").expect("named type")
            })
            .collect();
        assert_eq!(names, ["A", "B"]);
    }

    #[test]
    fn dec10_late_simple_type_copy_admission_is_separate_from_shared_parsing() {
        let body = "<xs:simpleType name='S'><xs:restriction base='xs:int'/></xs:simpleType>";
        let probe = ctx_with_types(body);
        let simple =
            parse_shared_simple_type(NodeRef::new(probe.doc(0), top_level(&probe, 0)), &probe);
        assert!(matches!(
            simple.variety,
            SimpleVariety::Atomic(BuiltIn::Int)
        ));
        let parsing_work = probe.component_expansions.get();
        assert!(!probe.resource_exhausted());
        for extra in [0, 1] {
            let mut context = ctx_with_types(body);
            context.options = context
                .options
                .with_max_component_expansions(parsing_work + extra);
            let simple = parse_simple_type(
                NodeRef::new(context.doc(0), top_level(&context, 0)),
                &context,
            );
            assert_eq!(context.resource_exhausted(), extra == 0);
            assert!(matches!(
                simple.variety,
                SimpleVariety::Atomic(base) if base == if extra == 0 { BuiltIn::String } else { BuiltIn::Int }
            ));
        }
    }

    #[test]
    fn campaign_simple_type_final_lists_and_direct_ur_references_keep_their_shortcuts() {
        for (final_value, restriction, list, union) in [
            ("#all", true, true, true),
            ("restriction list", true, true, false),
            ("union", false, false, true),
        ] {
            let mut ctx = ctx_with_types(&format!(
                r#"<xs:simpleType name="T" final="{final_value}"><xs:restriction base="xs:string"/></xs:simpleType>"#
            ));
            register_top_level(&mut ctx, 0);
            for (method, blocked) in [
                ("restriction", restriction),
                ("list", list),
                ("union", union),
            ] {
                assert_eq!(
                    simple_type_final_blocks(&ctx, &expanded_key(None, "T"), method),
                    blocked
                );
            }
        }
        let ctx = ctx_with_types("");
        let mut visited = BTreeSet::new();
        assert!(resolves_to_any_simple_type(
            &ctx,
            "xs:anySimpleType",
            &mut visited
        ));
        assert_eq!(
            visited.len(),
            0,
            "a direct ur reference needs no user-type traversal"
        );
        assert!(!simple_restriction_reaches(
            &ctx,
            &expanded_key(Some(XSD_NS), "string"),
            &expanded_key(Some(XSD_NS), "int"),
            &mut visited,
        ));
    }

    #[test]
    fn campaign_expanded_simple_reference_knowability_uses_its_encoded_namespace() {
        let mut ctx = ctx_with_types("");
        ctx.imports_present = true;
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        assert!(!simple_ref_is_knowable(
            &SimpleRef::Named(expanded_key(Some("urn:unloaded"), "T").into()),
            root,
            &ctx
        ));
        assert!(simple_ref_is_knowable(
            &SimpleRef::Named(expanded_key(None, "T").into()),
            root,
            &ctx
        ));
    }

    #[test]
    fn campaign_shared_simple_models_compact_before_caching_and_preserve_deep_sibling_work() {
        let ctx = ctx_with_types(
            "<xs:simpleType name='A0'><xs:restriction base='A1'/></xs:simpleType>\
             <xs:simpleType name='A1'><xs:restriction base='A2'/></xs:simpleType>\
             <xs:simpleType name='A2'><xs:restriction base='A3'/></xs:simpleType>\
             <xs:simpleType name='A3'><xs:restriction base='xs:string'/></xs:simpleType>\
             <xs:simpleType name='Short'><xs:restriction base='xs:string'/></xs:simpleType>\
             <xs:simpleType name='U'><xs:union memberTypes='xs:string xs:int xs:boolean'/></xs:simpleType>",
        );
        let first = top_level(&ctx, 0);
        let _ = parse_shared_simple_type(NodeRef::new(ctx.doc(0), first), &ctx);
        let peak = ctx.type_peak_depth.get();
        assert!(peak >= 4);
        let _ = parse_shared_simple_type(NodeRef::new(ctx.doc(0), top_level(&ctx, 4)), &ctx);
        assert_eq!(ctx.type_peak_depth.get(), peak);
        let node = top_level(&ctx, 5);
        let union = parse_shared_simple_type(NodeRef::new(ctx.doc(0), node), &ctx);
        let SimpleVariety::Union(members) = &union.variety else {
            panic!("expected union")
        };
        assert_eq!(members.len(), 3);
        assert_eq!(members.capacity(), members.len());
        CACHE_PUBLICATIONS.with(|count| count.set(0));
        let hit = parse_shared_simple_type(NodeRef::new(ctx.doc(0), node), &ctx);
        assert!(Rc::ptr_eq(&union, &hit));
        assert_eq!(CACHE_PUBLICATIONS.with(Cell::get), 0);
        assert!(!ctx.resource_exhausted());
    }

    #[test]
    fn campaign_exhausted_simple_type_misses_do_not_publish_partial_models() {
        let mut ctx = ctx_with_types(
            "<xs:simpleType name='A'><xs:restriction base='B'/></xs:simpleType>\
             <xs:simpleType name='B'><xs:restriction base='xs:string'/></xs:simpleType>",
        );
        ctx.options = ctx.options.with_max_component_expansions(1);
        let _ = parse_shared_simple_type(NodeRef::new(ctx.doc(0), top_level(&ctx, 0)), &ctx);
        assert!(ctx.resource_exhausted());
        assert!(ctx.simple_type_cache.borrow().is_empty());
    }

    #[test]
    fn campaign_exhausted_simple_type_hits_do_not_replace_the_healthy_cached_model() {
        let ctx = ctx_with_types(
            "<xs:simpleType name='A'><xs:restriction base='B'/></xs:simpleType>\
             <xs:simpleType name='B'><xs:restriction base='xs:string'><xs:pattern value='x+'/></xs:restriction></xs:simpleType>",
        );
        let node = top_level(&ctx, 0);
        let healthy = parse_shared_simple_type(NodeRef::new(ctx.doc(0), node), &ctx);
        let (cached, span) = ctx.simple_type_cache.borrow()[&(0, node)].clone();
        assert!(Rc::ptr_eq(&healthy, &cached));
        assert!(span > 1);
        ctx.depth.set(MAX_COMPILE_DEPTH - 1);
        let rejected = parse_shared_simple_type(NodeRef::new(ctx.doc(0), node), &ctx);
        assert!(ctx.resource_exhausted());
        assert!(!Rc::ptr_eq(&healthy, &rejected));
        let cache = ctx.simple_type_cache.borrow();
        let (retained, retained_span) = &cache[&(0, node)];
        assert!(Rc::ptr_eq(&healthy, retained));
        assert_eq!(*retained_span, span);
    }

    #[test]
    fn latest_list_item_ur_names_are_checked_by_namespace_even_with_ambiguous_locals() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:u="urn:one"><xs:simpleType name="anySimpleType"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="anyAtomicType"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="NOTATION"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="L0"><xs:list itemType="u:anySimpleType"/></xs:simpleType><xs:simpleType name="L1"><xs:list itemType="u:anyAtomicType"/></xs:simpleType><xs:simpleType name="L2"><xs:list itemType="u:NOTATION"/></xs:simpleType></xs:schema>"#;
        let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="anySimpleType"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#;
        let documents = [source, other]
            .into_iter()
            .map(|xml| Document::parse(StringEventReader::from_str(xml)).unwrap())
            .collect();
        let mut ctx = empty_ctx(documents);
        ctx.doc_effective_ns[0] = Some("urn:one".into());
        ctx.doc_effective_ns[1] = Some("urn:two".into());
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        assert!(!ctx.type_locals_unambiguous());
        for node in ctx
            .doc(0)
            .root()
            .descendants()
            .filter(|&node| is_xsd(node, "list"))
        {
            check_list_or_union(node, &ctx, "list");
        }
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_simple_ancestry_overflow_returns_false_with_the_exact_diagnostic() {
        let mut body = String::new();
        for index in 0..=MAX_COMPILE_DEPTH {
            let base = if index == MAX_COMPILE_DEPTH {
                "xs:string".to_string()
            } else {
                format!("T{}", index + 1)
            };
            body.push_str(&format!(
                r#"<xs:simpleType name="T{index}"><xs:restriction base="{base}"/></xs:simpleType>"#
            ));
        }
        let xml =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        assert!(!simple_restriction_reaches(
            &ctx,
            "T0",
            "anySimpleType",
            &mut BTreeSet::new()
        ));
        assert!(ctx.depth_exhausted.get());
        assert_eq!(
            *ctx.errors.borrow(),
            vec![format!(
                "simple-type ancestry exceeds {MAX_COMPILE_DEPTH} levels"
            )]
        );
    }

    #[test]
    fn gamma_simple_type_expanded_ancestry_union_depth_and_base_key() {
        // union_member_locals distinguishes XSD 1.0 vs XSD 1.1 on faceted union restrictions.
        let faceted_union = r#"<xs:simpleType name="U"><xs:restriction><xs:simpleType><xs:union memberTypes="xs:int xs:string"/></xs:simpleType><xs:pattern value=".*"/></xs:restriction></xs:simpleType>"#;
        let mut ctx10 = ctx_with_types(faceted_union);
        register_top_level(&mut ctx10, 0);
        ctx10.options = ctx10
            .options
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        assert_eq!(union_member_locals(&ctx10, "U").len(), 2);
        assert_eq!(
            union_member_locals(&ctx10, &expanded_key(None, "U")).len(),
            2
        );
        let mut ctx11 = ctx_with_types(faceted_union);
        register_top_level(&mut ctx11, 0);
        ctx11.options = ctx11
            .options
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd11);
        assert_eq!(union_member_locals(&ctx11, "U"), Vec::<String>::new());
        assert_eq!(
            union_member_locals(&ctx11, &expanded_key(None, "U")),
            Vec::<String>::new()
        );

        // union_member_definition enforces MAX_COMPILE_DEPTH and handles missing inline simpleType.
        let make_nested_union = |wrappers: usize| {
            let mut xml = String::from(r#"<xs:simpleType name="N">"#);
            for _ in 0..wrappers {
                xml.push_str("<xs:restriction><xs:simpleType>");
            }
            xml.push_str(r#"<xs:union memberTypes="xs:int"/>"#);
            for _ in 0..wrappers {
                xml.push_str("</xs:simpleType></xs:restriction>");
            }
            xml.push_str("</xs:simpleType>");
            xml
        };
        let ok_ctx = ctx_with_types(&make_nested_union(MAX_COMPILE_DEPTH - 1));
        assert!(
            union_member_definition(NodeRef::new(ok_ctx.doc(0), top_level(&ok_ctx, 0)), false)
                .is_some()
        );
        let deep_ctx = ctx_with_types(&make_nested_union(MAX_COMPILE_DEPTH));
        assert!(
            union_member_definition(
                NodeRef::new(deep_ctx.doc(0), top_level(&deep_ctx, 0)),
                false
            )
            .is_none()
        );
        let empty_r_ctx =
            ctx_with_types(r#"<xs:simpleType name="E"><xs:restriction/></xs:simpleType>"#);
        assert!(
            union_member_definition(
                NodeRef::new(empty_r_ctx.doc(0), top_level(&empty_r_ctx, 0)),
                false
            )
            .is_none()
        );

        // parse_simple_type records the expanded base key on named user restrictions.
        let base_ctx = ctx_with_types(
            r#"<xs:simpleType name="Base"><xs:restriction base="xs:string"/></xs:simpleType>
               <xs:simpleType name="Sub"><xs:restriction base="Base"/></xs:simpleType>"#,
        );
        let parsed = parse_simple_type(
            NodeRef::new(base_ctx.doc(0), top_level(&base_ctx, 1)),
            &base_ctx,
        );
        assert_eq!(
            parsed.base.as_deref(),
            Some(expanded_key(None, "Base").as_str())
        );
    }

    #[test]
    fn gamma_simple_restriction_reaches_expanded_key_builtins_and_depth_chain() {
        // simple_restriction_reaches expanded-key dispatch, depth boundary, and builtin checks.
        let mut ctx = ctx_with_types(
            r#"<xs:simpleType name="Sub"><xs:restriction base="Base"/></xs:simpleType>
               <xs:simpleType name="Sx"><xs:restriction base="Tx"/></xs:simpleType>"#,
        );
        let sub_loc = ctx.simple_types["Sub"];
        let sx_loc = ctx.simple_types["Sx"];
        ctx.simple_types_ns.clear();
        ctx.simple_types.insert("\u{1f}Sub".into(), sub_loc);
        ctx.simple_types.insert("S\0".into(), sx_loc);
        // name has \u{1f}, target does not -> expanded path (returns false, whereas legacy returns true).
        assert!(!simple_restriction_reaches(
            &ctx,
            "\u{1f}Sub",
            "Base",
            &mut BTreeSet::new()
        ));
        // target has \u{1f}, name does not -> expanded path finds "Sub" in simple_types_ns -> true.
        ctx.simple_types_ns.insert("Sub".into(), sub_loc);
        assert!(simple_restriction_reaches(
            &ctx,
            "Sub",
            &expanded_key(None, "Base"),
            &mut BTreeSet::new()
        ));
        // Neither has \u{1f}, but both contain 'x' or '\0' -> must stay on legacy path.
        assert!(simple_restriction_reaches(
            &ctx,
            "Sx",
            "Tx",
            &mut BTreeSet::new()
        ));
        assert!(simple_restriction_reaches(
            &ctx,
            "S\0",
            "Tx",
            &mut BTreeSet::new()
        ));

        // Pre-exhausted depth stops expanded ancestry before builtin check.
        let xs_int = expanded_key(Some(XSD_NS), "int");
        let xs_integer = expanded_key(Some(XSD_NS), "integer");
        let xs_string = expanded_key(Some(XSD_NS), "string");
        let u_int = expanded_key(Some("urn:u"), "int");
        let u_integer = expanded_key(Some("urn:u"), "integer");
        assert!(simple_restriction_reaches(
            &ctx,
            &xs_int,
            &xs_integer,
            &mut BTreeSet::new()
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            &xs_int,
            &xs_int,
            &mut BTreeSet::new()
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            &xs_string,
            &xs_int,
            &mut BTreeSet::new()
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            &u_int,
            &xs_integer,
            &mut BTreeSet::new()
        ));
        assert!(!simple_restriction_reaches(
            &ctx,
            &xs_int,
            &u_integer,
            &mut BTreeSet::new()
        ));
        ctx.depth_exhausted.set(true);
        assert!(!simple_restriction_reaches(
            &ctx,
            &xs_int,
            &xs_integer,
            &mut BTreeSet::new()
        ));

        // Chain that inserts exactly MAX_COMPILE_DEPTH entries into `visited` before reaching Target.
        let mut chain = String::new();
        for index in 0..MAX_COMPILE_DEPTH {
            let base = if index + 1 == MAX_COMPILE_DEPTH {
                "Target".to_string()
            } else {
                format!("C{}", index + 1)
            };
            chain.push_str(&format!(
                r#"<xs:simpleType name="C{index}"><xs:restriction base="{base}"/></xs:simpleType>"#
            ));
        }
        chain.push_str(
            r#"<xs:simpleType name="Target"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        let mut chain_ctx = ctx_with_types(&chain);
        register_top_level(&mut chain_ctx, 0);
        assert!(simple_restriction_reaches(
            &chain_ctx,
            &expanded_key(None, "C0"),
            &expanded_key(None, "Target"),
            &mut BTreeSet::new()
        ));
        assert!(!chain_ctx.depth_exhausted.get());
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    fn errors(body: &str) -> String {
        compile(&schema(body), &no_resolve)
            .err()
            .unwrap_or_default()
    }

    /// A schema in `urn:m` importing `urn:other` without a location, so `o:`-prefixed references are
    /// unknowable to this compile.
    fn unknowable_ref_errors(body: &str) -> String {
        compile(
            &format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other" targetNamespace="urn:m">
                     <xs:import namespace="urn:other"/>{body}
                   </xs:schema>"#
            ),
            &no_resolve,
        )
        .err()
        .unwrap_or_default()
    }

    /// A `Ctx` whose component tables hold every top-level type in `body`.
    fn ctx_with_types(body: &str) -> Ctx {
        let doc = Document::parse(StringEventReader::from_str(&schema(body))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        let (simple, complex) = {
            let doc = ctx.doc(0);
            let root = doc.document_element_handle().unwrap();
            let pick = |kind: &'static str| -> Vec<(CompactString, Loc)> {
                doc.node(root)
                    .expect("source node")
                    .child_elements()
                    .filter(|&c| is_xsd(c.as_node(), kind))
                    .filter_map(|c| {
                        attr(c.as_node(), "name").map(|n| (n, (0, c.as_node().handle())))
                    })
                    .collect()
            };
            (pick("simpleType"), pick("complexType"))
        };
        ctx.simple_types.extend(simple);
        ctx.complex_types.extend(complex);
        ctx
    }

    /// The `n`th top-level element of document 0.
    fn top_level(ctx: &Ctx, n: usize) -> NodeHandle {
        let doc = ctx.doc(0);
        doc.node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .nth(n)
            .unwrap()
            .as_node()
            .handle()
    }

    #[test]
    fn mutation_list_ur_types_are_rejected_with_and_without_local_name_collisions() {
        for (item, unambiguous) in [
            ("xs:anySimpleType", false),
            ("xs:anySimpleType", true),
            ("A", true),
        ] {
            let mut ctx = ctx_with_types(&format!(
                "<xs:simpleType name='A'><xs:restriction base='xs:anySimpleType'/></xs:simpleType><xs:simpleType name='L'><xs:list itemType='{item}'/></xs:simpleType>",
            ));
            ctx.simple_types_ns.extend(
                ctx.simple_types
                    .iter()
                    .map(|(name, &location)| (expanded_key(None, name), location)),
            );
            ctx.type_locals_unambiguous.set(unambiguous).unwrap();
            let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 1));
            check_list_or_union(xsd_children(node).next().unwrap(), &ctx, "list");
            assert_eq!(
                *ctx.errors.borrow(),
                ["xs:list itemType may not be xs:anySimpleType"]
            );
        }
    }

    #[test]
    fn mutation_union_final_checks_need_one_blocked_member_and_respect_versions() {
        for (members, inline, version, expected) in [
            (
                "xs:string A",
                "",
                crate::xsd::SchemaVersion::Xsd11,
                vec!["an xs:union member type is 'final' for union derivation"],
            ),
            (
                "",
                "<xs:simpleType><xs:restriction base='xs:string'/></xs:simpleType>",
                crate::xsd::SchemaVersion::Xsd11,
                vec![],
            ),
            (
                "xs:anySimpleType xs:string",
                "",
                crate::xsd::SchemaVersion::Xsd10,
                vec![],
            ),
            (
                "xs:anySimpleType xs:string",
                "",
                crate::xsd::SchemaVersion::Xsd11,
                vec!["xs:union memberTypes may not be an abstract ur-type"],
            ),
        ] {
            let mut ctx = ctx_with_types(&format!(
                "<xs:simpleType name='A' final='union'><xs:restriction base='xs:string'/></xs:simpleType><xs:simpleType name='U'><xs:union memberTypes='{members}'>{inline}</xs:union></xs:simpleType>",
            ));
            ctx.simple_types_ns.extend(
                ctx.simple_types
                    .iter()
                    .map(|(name, &location)| (expanded_key(None, name), location)),
            );
            ctx.options = ctx.options.with_version(version);
            let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 1));
            check_list_or_union(xsd_children(node).next().unwrap(), &ctx, "union");
            assert_eq!(*ctx.errors.borrow(), expected, "{members}");
        }
    }

    #[test]
    fn mutation_unknown_primitive_restrictions_do_not_gain_builtin_semantics_or_work() {
        let doc = Document::parse(StringEventReader::from_str(
            &schema("<xs:import namespace='urn:unknown'/><xs:simpleType name='R'><xs:restriction xmlns:u='urn:unknown' base='u:ID'><xs:minInclusive value='1'/></xs:restriction></xs:simpleType>"),
        )).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.imports_present = true;
        ctx.options = ctx.options.with_max_component_expansions(1);
        let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 1));
        let parsed = parse_simple_type_inner(node, &ctx);
        assert!(matches!(
            parsed.variety,
            SimpleVariety::Atomic(BuiltIn::Unsupported)
        ));
        assert_eq!(parsed.id_kind, IdKind::None);
        assert_eq!(parsed.facets.min_inclusive.as_deref(), Some("1"));
        assert!(!ctx.resource_exhausted());
        assert_eq!(ctx.component_expansions.get(), 1);
    }

    #[test]
    fn mutation_complex_builtin_name_collisions_keep_facet_checks_conservative() {
        let ctx = ctx_with_types(
            "<xs:complexType name='string'/><xs:simpleType name='R'><xs:restriction base='xs:string'><xs:totalDigits value='2'/></xs:restriction></xs:simpleType>",
        );
        let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 1));
        let parsed = parse_simple_type_inner(node, &ctx);
        assert!(matches!(
            parsed.variety,
            SimpleVariety::Atomic(BuiltIn::String)
        ));
        assert_eq!(parsed.facets.total_digits, Some(2));
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn mutation_namespaceless_imports_keep_unresolved_derivation_checks_deferred() {
        for list in [false, true] {
            let derivation = if list {
                "<xs:list itemType='L'/>"
            } else {
                "<xs:restriction base='F'/>"
            };
            let main = Document::parse(StringEventReader::from_str(
                &format!("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:main'><xs:import schemaLocation='types.xsd'/><xs:simpleType name='S'>{derivation}</xs:simpleType></xs:schema>"),
            )).unwrap();
            let types = Document::parse(StringEventReader::from_str(
                &schema("<xs:simpleType name='F' final='restriction'><xs:restriction base='xs:string'/></xs:simpleType><xs:simpleType name='L'><xs:list itemType='xs:string'/></xs:simpleType>"),
            )).unwrap();
            let mut ctx = empty_ctx(vec![main, types]);
            ctx.doc_effective_ns = vec![Some("urn:main".into()), None];
            let definitions: Vec<_> = {
                let root = ctx.doc(1).root().child_elements().next().unwrap().as_node();
                xsd_children(root)
                    .filter_map(|node| attr(node, "name").map(|name| (name, (1, node.handle()))))
                    .collect()
            };
            ctx.simple_types.extend(definitions);
            ctx.simple_types_ns.extend(
                ctx.simple_types
                    .iter()
                    .map(|(name, &location)| (expanded_key(None, name), location)),
            );
            ctx.imports_present = true;
            ctx.namespaceless_import = true;
            let node = NodeRef::new(ctx.doc(0), top_level(&ctx, 1));
            if list {
                let parsed = parse_simple_type_inner(node, &ctx);
                assert!(matches!(parsed.variety, SimpleVariety::List(_)));
            } else {
                check_simple_type_restriction(xsd_children(node).next().unwrap(), &ctx);
            }
            assert!(ctx.errors.borrow().is_empty());
        }
    }

    /// A compile expands each simple type of a union chain once, whether or not the chain closes
    /// into a cycle, so the work doubles when the chain doubles.
    #[test]
    fn a_compile_expands_each_simple_type_of_a_union_chain_once() {
        use core::fmt::Write as _;
        let expansions = |links: usize, closed: bool| {
            let mut body = String::new();
            for i in 0..links {
                let next = if i + 1 < links {
                    format!("u{}", i + 1)
                } else if closed {
                    "u0".to_string()
                } else {
                    "xs:string".to_string()
                };
                let _ = write!(
                    body,
                    r#"<xs:simpleType name="u{i}"><xs:union memberTypes="{next}"/></xs:simpleType>"#
                );
            }
            SIMPLE_TYPE_EXPANSIONS.with(|expansions| expansions.set(0));
            let compiled = compile(&schema(&body), &no_resolve);
            let count = SIMPLE_TYPE_EXPANSIONS.with(Cell::get);
            if closed {
                assert!(
                    compiled
                        .err()
                        .unwrap_or_default()
                        .contains("is defined in terms of itself")
                );
            } else {
                assert!(compiled.is_ok(), "{:?}", compiled.err());
            }
            count
        };
        for links in [1_000, 2_000] {
            assert_eq!(expansions(links, false), links);
            assert_eq!(expansions(links, true), links);
        }
    }

    #[test]
    fn simple_ancestry_walks_stop_at_the_compilation_budget() {
        for any_simple in [false, true] {
            let mut body = String::new();
            for i in 0..MAX_COMPILE_DEPTH + 32 {
                let base = if i + 1 == MAX_COMPILE_DEPTH + 32 {
                    if any_simple {
                        "xs:anySimpleType".to_string()
                    } else {
                        "xs:string".to_string()
                    }
                } else {
                    format!("t{}", i + 1)
                };
                body.push_str(&format!(
                    r#"<xs:simpleType name="t{i}"><xs:restriction base="{base}"/></xs:simpleType>"#
                ));
            }
            let ctx = ctx_with_types(&body);
            let mut visited = BTreeSet::new();
            let found = if any_simple {
                resolves_to_any_simple_type(&ctx, "t0", &mut visited)
            } else {
                simple_restriction_reaches(&ctx, "t0", "string", &mut visited)
            };
            assert!(!found);
            assert!(ctx.depth_exhausted.get());
            assert_eq!(visited.len(), MAX_COMPILE_DEPTH + 1);
            visited.clear();
            assert!(!simple_restriction_reaches(
                &ctx,
                "t0",
                "string",
                &mut visited
            ));
            assert!(
                visited.is_empty(),
                "a previous failure must stop subsequent ancestry walks"
            );
        }
    }

    /// A simple type's variety is decided by its `list`/`union` child, and by neither of them for an
    /// ordinary restriction.
    #[test]
    fn the_inline_variety_keyword_is_recovered_from_the_derivation_child() {
        let ctx = ctx_with_types(
            r#"<xs:simpleType name="L"><xs:annotation/><xs:list itemType="xs:string"/></xs:simpleType>
               <xs:simpleType name="U"><xs:annotation/><xs:union memberTypes="xs:string xs:int"/></xs:simpleType>
               <xs:simpleType name="A"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        assert_eq!(
            inline_list_or_union(NodeRef::new(
                ctx.doc(0) as &dyn Navigator,
                top_level(&ctx, 0)
            )),
            Some("list")
        );
        assert_eq!(
            inline_list_or_union(NodeRef::new(
                ctx.doc(0) as &dyn Navigator,
                top_level(&ctx, 1)
            )),
            Some("union")
        );
        assert_eq!(
            inline_list_or_union(NodeRef::new(
                ctx.doc(0) as &dyn Navigator,
                top_level(&ctx, 2)
            )),
            None
        );
    }

    /// Every representation rule on a simple-type restriction reports what it is about.
    #[test]
    fn simple_type_restriction_rules_report_their_own_violation() {
        for (needle, body) in [
            (
                "invalid child in a simpleType restriction",
                r#"<xs:simpleType name="S"><xs:restriction base="xs:string"><xs:sequence/></xs:restriction></xs:simpleType>"#,
            ),
            (
                "a simpleType restriction has at most one inline simpleType",
                r#"<xs:simpleType name="S"><xs:restriction><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:restriction></xs:simpleType>"#,
            ),
            (
                "a simpleType restriction needs a 'base' or an inline simpleType",
                r#"<xs:simpleType name="S"><xs:restriction/></xs:simpleType>"#,
            ),
            (
                "a simpleType restriction base must be a simple type",
                r#"<xs:complexType name="C"><xs:sequence/></xs:complexType>
                   <xs:simpleType name="S"><xs:restriction base="C"/></xs:simpleType>"#,
            ),
            (
                "xs:anySimpleType may not be the base of a restriction",
                r#"<xs:simpleType name="S"><xs:restriction base="xs:anySimpleType"/></xs:simpleType>"#,
            ),
            (
                "xs:anyAtomicType may not be used directly as a base type",
                r#"<xs:simpleType name="S"><xs:restriction base="xs:anyAtomicType"/></xs:simpleType>"#,
            ),
            (
                "a restriction of xs:NOTATION requires an enumeration facet",
                r#"<xs:simpleType name="S"><xs:restriction base="xs:NOTATION"><xs:annotation/></xs:restriction></xs:simpleType>"#,
            ),
            (
                "the base simple type is 'final' for restriction",
                r#"<xs:simpleType name="B" final="restriction"><xs:restriction base="xs:string"/></xs:simpleType>
                   <xs:simpleType name="S"><xs:restriction base="B"/></xs:simpleType>"#,
            ),
        ] {
            let err = errors(body);
            assert!(err.contains(needle), "{needle}: {err}");
        }

        // An enumeration beside an annotation still satisfies the NOTATION rule.
        let err = errors(
            r#"<xs:simpleType name="S"><xs:restriction base="xs:NOTATION"><xs:annotation/><xs:enumeration value="x"/></xs:restriction></xs:simpleType>"#,
        );
        assert!(
            !err.contains("requires an enumeration facet"),
            "one enumeration among the children is enough: {err}"
        );
    }

    /// `anyType` is a *complex* ur-type name: the leniency for a schema that declares its own type
    /// of that local name applies to that exact name, not to whatever else the base might be called.
    #[test]
    fn a_schema_declaring_its_own_any_type_is_not_second_guessed() {
        let err = unknowable_ref_errors(
            r#"<xs:complexType name="anyType"><xs:sequence/></xs:complexType>
               <xs:simpleType name="S"><xs:restriction base="o:anyType"/></xs:simpleType>"#,
        );
        assert!(
            !err.contains("a simpleType restriction base must be a simple type"),
            "an unknowable base named anyType is not the ur-type here: {err}"
        );
    }

    /// A simple type contains exactly one derivation and nothing foreign.
    #[test]
    fn a_simple_type_holds_exactly_one_derivation() {
        for body in [
            r#"<xs:simpleType name="S"><xs:restriction base="xs:string"/><xs:list itemType="xs:int"/></xs:simpleType>"#,
            r#"<xs:simpleType name="S"><xs:annotation/></xs:simpleType>"#,
            r#"<xs:simpleType name="S"><xs:restriction base="xs:string"/><xs:sequence/></xs:simpleType>"#,
        ] {
            let err = errors(body);
            assert!(
                err.contains("xs:simpleType must contain exactly one restriction/list/union"),
                "{body}: {err}"
            );
        }
        assert!(
            compile(
                &schema(
                    r#"<xs:simpleType name="S"><xs:annotation/><xs:restriction base="xs:string"/></xs:simpleType>"#
                ),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// Every `xs:list` / `xs:union` representation rule reports its own violation.
    #[test]
    fn list_and_union_rules_report_their_own_violation() {
        for (needle, body) in [
            (
                "xs:list may only contain an annotation and inline simpleType(s)",
                r#"<xs:simpleType name="S"><xs:list itemType="xs:string"><xs:sequence/></xs:list></xs:simpleType>"#,
            ),
            (
                "xs:list needs exactly one of 'itemType' or an inline simpleType",
                r#"<xs:simpleType name="S"><xs:list/></xs:simpleType>"#,
            ),
            (
                "xs:list has at most one inline simpleType",
                r#"<xs:simpleType name="S"><xs:list><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:list></xs:simpleType>"#,
            ),
            (
                "xs:union needs 'memberTypes' or at least one inline simpleType",
                r#"<xs:simpleType name="S"><xs:union/></xs:simpleType>"#,
            ),
            (
                "xs:list itemType must be a simple type",
                r#"<xs:complexType name="C"><xs:sequence/></xs:complexType>
                   <xs:simpleType name="S"><xs:list itemType="C"/></xs:simpleType>"#,
            ),
            (
                "xs:list itemType is 'final' for list derivation",
                r#"<xs:simpleType name="B" final="list"><xs:restriction base="xs:string"/></xs:simpleType>
                   <xs:simpleType name="S"><xs:list itemType="B"/></xs:simpleType>"#,
            ),
            (
                "xs:list itemType may not be xs:anySimpleType",
                r#"<xs:simpleType name="S"><xs:list itemType="xs:anySimpleType"/></xs:simpleType>"#,
            ),
            (
                "xs:list itemType may not be xs:anyAtomicType",
                r#"<xs:simpleType name="S"><xs:list itemType="xs:anyAtomicType"/></xs:simpleType>"#,
            ),
            (
                "xs:NOTATION may not be used directly as a list itemType",
                r#"<xs:simpleType name="S"><xs:list itemType="xs:NOTATION"/></xs:simpleType>"#,
            ),
            (
                "xs:union memberTypes must be simple types",
                r#"<xs:complexType name="C"><xs:sequence/></xs:complexType>
                   <xs:simpleType name="S"><xs:union memberTypes="xs:string C"/></xs:simpleType>"#,
            ),
            (
                "xs:union memberTypes may not be an abstract ur-type",
                r#"<xs:simpleType name="S"><xs:union memberTypes="xs:string xs:anyAtomicType"/></xs:simpleType>"#,
            ),
            (
                "an xs:union member type is 'final' for union derivation",
                r#"<xs:simpleType name="B" final="union"><xs:restriction base="xs:string"/></xs:simpleType>
                   <xs:simpleType name="S"><xs:union memberTypes="B"/></xs:simpleType>"#,
            ),
            (
                "the item type of an xs:list may not itself be a list",
                r#"<xs:simpleType name="B"><xs:list itemType="xs:string"/></xs:simpleType>
                   <xs:simpleType name="S"><xs:list itemType="B"/></xs:simpleType>"#,
            ),
        ] {
            let err = errors(body);
            assert!(err.contains(needle), "{needle}: {err}");
        }
    }

    /// A built-in item type is a built-in, even when a user type shadows its local name.
    #[test]
    fn a_builtin_item_type_is_never_confused_with_a_same_named_user_type() {
        let err = errors(
            r#"<xs:simpleType name="string"><xs:list itemType="xs:int"/></xs:simpleType>
               <xs:simpleType name="S"><xs:list itemType="xs:string"/></xs:simpleType>"#,
        );
        assert!(
            !err.contains("the item type of an xs:list may not itself be a list"),
            "xs:string is the built-in, not the user type named `string`: {err}"
        );
    }

    /// A `union`/`list` derivation ends the search for the simple ur-type: what follows it in a
    /// malformed definition is not a restriction chain to keep walking.
    #[test]
    fn a_list_or_union_child_ends_the_ur_type_resolution() {
        let err = errors(
            r#"<xs:simpleType name="X"><xs:union memberTypes="xs:string"/><xs:restriction base="xs:anySimpleType"/></xs:simpleType>
               <xs:simpleType name="L"><xs:list itemType="X"/></xs:simpleType>"#,
        );
        assert!(
            !err.contains("xs:list itemType may not be xs:anySimpleType"),
            "the union child settles the variety: {err}"
        );
    }

    /// The union/derivation walks follow a bounded number of restriction steps.
    #[test]
    fn the_union_derivation_walks_follow_a_bounded_chain() {
        // `T000` restricts `T001` … `T{links-1}`, which is the union.
        let chain = |links: usize| {
            let mut body = String::new();
            for i in 0..links - 1 {
                body.push_str(&format!(
                    r#"<xs:simpleType name="T{i:03}"><xs:restriction base="T{:03}"/></xs:simpleType>"#,
                    i + 1
                ));
            }
            body.push_str(&format!(
                r#"<xs:simpleType name="T{:03}"><xs:annotation/><xs:union memberTypes="xs:string xs:int"/></xs:simpleType>"#,
                links - 1
            ));
            ctx_with_types(&body)
        };

        let ctx = chain(MAX_COMPILE_DEPTH);
        assert!(
            declared_is_union(&ctx, "T000"),
            "a chain whose last admitted hop is the union still resolves"
        );
        assert_eq!(union_member_locals(&ctx, "T000"), ["string", "int"]);

        let ctx = chain(MAX_COMPILE_DEPTH + 1);
        assert!(
            !declared_is_union(&ctx, "T000"),
            "one hop further is refused"
        );
        assert!(ctx.depth_exhausted.get());
        assert_eq!(union_member_locals(&ctx, "T000").len(), 0);

        let ctx = chain(1);
        assert!(declared_is_union(&ctx, "T000"));
        assert!(!declared_is_union(&ctx, "Missing"));
        assert_eq!(union_member_locals(&ctx, "Missing").len(), 0);

        let ctx = ctx_with_types(
            r#"<xs:simpleType name="CycleA"><xs:restriction base="CycleB"/></xs:simpleType>
               <xs:simpleType name="CycleB"><xs:restriction base="CycleA"/></xs:simpleType>"#,
        );
        assert!(!declared_is_union(&ctx, "CycleA"));
        assert_eq!(union_member_locals(&ctx, "CycleA").len(), 0);
        assert!(
            !ctx.depth_exhausted.get(),
            "a restriction cycle ends the walk without spending the depth budget"
        );
    }

    /// A type local name is "known" when it is a built-in or a type this schema declares.
    #[test]
    fn a_type_name_is_known_when_it_is_a_builtin_or_declared_here() {
        let ctx = ctx_with_types(
            r#"<xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType>
               <xs:complexType name="C"><xs:sequence/></xs:complexType>"#,
        );
        assert!(type_local_is_known(&ctx, "string"));
        assert!(type_local_is_known(&ctx, "S"));
        assert!(type_local_is_known(&ctx, "C"));
        assert!(!type_local_is_known(&ctx, "NoSuchType"));
    }

    /// A restriction with neither a base nor an inline type falls back to the string built-in.
    #[test]
    fn a_baseless_restriction_falls_back_to_the_string_builtin() {
        let ctx = ctx_with_types(r#"<xs:simpleType name="S"><xs:restriction/></xs:simpleType>"#);
        let st = parse_simple_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, top_level(&ctx, 0)),
            &ctx,
        );
        assert!(
            matches!(st.variety, SimpleVariety::Atomic(BuiltIn::String)),
            "{:?}",
            st.variety
        );
        assert_eq!(st.id_kind, IdKind::None);
    }

    /// Facet applicability is decided only against a base that *directly* names a built-in.
    #[test]
    fn facet_applicability_is_only_checked_against_a_named_builtin_base() {
        let err = errors(
            r#"<xs:simpleType name="S"><xs:restriction base="NoSuchBase"><xs:totalDigits value="3"/></xs:restriction></xs:simpleType>"#,
        );
        assert!(
            !err.contains("facet xs:totalDigits does not apply to the base type"),
            "an unresolvable base has no known value space: {err}"
        );

        let err = errors(
            r#"<xs:simpleType name="S"><xs:restriction base="xs:string"><xs:totalDigits value="3"/></xs:restriction></xs:simpleType>"#,
        );
        assert!(
            err.contains("facet xs:totalDigits does not apply to the base type"),
            "a named built-in base is checked: {err}"
        );
    }

    /// A base whose namespace this compile never loaded has no known fixed facets to override.
    #[test]
    fn a_fixed_facet_override_is_only_checked_against_a_knowable_base() {
        let err = unknowable_ref_errors(
            r#"<xs:simpleType name="T"><xs:restriction base="xs:string"><xs:maxLength value="3" fixed="true"/></xs:restriction></xs:simpleType>
               <xs:simpleType name="S"><xs:restriction base="o:T"><xs:maxLength value="5"/></xs:restriction></xs:simpleType>"#,
        );
        assert!(
            !err.contains("fixed"),
            "a same-local-name type in this schema is not the unknowable base: {err}"
        );
    }

    /// A simple-type definition may not be circular through any of its edges, and the diagnostic
    /// names the type — while a redefinition's self-reference is exempt without hiding later types.
    #[test]
    fn circular_simple_type_definitions_are_reported_by_name() {
        let err =
            errors(r#"<xs:simpleType name="Loop"><xs:union memberTypes="Loop"/></xs:simpleType>"#);
        assert!(
            err.contains(r#"simple type "Loop" is defined in terms of itself"#),
            "{err}"
        );

        let err = errors(
            r#"<xs:simpleType name="A"><xs:union memberTypes="B"/></xs:simpleType>
               <xs:simpleType name="B"><xs:union memberTypes="A"/></xs:simpleType>"#,
        );
        assert!(err.contains("is defined in terms of itself"), "{err}");

        let base = schema(
            r#"<xs:simpleType name="aaa"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        let src = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:simpleType name="aaa"><xs:restriction base="aaa"><xs:minLength value="1"/></xs:restriction></xs:simpleType>
               </xs:redefine>
               <xs:simpleType name="zzz"><xs:union memberTypes="zzz"/></xs:simpleType>"#,
        );
        let resolver = |loc: &str| (loc == "a.xsd").then(|| base.clone());
        let err = compile(&src, &resolver).err().unwrap_or_default();
        assert!(
            err.contains(r#"simple type "zzz" is defined in terms of itself"#),
            "the exempt redefinition does not hide the types after it: {err}"
        );
    }

    /// A named simple-type reference is only resolvable when its namespace is one this compile
    /// loaded.
    #[test]
    fn a_named_simple_reference_is_knowable_only_when_its_namespace_is_loaded() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other" targetNamespace="urn:m">
                 <xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType>
               </xs:schema>"#
        )))
        .unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.imports_present = true;
        ctx.doc_effective_ns = vec![Some(CompactString::from("urn:m"))];
        let at = top_level(&ctx, 0);

        assert!(simple_ref_is_knowable(
            &SimpleRef::Named("xs:string".into()),
            crate::dom::NodeRef::new(ctx.doc(0), at),
            &ctx
        ));
        assert!(!simple_ref_is_knowable(
            &SimpleRef::Named("o:T".into()),
            crate::dom::NodeRef::new(ctx.doc(0), at),
            &ctx
        ));
        assert!(simple_ref_is_knowable(
            &SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::String))),
            crate::dom::NodeRef::new(ctx.doc(0), at),
            &ctx
        ));
    }

    #[test]
    fn expanded_simple_restriction_depth_limit_missing_base_and_deep_union_member() {
        // `union_member_definition` returns `None` once nested inline restrictions exceed `MAX_COMPILE_DEPTH`.
        let mut deep_xml =
            String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
        for _ in 0..=MAX_COMPILE_DEPTH {
            deep_xml.push_str("<xs:simpleType><xs:restriction>");
        }
        deep_xml.push_str(r#"<xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType>"#);
        for _ in 0..=MAX_COMPILE_DEPTH {
            deep_xml.push_str("</xs:restriction></xs:simpleType>");
        }
        deep_xml.push_str("</xs:schema>");
        let deep_doc = Document::parse(StringEventReader::from_str(&deep_xml)).unwrap();
        let nav: &dyn Navigator = &deep_doc;
        let root = nav.root().child_elements().next().unwrap().as_node();
        let outer = root.child_elements().next().unwrap().as_node();
        assert!(union_member_definition(outer, true).is_none());

        // Expanded-key `simple_restriction_reaches` reports depth overflow past `MAX_COMPILE_DEPTH`.
        let mut chain = String::new();
        for index in 0..=MAX_COMPILE_DEPTH {
            let base = if index == MAX_COMPILE_DEPTH {
                "xs:string".to_string()
            } else {
                format!("E{}", index + 1)
            };
            chain.push_str(&format!(
                r#"<xs:simpleType name="E{index}"><xs:restriction base="{base}"/></xs:simpleType>"#
            ));
        }
        let chain_doc = Document::parse(StringEventReader::from_str(&schema(&chain))).unwrap();
        let mut ctx = empty_ctx(vec![chain_doc]);
        register_top_level(&mut ctx, 0);
        assert!(!simple_restriction_reaches(
            &ctx,
            &expanded_key(None, "E0"),
            &expanded_key(Some(XSD_NS), "anySimpleType"),
            &mut BTreeSet::new(),
        ));
        assert!(ctx.depth_exhausted.get());
        assert_eq!(
            *ctx.errors.borrow(),
            vec![format!(
                "simple-type ancestry exceeds {MAX_COMPILE_DEPTH} levels"
            )]
        );

        // Expanded-key `simple_restriction_reaches` returns `false` when `<xs:restriction>` omits `base`.
        let no_base_doc = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:simpleType name="NoBase"><xs:restriction/></xs:simpleType>"#,
        )))
        .unwrap();
        let mut no_base_ctx = empty_ctx(vec![no_base_doc]);
        register_top_level(&mut no_base_ctx, 0);
        assert!(!simple_restriction_reaches(
            &no_base_ctx,
            &expanded_key(None, "NoBase"),
            &expanded_key(Some(XSD_NS), "string"),
            &mut BTreeSet::new(),
        ));
    }
}
