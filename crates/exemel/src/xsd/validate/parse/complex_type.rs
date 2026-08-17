//! `xs:complexType` parsing: content models, attributes, wildcards, and open content.

use super::super::expanded_key::ExpandedKey;
use super::complex_type_derivation::*;
use super::facets::*;
use super::identity_constraints::*;
use super::simple_type::*;
use super::*;
use crate::XML_NS_URI;
#[cfg(test)]
use crate::dom::LegacyNavigatorExt;
use crate::xpath::XPath;
use alloc::borrow::Cow;
use alloc::collections::VecDeque;
use alloc::vec;
use core::mem;
#[cfg(test)]
use std::cell::RefCell;

/// Whether the named complex type's content is a `simpleContent` model (as opposed to element/mixed
/// content). Used by substitution-group derivation: under XSD 1.0 a `simpleContent` complex type may
/// substitute for a simple-ur-type head because its underlying simple type derives from the ur-type.
pub(super) fn complex_type_has_simple_content(ctx: &Ctx, name: &str) -> bool {
    let entry = if name.contains('\u{1f}') {
        ctx.complex_types_ns.get(name)
    } else {
        ctx.complex_types.get(name)
    };
    let Some(&(idx, node)) = entry else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let doc = ctx.doc(idx);
    xsd_children(NodeRef::new(doc as &dyn Navigator, node))
        .any(|c| c.local_name() == Some("simpleContent"))
}

/// Whether the named complex type's simple content ultimately derives from an atomic built-in type
/// (following its simpleContent extension/restriction base through user types). Conservative:
/// unresolved or `list`/`union` bases yield `false`. Import-free.
pub(super) fn simple_content_base_is_atomic(ctx: &Ctx, name: &str, depth: u32) -> bool {
    if !ctx.admit_derivation_depth(depth as usize) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    let Some(&(idx, node)) = ctx.complex_types.get(name) else {
        // A named simple type is atomic unless it is itself a list/union.
        if let Some(&(sidx, snode)) = ctx.simple_types.get(name) {
            let sdoc = ctx.doc(sidx);
            return !xsd_children(NodeRef::new(sdoc as &dyn Navigator, snode))
                .any(|c| matches!(c.local_name(), Some("list" | "union")));
        }
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    };
    let doc = ctx.doc(idx);
    let Some(base) = xsd_children(NodeRef::new(doc as &dyn Navigator, node))
        .find(|&c| c.local_name() == Some("simpleContent"))
        .and_then(|sc| {
            xsd_children(sc).find(|&c| matches!(c.local_name(), Some("extension" | "restriction")))
        })
        .and_then(|d| attr(d, "base"))
    else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    };
    let lref = local_ref(base.trim());
    if lref == "anySimpleType" {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    if !matches!(BuiltIn::resolve(lref), BuiltIn::Unsupported) {
        return true; // an atomic built-in (decimal, int, string, …)
    }
    simple_content_base_is_atomic(ctx, lref, depth + 1)
}

/// Facet co-occurrence within a restriction, plus the simpleContent-restriction base-kind rule (its
/// base may not be a built-in simple type) (XSTS `ComplexType_w3c/ctD001`).
pub(super) fn check_restriction(node: SchemaRef<'_>, ctx: &Ctx, parent_local: Option<&str>) {
    check_facet_co_occurrence(node, ctx);
    if parent_local == Some("simpleContent") {
        if let Some(b) = attr(node, "base")
            && ((resolve_ref_namespace(node, &b).as_deref() == Some(XSD_NS)
                && !matches!(BuiltIn::resolve(local_ref(b.trim())), BuiltIn::Unsupported))
                || (ctx.ref_is_knowable(node, b.trim())
                    && simple_type_loc(ctx, node, &b).is_some()))
        {
            ctx.error("simpleContent restriction base must be a complex type".to_string());
        }
        check_simple_content_base(node, ctx);
        check_simple_content_children(node, ctx, true);
        // A simpleContent restriction's inline simpleType must be a valid restriction of the base's
        // simple content type; a `list`/`union` cannot restrict an atomic base (XSTS
        // Particles_w3c/particlesZ018: a list of int cannot restrict decimal).
        if let Some(base) = attr(node, "base")
            && ctx.ref_is_knowable(node, base.trim())
            && let Some(inline) = xsd_children(node).find(|&c| c.local_name() == Some("simpleType"))
            && let Some(variety) = inline_list_or_union(inline)
            && simple_content_base_is_atomic(ctx, local_ref(base.trim()), 0)
        {
            ctx.error(format!(
                "a simpleContent {variety} is not a valid restriction of an atomic base type"
            ));
        }
    }
    if parent_local == Some("simpleType") {
        check_simple_type_restriction(node, ctx);
    }
    if parent_local == Some("complexContent") {
        check_complex_content_derivation(node, ctx);
    }
}

/// Content-model constraints on an `xs:extension` step, dispatched by its wrapper.
pub(super) fn check_extension(node: SchemaRef<'_>, ctx: &Ctx, parent_local: Option<&str>) {
    match parent_local {
        Some("simpleContent") => {
            check_simple_content_base(node, ctx);
            check_simple_content_children(node, ctx, false);
            // Derivation Valid (Extension): the base type's {final} must not contain `extension`
            // (XSTS SimpleType_w3c/stZ041 — a simpleType `final="extension"` blocks a simpleContent
            // extension of it). An unresolvable base is never punished.
            if let Some(base) = attr(node, "base")
                && ctx.ref_is_knowable(node, base.trim())
            {
                let b = type_reference_key(ctx, node, &base);
                if simple_type_final_blocks(ctx, &b, "extension")
                    || complex_type_final_blocks(ctx, &b, "extension")
                {
                    ctx.error("the base type is 'final' for extension".to_string());
                }
            }
        }
        Some("complexContent") => {
            check_complex_content_derivation(node, ctx);
            check_extension_mixed_consistency(node, ctx);
            check_extension_all_limited(node, ctx);
        }
        _ => {}
    }
}

/// Derivation Valid (Extension): the effective content model of an extension is
/// `sequence(base-content, extension-content)`, but an `xs:all` group must be the *sole* top-level
/// content model (XSD cos-all-limited). So an extension is invalid when it would place an `all`
/// beside other content: either the base's content model is an `all` and the extension adds a
/// non-empty content model, or the extension's own content model is an `all` and the base has
/// non-empty content (XSTS `ModelGroups_w3c/mgA016`). Runs whenever the base reference is
/// knowable, and reads the base's *direct* content model only, so it under-reports (never rejects
/// a valid extension).
pub(super) fn check_extension_all_limited(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(base) = attr(node, "base") else {
        return;
    };
    if !ctx.ref_is_knowable(node, &base) {
        return;
    }
    let Some((bidx, bnode)) = resolve_base_complex_type(ctx, node, &base) else {
        return;
    };
    let bdoc = ctx.doc(bidx);
    let base_container = content_container(NodeRef::new(bdoc as &dyn Navigator, bnode));
    let (base_all, base_nonempty) = (
        model_group_is_all(base_container, ctx),
        model_group_nonempty(base_container),
    );
    let (ext_all, ext_nonempty) = (model_group_is_all(node, ctx), model_group_nonempty(node));
    // The effective content is `sequence(base-content, extension-content)`. An `all` must be the
    // sole top-level content model, so the combination is invalid only when *both* sides carry
    // content and at least one of them is an `all` (an empty base/extension leaves the other as the
    // sole content model — valid; XSTS ModelGroups_w3c/mgO007, mgZ003). XSD 1.1 additionally allows
    // extending an `all` base with an `all` extension — the two `all` groups merge — so that case is
    // valid in 1.1 (XSTS openContent/s3_4_1v06); an `all` beside a sequence/choice stays invalid.
    let both_all = base_all && ext_all;
    let xsd11 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11;
    if base_nonempty && ext_nonempty && (base_all || ext_all) && !(xsd11 && both_all) {
        ctx.error(
            "an extension may not combine an xs:all group with other content (cos-all-limited)"
                .to_string(),
        );
    }
}

/// The node whose xsd-children are a complexType's content-model particles: its `complexContent`
/// restriction/extension if present, otherwise the complexType element itself.
fn content_container(ct: SchemaRef<'_>) -> SchemaRef<'_> {
    if let Some(cc) = xsd_children(ct).find(|&c| is_xsd(c, "complexContent"))
        && let Some(der) =
            xsd_children(cc).find(|&c| is_xsd(c, "restriction") || is_xsd(c, "extension"))
    {
        return der;
    }
    ct
}

/// The model-group child (`sequence`/`choice`/`all`/`group`) of a content container, if any.
fn model_group_child(container: SchemaRef<'_>) -> Option<SchemaRef<'_>> {
    xsd_children(container).find(|&c| {
        matches!(
            c.local_name(),
            Some("sequence" | "choice" | "all" | "group")
        )
    })
}

/// Whether a container's content model is an `xs:all` group — directly, or via a `<group ref>` that
/// resolves to a group whose content is an `xs:all`.
pub(super) fn model_group_is_all(container: SchemaRef<'_>, ctx: &Ctx) -> bool {
    match model_group_child(container) {
        Some(g) if is_xsd(g, "all") => true,
        Some(g) if is_xsd(g, "group") => attr(g, "ref")
            .and_then(|r| group_loc(ctx, g, &r))
            .is_some_and(|(idx, gnode)| {
                xsd_children(NodeRef::new(ctx.doc(idx) as &dyn Navigator, gnode))
                    .any(|c| is_xsd(c, "all"))
            }),
        _ => false,
    }
}

/// Whether a container declares a non-empty content model (a `<group ref>`, or a compositor with at
/// least one particle child).
fn model_group_nonempty(container: SchemaRef<'_>) -> bool {
    match model_group_child(container) {
        Some(g) if is_xsd(g, "group") => true,
        Some(g) => xsd_children(g).any(|c| {
            matches!(
                c.local_name(),
                Some("element" | "any" | "group" | "sequence" | "choice" | "all")
            )
        }),
        None => false,
    }
}

/// Derivation Valid (Extension): extending a `mixed` base type yields mixed content, so the
/// extension's own `{content type}` must also be mixed (XSD cos-ct-extends 1.4.1; XSTS
/// `ComplexType_w3c`/ctZ010d). Runs whenever the base reference is knowable; the base's mixedness
/// is read directly (not through its own derivation chain), so this only under-reports, never
/// over-reports.
pub(super) fn check_extension_mixed_consistency(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(base) = attr(node, "base") else {
        return;
    };
    if !ctx.ref_is_knowable(node, &base) {
        return;
    }
    let Some((idx, bnode)) = resolve_base_complex_type(ctx, node, &base) else {
        return;
    };
    if !complex_type_is_mixed(NodeRef::new(ctx.doc(idx) as &dyn Navigator, bnode)) {
        return;
    }
    // An empty extension inherits the base's (mixed) content type wholesale, so it need not
    // re-declare `mixed`; only an extension that adds a content particle must (XSTS
    // ComplexType_w3c/ctZ012b is a valid empty extension of a mixed base).
    if !xsd_children(node).any(|c| {
        matches!(
            c.local_name(),
            Some("sequence" | "choice" | "all" | "group")
        ) && xsd_children(c).next().is_some()
    }) {
        return;
    }
    let cc = node.parent();
    let ct = cc.and_then(crate::dom::NodeRef::parent);
    let mixed_here =
        |n: Option<SchemaRef<'_>>| n.is_some_and(|p| xsd_bool_true(attr(p, "mixed").as_deref()));
    if !(mixed_here(cc) || mixed_here(ct)) {
        ctx.error("an extension of a mixed base type must itself be mixed".to_string());
    }
}

/// Whether a complexType node is `mixed` (via its own `mixed` attribute or a `mixed` on its
/// `xs:complexContent`).
fn complex_type_is_mixed(ct: SchemaRef<'_>) -> bool {
    xsd_bool_true(attr(ct, "mixed").as_deref())
        || xsd_children(ct).any(|c| {
            c.local_name() == Some("complexContent") && xsd_bool_true(attr(c, "mixed").as_deref())
        })
}

/// A complexContent extension/restriction defines a single content model, so it may contain at most
/// one model group and at most one anyAttribute (XSTS `ComplexType_w3c/ctG003,ctG004,ctG048`).
fn check_complex_content_derivation(node: SchemaRef<'_>, ctx: &Ctx) {
    let mut groups = 0usize;
    let mut any_attrs = 0usize;
    let mut seen_attribute = false;
    let mut group_after_attribute = false;
    let mut seen_any_attribute = false;
    let mut attribute_after_any = false;
    for c in xsd_children(node) {
        match c.local_name() {
            Some("all" | "sequence" | "choice" | "group") => {
                groups += 1;
                if seen_attribute {
                    group_after_attribute = true;
                }
            }
            Some("anyAttribute") => {
                any_attrs += 1;
                seen_attribute = true;
                seen_any_attribute = true;
            }
            Some("attribute" | "attributeGroup") => {
                seen_attribute = true;
                if seen_any_attribute {
                    attribute_after_any = true;
                }
            }
            // A facet (length, pattern, minInclusive, …) is a simpleType constraint and has no place
            // in a complexContent restriction (XSD; XSTS Additional_w3c/test65911_3).
            Some(l) if is_facet(l) => {
                ctx.error("a facet may not appear in a complexContent derivation".to_string());
            }
            _ => {}
        }
    }
    if groups > 1 {
        ctx.error("a complexContent derivation may contain at most one model group".to_string());
    }
    if any_attrs > 1 {
        ctx.error("a complexContent derivation may contain at most one anyAttribute".to_string());
    }
    // The model group must precede the attribute declarations, and anyAttribute must come last
    // (XSD schema-for-schemas order; XSTS ComplexType_w3c/ctG051,ctG077).
    if group_after_attribute {
        ctx.error(
            "a model group must precede attributes in a complexContent derivation".to_string(),
        );
    }
    if attribute_after_any {
        ctx.error(
            "xs:anyAttribute must be the last attribute in a complexContent derivation".to_string(),
        );
    }
}

/// Schema-representation checks for an `xs:element` / `xs:attribute` declaration or reference.
/// An identity constraint may not precede the inline type definition of an `xs:element`
/// (child order `(annotation?, (simpleType | complexType)?, (unique | key | keyref)*)`; XSTS
/// `IdentityConstraint_w3c/idZ003`).
/// XSD 1.1 Type Alternative constraint (schema-alternative): each `<xs:alternative>`'s type must be
/// validly derived from (or equal to) the element's `{declared type}`; `xs:anyType`/`xs:error`
/// alternatives and an `xs:anyType`-declared element always satisfy it (XSTS typeAlternatives/
/// `s3_12si03`, CTA/cta9008err). Named alternatives and their bases use expanded identities.
fn check_type_alternative_derivation(
    node: SchemaRef<'_>,
    alternatives: &[SchemaRef<'_>],
    ctx: &Ctx,
) {
    if alternatives.is_empty() || ctx.version() != crate::xsd::schema_options::SchemaVersion::Xsd11
    {
        return;
    }
    // The element's declared type: a `type` attribute, else an inline type, else `xs:anyType`.
    let declared = match attr(node, "type") {
        Some(t) => type_reference_key(ctx, node, &t),
        None => {
            // An inline element type or no type at all: the declared type is not a resolvable named
            // type here, so skip (everything derives from an anyType/inline default — no error).
            return;
        }
    };
    if key_ns(&declared) == Some(XSD_NS)
        && matches!(key_local(&declared), "anyType" | "anySimpleType")
    {
        return;
    }
    // A union declared type admits its member types (and their subtypes) as alternatives, which are
    // not "derived from" the union in the restriction/extension sense (XSTS CTA/cta0014, cta0015).
    // Rather than enumerate members (inline members are hard to name), skip the derivation check for
    // a union-declared element — leniency here avoids false negatives.
    if declared_is_union(ctx, &declared) {
        return;
    }
    for &alt in alternatives {
        // Only a *named* alternative type is checked against the derivation table; an inline
        // `<xs:complexType>`/`<xs:simpleType>` whose only base is the implicit `xs:anyType` cannot
        // be derived from a named declared type.
        if let Some(t) = attr(alt, "type") {
            let a = type_reference_key(ctx, alt, &t);
            if !alt_type_derives_from(ctx, &a, &declared) {
                ctx.error(format!(
                    "xs:alternative type {a:?} is not validly derived from the element's declared type {declared:?}"
                ));
            }
        } else if let Some(inline) = xsd_children(alt)
            .find(|&c| matches!(c.local_name(), Some("complexType" | "simpleType")))
            && !inline_alt_derives_from(inline, ctx, &declared)
        {
            ctx.error(format!(
                "xs:alternative inline type is not validly derived from the element's declared type {declared:?}"
            ));
        }
    }
}

/// Whether the inline `<xs:complexType>`/`<xs:simpleType>` alternative type derives from the named
/// declared type: its explicit `restriction`/`extension` base must derive from `declared`; an inline
/// type with no such base has the implicit `xs:anyType` base and so derives only from `xs:anyType`.
pub(super) fn inline_alt_derives_from(inline: SchemaRef<'_>, ctx: &Ctx, declared: &str) -> bool {
    named_derivation_base(ctx, inline)
        .is_some_and(|base| alt_type_derives_from(ctx, &base, declared))
}

/// The expanded name of the base type that the `restriction` or `extension` of type definition
/// `node` names. A `restriction` without a `base` attribute restricts the simple type defined
/// inside it, so the walk continues into that type. `None` when no named base exists.
fn named_derivation_base(ctx: &Ctx, mut node: SchemaRef<'_>) -> Option<String> {
    loop {
        let derivation = xsd_children(node)
            .chain(xsd_children(node).flat_map(xsd_children))
            .find(|&c| is_xsd(c, "restriction") || is_xsd(c, "extension"))?;
        if let Some(base) = attr(derivation, "base") {
            return Some(type_reference_key(ctx, derivation, &base));
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The inline simple-type walk must descend before repeating.")]
        node = xsd_children(derivation).find(|&c| is_xsd(c, "simpleType"))?;
    }
}

/// Whether a restricting element's type `r` is validly derived from the base element's type `b` for
/// the §3.9.6 `Elt:Elt` *`NameAndTypeOK`* particle-restriction constraint: direct/transitive derivation
/// (`alt_type_derives_from`), or — when `b` is a union — derivation from one of its member types
/// (Type Derivation OK (Simple) clause 2.2.4; XSTS Simple/simple010,012,013 vs Particles/particlesIk025).
pub(super) fn element_restriction_type_ok(ctx: &Ctx, r: &str, b: &str, depth: u32) -> bool {
    let alternative_only_ur = (!r.contains('\u{1f}') || key_ns(r) == Some(XSD_NS))
        && matches!(local_ref(key_local(r)), "anyType" | "anySimpleType");
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back((b.to_string(), depth));
    while let Some((current, cur_depth)) = queue.pop_front() {
        if !ctx.admit_derivation_depth(cur_depth as usize) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        if !visited.insert(current.clone()) {
            continue;
        }
        // Everything is validly derived from the ur-types, so a `xs:anyType`/`xs:anySimpleType`
        // base element admits any restricting type (XSTS SimpleType_w3c/stZ067 anySimpleType->union).
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "key_ns returns Some only when the key contains the U+001F separator, so current.contains(U+001F) is implied by key_ns == Some(XSD_NS).")]
        let has_xsd_ns = current.contains('\u{1f}') && key_ns(&current) == Some(XSD_NS);
        if (has_xsd_ns && matches!(key_local(&current), "anyType" | "anySimpleType"))
            || (!current.contains('\u{1f}')
                && matches!(local_ref(&current), "anyType" | "anySimpleType"))
        {
            return true;
        }
        // CTA's ur-type exceptions do not make an ur-type derive from a narrower type.
        if !alternative_only_ur && alt_type_derives_from(ctx, r, &current) {
            return true;
        }
        for member in union_member_locals(ctx, &current) {
            if !visited.contains(&member) {
                queue.push_back((member, cur_depth + 1));
            }
        }
    }
    false
}

/// Whether alternative type `alt` is validly derived from (or equal to) `declared`, following both
/// the built-in derivation hierarchy and user restriction/extension chains.
pub(super) fn alt_type_derives_from(ctx: &Ctx, alt: &str, declared: &str) -> bool {
    if alt.contains('\u{1f}') || declared.contains('\u{1f}') {
        let builtin =
            |name: &str| (key_ns(name) == Some(XSD_NS)).then(|| BuiltIn::resolve(key_local(name)));
        let builtin_ok = |name: &str| {
            matches!((builtin(name), builtin(declared)),
                (Some(d), Some(b)) if d != BuiltIn::Unsupported && b != BuiltIn::Unsupported
                    && crate::xsd::validate::check::builtin_derives_from(d, b))
        };
        if alt == declared
            || (key_ns(alt) == Some(XSD_NS)
                && matches!(key_local(alt), "error" | "anyType" | "anySimpleType"))
            || (key_ns(declared) == Some(XSD_NS)
                && matches!(key_local(declared), "anyType" | "anySimpleType"))
        {
            return true;
        }
        let mut current = alt.to_string();
        let mut seen = BTreeSet::new();
        while seen.insert(current.clone()) {
            if !ctx.admit_derivation_depth(seen.len()) {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                    false;
            }
            if builtin_ok(&current) {
                return true;
            }
            let Some(&(idx, node)) = ctx
                .simple_types_ns
                .get(&current)
                .or_else(|| ctx.complex_types_ns.get(&current))
            else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                    false;
            };
            let Some(base) = named_derivation_base(ctx, NodeRef::new(ctx.doc(idx), node)) else {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                    false;
            };
            current = base;
            if current == declared {
                return true;
            }
        }
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
            false;
    }
    let alt = local_ref(alt);
    let declared = local_ref(declared);
    if alt == declared || matches!(alt, "error" | "anyType" | "anySimpleType") {
        return true;
    }
    let builtin_ok = |name: &str| match (BuiltIn::resolve(name), BuiltIn::resolve(declared)) {
        (BuiltIn::Unsupported, _) | (_, BuiltIn::Unsupported) => false,
        (derived, base) => crate::xsd::validate::check::builtin_derives_from(derived, base),
    };
    if builtin_ok(alt) {
        return true;
    }
    let mut current = alt.to_string();
    let mut seen = BTreeSet::new();
    while seen.insert(current.clone()) {
        if !ctx.admit_derivation_depth(seen.len()) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        let Some(next) = type_derivation_base(ctx, &current) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let next = local_ref(&next).to_string();
        if next == declared || builtin_ok(&next) {
            return true;
        }
        current = next;
    }
    false
}

pub(super) fn check_element_child_order(node: SchemaRef<'_>, ctx: &Ctx) {
    // Only the final `<xs:alternative>` may omit its `test` attribute (the default alternative);
    // an earlier one without `test` is an error (XSD 1.1 §3.4.3; XSTS CTA/cta9001err).
    let alternatives: Vec<SchemaRef<'_>> = xsd_children(node)
        .filter(|&c| is_xsd(c, "alternative"))
        .collect();
    for (i, &alt) in alternatives.iter().enumerate() {
        if i + 1 < alternatives.len() && attr(alt, "test").is_none() {
            ctx.error("only the final xs:alternative may omit its 'test' attribute".to_string());
        }
        // The `test` attribute is an XPath expression; a syntactically invalid one makes the schema
        // invalid (XSD 1.1 §3.4.3; XSTS typeAlternatives/s3_12si04, s3_12si05). A `cast as` /
        // `castable as` whose target is a complex type the schema declares is also a static error —
        // the target of a cast must be an atomic type (XSTS typeAlternatives/s3_12ii06). Only under
        // XSD 1.1, where `xs:alternative` is a recognized construct.
        if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
            && let Some(test) = attr(alt, "test")
        {
            match XPath::compile(&test) {
                Err(_) => ctx.error(format!(
                    "xs:alternative test {test:?} is not a valid XPath expression"
                )),
                Ok(xp) => {
                    for ty in xp.cast_target_types() {
                        if ctx.ref_is_knowable(alt, ty)
                            && ctx.complex_types.contains_key(local_ref(ty))
                        {
                            ctx.error(format!(
                                "xs:alternative test casts to complex type {ty:?} (a cast target must be atomic)"
                            ));
                        }
                    }
                }
            }
        }
    }
    check_type_alternative_derivation(node, &alternatives, ctx);
    let mut seen_constraint = false;
    for c in xsd_children(node) {
        match c.local_name() {
            Some("unique" | "key" | "keyref") => seen_constraint = true,
            Some("simpleType" | "complexType") if seen_constraint => {
                ctx.error(
                    "xs:element inline type must precede its identity constraints".to_string(),
                );
                break;
            }
            _ => {}
        }
    }
}

/// The `base` of the nearest ancestor `<xs:restriction>` of `node`, if any.
pub(super) fn enclosing_restriction_base(node: SchemaRef<'_>) -> Option<CompactString> {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if is_xsd(p, "restriction") {
            return attr(p, "base");
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The enclosing derivation walk must advance to the parent.")]
        cur = p.parent();
    }
    None
}

/// Whether a `<group>` child of an `xs:all` is *not* a valid all-group reference (XSD 1.1): it has no
/// `ref` (an inline group is not allowed in a content model) or its `ref` resolves to a `sequence`/
/// `choice` group. An unresolvable `ref` returns `false` so imported groups stay lenient (FN-safe).
pub(super) fn group_ref_is_non_all(node: SchemaRef<'_>, ctx: &Ctx) -> bool {
    let Some(r) = attr(node, "ref") else {
        return true;
    };
    let Some((idx, gnode)) = group_loc(ctx, node, &r) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let gdoc = ctx.doc(idx);
    xsd_children(NodeRef::new(gdoc as &dyn Navigator, gnode))
        .any(|c| matches!(c.local_name(), Some("sequence" | "choice")))
}

/// A reference to a group whose model is `all` inherits the all-group occurrence limits: the
/// reference's minOccurs and maxOccurs must both be 0 or 1 (XSD cos-all-limited; XSTS
/// `Particles_w3c/particlesEa023,particlesEa025`).
fn check_all_group_reference(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(r) = attr(node, "ref") else {
        return;
    };
    let Some((idx, gnode)) = group_loc(ctx, node, &r) else {
        return;
    };
    let gdoc = ctx.doc(idx);
    if !xsd_children(NodeRef::new(gdoc as &dyn Navigator, gnode)).any(|c| is_xsd(c, "all")) {
        return;
    }
    let bad = |name: &str| attr(node, name).is_some_and(|m| !matches!(m.trim(), "0" | "1"));
    if bad("minOccurs") || bad("maxOccurs") {
        ctx.error("a reference to an all-group must have minOccurs/maxOccurs 0 or 1".to_string());
    }
    // When composed inside another `all` (XSD 1.1), the reference must have minOccurs = maxOccurs = 1
    // (XSTS All/all009).
    if node.parent().is_some_and(|p| is_xsd(p, "all")) {
        let not_one = |name: &str| attr(node, name).is_some_and(|m| m.trim() != "1");
        if not_one("minOccurs") || not_one("maxOccurs") {
            ctx.error(
                "a reference to an all-group nested in an all must have minOccurs = maxOccurs = 1"
                    .to_string(),
            );
        }
    }
    // An `all` group must be the whole content model, so a reference to an all-group may not be
    // nested inside a `sequence`/`choice`; in XSD 1.0 it also may not be nested inside another `all`,
    // but XSD 1.1 lets all-groups compose (XSD cos-all-limited; XSTS ModelGroups_w3c/mgA020,
    // All/all007,all206).
    let xsd10 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10;
    if node.parent().is_some_and(|p| {
        p.namespace_uri() == Some(XSD_NS)
            && (matches!(p.local_name(), Some("sequence" | "choice"))
                || (xsd10 && p.local_name() == Some("all")))
    }) {
        ctx.error(
            "a reference to an all-group may not be nested inside another model group".to_string(),
        );
    }
}

/// A model-group compositor (`all`/`sequence`/`choice`) takes no `name` and only contains particles;
/// `xs:all` is limited to maxOccurs 0/1 (XSTS `ModelGroups_w3c/mgA013,mgB008`).
/// A top-level xs:group / xs:attributeGroup is a named definition; a local one is a `ref` that
/// carries only an annotation. A named model group holds exactly one compositor.
pub(super) fn check_group_or_attribute_group(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    is_global: bool,
) {
    if is_global {
        if node
            .as_element()
            .and_then(|element| element.attribute("name"))
            .map(Cow::into_owned)
            .is_none()
        {
            ctx.error(format!("global xs:{local} requires a 'name'"));
        }
        // A named (global) group/attributeGroup definition carries no occurrence — minOccurs/
        // maxOccurs belong on a reference (XSTS Group_w3c/groupD001).
        for occ in ["minOccurs", "maxOccurs"] {
            if node
                .as_element()
                .and_then(|element| element.attribute(occ))
                .map(Cow::into_owned)
                .is_some()
            {
                ctx.error(format!(
                    "a global xs:{local} definition must not have '{occ}'"
                ));
            }
        }
        if local == "group" {
            let compositors = named_group_compositor_count(node);
            if compositors != 1 {
                ctx.error(
                    "named xs:group must contain exactly one all/sequence/choice".to_string(),
                );
            }
            // The model group that is a named group's {term} carries no occurrence constraints —
            // minOccurs/maxOccurs belong on the reference, not the definition (XSD schema-for-
            // schemas namedGroup; XSTS Additional_w3c/test73457).
            for c in xsd_children(node) {
                if matches!(c.local_name(), Some("all" | "sequence" | "choice")) {
                    if c.as_element()
                        .and_then(|element| element.attribute("minOccurs"))
                        .map(Cow::into_owned)
                        .is_some()
                    {
                        ctx.error(
                            "the model group of a named xs:group must not have 'minOccurs'"
                                .to_string(),
                        );
                    }
                    if c.as_element()
                        .and_then(|element| element.attribute("maxOccurs"))
                        .map(Cow::into_owned)
                        .is_some()
                    {
                        ctx.error(
                            "the model group of a named xs:group must not have 'maxOccurs'"
                                .to_string(),
                        );
                    }
                }
            }
        } else {
            check_duplicate_attributes(node, ctx);
            // An attributeGroup's content is limited to attributes, attributeGroup refs, and a
            // trailing anyAttribute — never element/model-group particles (XSD src-attribute_group;
            // XSTS AttributeGroup_w3c/attgD012).
            for c in xsd_children(node) {
                if !matches!(
                    c.local_name(),
                    Some("annotation" | "attribute" | "attributeGroup" | "anyAttribute")
                ) {
                    ctx.error(
                        "an xs:attributeGroup may only contain attributes and attributeGroup references"
                            .to_string(),
                    );
                }
            }
        }
    } else if local_group_has_name(node) {
        ctx.error(format!(
            "local xs:{local} must be a 'ref', not a named definition"
        ));
    } else {
        // A local group/attributeGroup reference carries no content but an annotation (XSTS
        // AttributeGroup_w3c/attgD037; XSD src-model_group/src-attribute_group).
        if node
            .as_element()
            .and_then(|element| element.attribute("ref"))
            .map(Cow::into_owned)
            .is_some()
            && xsd_children(node).any(|c| c.local_name() != Some("annotation"))
        {
            ctx.error(format!(
                "an xs:{local} reference may only contain an annotation"
            ));
        }
        if is_model_group(local) {
            check_all_group_reference(node, ctx);
        }
    }
}

fn named_group_compositor_count(node: SchemaRef<'_>) -> usize {
    xsd_children(node)
        .filter(|&child| matches!(child.local_name(), Some("all" | "sequence" | "choice")))
        .count()
}

fn is_model_group(local: &str) -> bool {
    local == "group"
}

fn local_group_has_name(node: SchemaRef<'_>) -> bool {
    node.as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_some()
}

pub(super) fn check_compositor(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    if node
        .as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_some()
    {
        ctx.error(format!("xs:{local} must not have a 'name'"));
    }
    if xsd_children(node).any(|c| {
        !matches!(
            c.local_name(),
            Some("element" | "any" | "group" | "sequence" | "choice" | "all" | "annotation")
        )
    }) {
        ctx.error(format!("xs:{local} may only contain particles"));
    }
    if local == "all" {
        check_all_group_occurrence(node, ctx);
        let xsd10 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10;
        // A direct nested model group (`sequence`/`choice`/`all`) is never allowed inside an `all`.
        // A `group` reference is allowed in XSD 1.1 only when it references another all-group (its
        // occurrence 1/1 is checked in check_all_group_reference); in 1.0 no group ref is allowed
        // (XSD cos-all-limited / the `all` content model; XSTS ModelGroups_w3c/mgQ004,
        // All/all007,all008,all011).
        if xsd_children(node).any(|c| match c.local_name() {
            Some("sequence" | "choice" | "all") => true,
            Some("group") => xsd10 || group_ref_is_non_all(c, ctx),
            _ => false,
        }) {
            ctx.error(
                "xs:all may only contain element particles or a reference to an all-group"
                    .to_string(),
            );
        }
        if xsd10 {
            check_all_group_xsd10(node, ctx);
        }
    }
    if local == "sequence" {
        check_sequence_boundary_upa(node, ctx);
    }
    if local == "choice" && !ctx.imports_present {
        // Two wildcard branches of a choice whose namespaces overlap are ambiguous — an instance
        // element in the shared namespace could be attributed to either (Unique Particle
        // Attribution; XSTS Wildcards_w3c/wildI009). As in `sequence_boundary_ambiguous`, the
        // `##other` overlap is relative to the target namespace and cannot be settled from the
        // loaded documents when imports are present (XSTS Additional_w3c/addB194).
        let target = ctx.target_ns.as_deref();
        let mut wildcard_count = 0usize;
        let mut any_count = 0usize;
        let mut other_count = 0usize;
        let mut has_non_target_list_uri = false;
        let mut seen_list_ns: super::super::secure_collections::Set<Option<String>> =
            super::super::secure_collections::Set::new();
        let mut wildcard_overlap = false;
        for c in xsd_children(node).filter(|&c| c.local_name() == Some("any")) {
            let wildcard = parse_wildcard(c, ctx);
            wildcard_count += 1;
            match wildcard.namespace {
                WildcardNs::Any => {
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "any_count starts at 0, stops on has_any && wildcard_count >= 2, and is only ever tested via any_count >= 1")]
                    any_count += 1;
                }
                WildcardNs::Other => {
                    other_count += 1;
                }
                WildcardNs::List(list) => {
                    let mut local_seen: super::super::secure_collections::Set<Option<String>> =
                        super::super::secure_collections::Set::new();
                    for ns in list {
                        if !local_seen.insert(ns.clone()) {
                            continue;
                        }
                        if ns.as_deref().is_some_and(|u| Some(u) != target) {
                            has_non_target_list_uri = true;
                        }
                        if !seen_list_ns.insert(ns) {
                            wildcard_overlap = true;
                        }
                    }
                }
                WildcardNs::NotList(_) => {}
            }
            // #[gamma::skip(relational.ge_to_gt, tag = "timeout", reason = "Weakening the any-wildcard overlap check timed out during mutation testing.")]
            let has_any = any_count >= 1;
            // #[gamma::skip(logical.or_to_and, tag = "timeout", reason = "Turning the any-wildcard/other-wildcard overlap disjunction into a conjunction timed out during mutation testing.")]
            let any_or_other_overlap = (has_any && wildcard_count >= 2) || other_count >= 2;
            if any_or_other_overlap || (other_count >= 1 && has_non_target_list_uri) {
                wildcard_overlap = true;
            }
            if wildcard_overlap {
                ctx.error(
                    "xs:choice has overlapping wildcard branches (Unique Particle Attribution)"
                        .to_string(),
                );
                break;
            }
        }
        // Two branches of a choice that begin with the same required element are ambiguous — the
        // leading element cannot be attributed to a unique branch (Unique Particle Attribution;
        // XSTS ModelGroups_w3c/mgS002).
        let mut leads: super::super::secure_collections::Set<String> =
            super::super::secure_collections::Set::new();
        for c in xsd_children(node) {
            if let Some(lead) = leading_element_name(c)
                && !leads.insert(lead.clone())
            {
                ctx.error(format!(
                    "xs:choice branches share the leading element {lead:?} (Unique Particle Attribution)"
                ));
            }
        }
    }
}

/// The name of the required leading element of a particle, or `None` when it cannot be determined
/// soundly (an optional or composite first particle, a wildcard, or a group reference). Used to
/// detect ambiguous choice branches that share a first element.
pub(super) fn leading_element_name(node: SchemaRef<'_>) -> Option<String> {
    match node.local_name() {
        Some("element") => {
            let (min, _) = occurs(node);
            (min >= 1)
                .then(|| attr(node, "name").or_else(|| attr(node, "ref")))
                .flatten()
                .map(|n| local_ref(n.trim()).to_string())
        }
        Some("sequence") => {
            let (min, _) = occurs(node);
            if min < 1 {
                return None;
            }
            leading_element_name(xsd_children(node).next()?)
        }
        _ => None,
    }
}

/// XSD 1.0 restricts `xs:all` further than 1.1: no wildcard (`xs:any`) child, and every element
/// child is limited to maxOccurs 0/1 (cos-all-limited). These are 1.1 relaxations, so they are only
/// errors under [`SchemaVersion::Xsd10`](crate::xsd::schema_options::SchemaVersion::Xsd10) (XSTS
/// `Particles_w3c/particles00104m1`, `Additional_w3c/addB095`, `ModelGroups_w3c/mgA016,mgA020`).
fn check_all_group_xsd10(node: SchemaRef<'_>, ctx: &Ctx) {
    for c in xsd_children(node) {
        match c.local_name() {
            Some("any") => {
                ctx.error("xs:all may not contain a wildcard in XSD 1.0".to_string());
            }
            Some("element") if !matches!(occurs(c).1, MaxOccurs::Bounded(0 | 1)) => {
                ctx.error(
                    "an xs:all element child must have maxOccurs 0 or 1 in XSD 1.0".to_string(),
                );
            }
            _ => {}
        }
    }
}

fn check_all_group_occurrence(node: SchemaRef<'_>, ctx: &Ctx) {
    if attr(node, "minOccurs").is_some_and(|m| !matches!(m.trim(), "0" | "1")) {
        ctx.error("xs:all must have minOccurs 0 or 1".to_string());
    }
    // An xs:all's maxOccurs is fixed at 1 in XSD 1.0; XSD 1.1 relaxes it to 0 or 1
    // (cos-all-limited.2; XSTS ModelGroups_w3c/mgC009 [1.0], mgO001/mgO018 [1.1]).
    let allowed_all_max: &[&str] =
        if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11 {
            &["0", "1"]
        } else {
            &["1"]
        };
    if attr(node, "maxOccurs").is_some_and(|m| !allowed_all_max.contains(&m.trim())) {
        ctx.error("xs:all must have maxOccurs 1".to_string());
    }
    // minOccurs may not exceed maxOccurs (e.g. XSD 1.1 permits an all-group maxOccurs="0", but the
    // default minOccurs="1" then exceeds it; XSTS ModelGroups_w3c/mgC009,mgAb003).
    {
        let (min, max) = parsed_all_occurrence_bounds(node);
        if max.is_some_and(|max| min > max) {
            ctx.error("xs:all minOccurs exceeds maxOccurs".to_string());
        }
    }
    // The element names within a single all group must be distinct (XSTS ModelGroups_w3c/mgQ001).
    let mut names: super::super::secure_collections::Set<String> =
        super::super::secure_collections::Set::new();
    for c in xsd_children(node) {
        if c.local_name() != Some("element") {
            continue;
        }
        if let Some(n) = attr(c, "name").or_else(|| attr(c, "ref")) {
            let n = local_ref(n.trim()).to_string();
            if !names.insert(n.clone()) {
                ctx.error(format!("xs:all has a duplicate element {n:?}"));
            }
        }
    }
    // An all group may only be the whole content model (parented by a complexType, a
    // complexContent restriction/extension, or a named group) — never nested in another model
    // group (XSD cos-all-limited; XSTS Particles_w3c).
    if node.parent().is_some_and(|p| {
        p.namespace_uri() == Some(XSD_NS)
            && matches!(p.local_name(), Some("sequence" | "choice" | "all"))
    }) {
        ctx.error("xs:all may not be nested inside another model group".to_string());
    }
}

fn parsed_all_occurrence_bounds(node: SchemaRef<'_>) -> (u64, Option<u64>) {
    let min = attr(node, "minOccurs").map_or(1, |m| m.trim().parse::<u64>().unwrap_or(1));
    let max = attr(node, "maxOccurs").and_then(|m| m.trim().parse::<u64>().ok());
    (min, max)
}

/// Whether a referenced complex type's `final` (or the schema `finalDefault`) blocks the given
/// derivation `method` (`extension`/`restriction`) (XSD Derivation Valid; XSTS
/// `ComplexType_w3c/ctI006`). Import-free.
fn complex_type_final_blocks(ctx: &Ctx, name: &str, method: &str) -> bool {
    let location = if name.contains('\u{1f}') {
        ctx.complex_types_ns.get(name)
    } else if ctx.type_locals_unambiguous() {
        ctx.complex_types.get(local_ref(name))
    } else {
        None
    };
    let Some(&(idx, node)) = location else {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    };
    let doc = ctx.doc(idx);
    let Some(final_attr) = attr(NodeRef::new(doc as &dyn Navigator, node), "final").or_else(|| {
        doc.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .and_then(|root| attr(root, "finalDefault"))
    }) else {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    };
    let f = final_attr.trim();
    f == "#all" || f.split_whitespace().any(|t| t == method)
}

/// A wildcard's `namespace` is `##any` | `##other` | a list of (URI | `##targetNamespace` |
/// `##local`); any other `##`-prefixed token is invalid (XSTS `Wildcards_w3c/wildC035`).
pub(super) fn check_wildcard_namespace(node: SchemaRef<'_>, ctx: &Ctx) {
    // `notQName` and `notNamespace` are XSD 1.1 additions; a 1.0 wildcard using them is invalid
    // (XSD 1.0 has only `namespace`/`processContents`). Spec-over-corpus: this rejects the WG
    // `sg-and-defined-Sibling-*` 1.0 schemas at the cost of untagged IBM 1.1 tests the harness runs
    // under 1.0 (recorded in the divergence inventory).
    if ctx.version() != crate::xsd::schema_options::SchemaVersion::Xsd11 {
        if attr(node, "notQName").is_some() {
            ctx.error("'notQName' on a wildcard requires XSD 1.1".to_string());
        }
        if attr(node, "notNamespace").is_some() {
            ctx.error("'notNamespace' on a wildcard requires XSD 1.1".to_string());
        }
    }
    // `namespace` and `notNamespace` are mutually exclusive on a wildcard (XSD 1.1 src-wildcard.2;
    // XSTS Wildcards_w3c/wild007,wild008,wild020,wild021).
    if attr(node, "namespace").is_some() && attr(node, "notNamespace").is_some() {
        ctx.error("a wildcard may not have both 'namespace' and 'notNamespace'".to_string());
    }
    if let Some(v) = attr(node, "namespace") {
        let tokens: Vec<&str> = v.split_whitespace().collect();
        let valid = match tokens.as_slice() {
            ["##any" | "##other"] => true,
            _ => tokens
                .iter()
                .all(|t| !t.starts_with("##") || matches!(*t, "##targetNamespace" | "##local")),
        };
        if !valid {
            ctx.error(format!("invalid wildcard namespace {v:?}"));
        }
    }
}

/// A repeatable (or optional) wildcard immediately followed in a sequence by a particle it can match
/// is ambiguous: an instance element could be attributed to the wildcard or to the following
/// particle (Unique Particle Attribution; XSTS `Wildcards_w3c/wildI013`, `Additional_w3c/addB121`).
fn check_sequence_boundary_upa(node: SchemaRef<'_>, ctx: &Ctx) {
    let xsd10 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10;
    // A repeatable (flexible) element/wildcard `a` is ambiguous with any element/wildcard that can
    // *immediately* follow it — i.e. reachable by skipping only nullable (`minOccurs="0"`) particles.
    // Scanning stops at the first particle that must occur: a required group (e.g. a `choice` between
    // two same-named elements) genuinely separates `a` from what follows, so there is no boundary
    // ambiguity (XSTS saxonData/All/all234; addB113/addB121/wildI013 cover the adjacent cases).
    let particles: Vec<SchemaRef<'_>> = xsd_children(node)
        .filter(|&c| {
            matches!(
                c.local_name(),
                Some("element" | "any" | "choice" | "sequence" | "all" | "group")
            )
        })
        .collect();
    let nullable = |p: SchemaRef<'_>| occurs(p).0 == 0;
    'outer: for (i, &a) in particles.iter().enumerate() {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "sequence_boundary_ambiguous returns false without side effects for every non-element/non-wildcard first particle")]
        !matches!(a.local_name(), Some("element" | "any")) {
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "The subsequent boundary predicate returns false without side effects for every non-leaf first particle")]
            continue;
        }
        let (min, max) = occurs(a);
        // Ambiguity at the boundary requires a *flexible* count (maxOccurs > minOccurs): a fixed
        // count consumes exactly that many, leaving no choice (XSTS ModelGroups_w3c/mgZ005), and a
        // maxOccurs="0" particle never occurs (XSTS Particles_w3c/particlesJd005).
        let flexible = match max {
            MaxOccurs::Unbounded => true,
            MaxOccurs::Bounded(m) => m > min,
        };
        if !flexible {
            continue;
        }
        for &b in &particles[i + 1..] {
            if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "sequence_boundary_ambiguous already returns false without side effects for every non-leaf second particle")]
            matches!(b.local_name(), Some("element" | "any"))
                && sequence_boundary_ambiguous(a, b, ctx, xsd10)
            {
                ctx.error(
                    "a repeatable particle is ambiguous with the following particle in a sequence \
                     (Unique Particle Attribution)"
                        .to_string(),
                );
                continue 'outer;
            }
            // A required particle separates `a` from everything after it.
            if !nullable(b) {
                break;
            }
        }
    }
}

/// Whether a flexible element/wildcard `a` is Unique-Particle-Attribution-ambiguous with a following
/// element/wildcard `b` at a sequence boundary.
pub(super) fn sequence_boundary_ambiguous(
    a: SchemaRef<'_>,
    b: SchemaRef<'_>,
    ctx: &Ctx,
    xsd10: bool,
) -> bool {
    match (a.local_name(), b.local_name()) {
        // XSD 1.1 relaxes Unique Particle Attribution so a wildcard that competes with a following
        // wildcard or element is *not* ambiguous (the element/earlier particle wins); this ambiguity
        // is a violation only in XSD 1.0 (XSTS Additional_w3c/addB121: "invalid in XSD 1.0, valid in
        // XSD 1.1", Wildcards_w3c/wildI013).
        // Two wildcards competing at a boundary are ambiguous only when their namespace sets
        // overlap. `##other` is defined relative to the target namespace, so with imports present
        // the overlap cannot be settled from the loaded documents alone (XSTS
        // Additional_w3c/addB194 pairs `##other` wildcards this rule would otherwise reject).
        (Some("any"), Some("any")) => {
            !ctx.imports_present
                && wildcard_ns_overlap(
                    &parse_wildcard(a, ctx).namespace,
                    &parse_wildcard(b, ctx).namespace,
                    ctx.target_ns.as_deref(),
                )
        }
        // A ##any wildcard matches any following element unconditionally — unless its XSD 1.1
        // `notQName` excludes that following sibling (XSTS wildcard/s3_10_1v05,v06).
        (Some("any"), Some("element")) if xsd10 => {
            matches!(parse_wildcard(a, ctx).namespace, WildcardNs::Any)
                && !wildcard_notqname_excludes_sibling(a, b, ctx)
        }
        // A repeatable element followed by a same-named element is ambiguous at the boundary
        // (XSTS Additional_w3c/addB113). Compared on expanded names, so two like-named elements in
        // different namespaces are not confused for one.
        (Some("element"), Some("element")) => {
            declared_expanded_name(a, ctx, "elementFormDefault")
                == declared_expanded_name(b, ctx, "elementFormDefault")
        }
        _ => false,
    }
}

/// Whether a wildcard's XSD 1.1 `notQName` excludes the given sibling element particle, so the two
/// do not compete for Unique Particle Attribution. `##definedSibling` excludes every element named
/// elsewhere in the content model (the sibling here always qualifies); `##defined` excludes any
/// globally-declared element; an explicit `QName` token excludes the matching element (XSTS
/// `wildcard/s3_10_1v05,s3_10_1v06`).
pub(super) fn wildcard_notqname_excludes_sibling(
    wildcard: SchemaRef<'_>,
    elem: SchemaRef<'_>,
    ctx: &Ctx,
) -> bool {
    let Some(nq) = attr(wildcard, "notQName") else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let Some(elem_name) = attr(elem, "name").or_else(|| attr(elem, "ref")) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    let elem_local = local_ref(elem_name.trim());
    for tok in nq.split_whitespace() {
        match tok {
            "##definedSibling" => return true,
            "##defined" => {
                if ctx.elements.contains_key(elem_local) {
                    return true;
                }
            }
            _ => {
                if local_ref(tok) == elem_local {
                    return true;
                }
            }
        }
    }
    false
}

/// Every explicit `QName` in a wildcard's `notQName` must lie in a namespace the wildcard would
/// otherwise match (excluding a name the wildcard already forbids is meaningless and an error); the
/// `##defined`/`##definedSibling` tokens are not `QNames` and are skipped (XSD 1.1 `src-wildcard`;
/// XSTS `Wildcards_w3c/wild031..wild039`). FN-safe: only a name whose namespace is definitely
/// disallowed is flagged.
pub(super) fn check_wildcard_not_qname(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(nq) = attr(node, "notQName") else {
        return;
    };
    let namespace = attr(node, "namespace");
    let not_namespace = attr(node, "notNamespace");
    let target = ctx.target_ns.as_deref();
    for tok in nq.split_whitespace() {
        if tok == "##defined" || tok == "##definedSibling" {
            continue;
        }
        let (prefix, local) = tok
            .split_once(':')
            .map_or((None, tok), |(p, l)| (Some(p), l));
        // Each notQName token must be a valid QName (wild038/039).
        if !is_ncname(local) || prefix.is_some_and(|p| !is_ncname(p)) {
            ctx.error(format!("notQName {tok:?} is not a valid QName"));
            continue;
        }
        // A prefix must resolve to an in-scope namespace (wild036/037).
        if let Some(p) = prefix
            && node.namespace_for_prefix(Some(p)).is_none()
        {
            ctx.error(format!("notQName {tok:?} uses an undeclared prefix"));
            continue;
        }
        let name_ns = node.namespace_for_prefix(prefix);
        if !wildcard_ns_allows(
            namespace.as_deref(),
            not_namespace.as_deref(),
            name_ns,
            target,
        ) {
            ctx.error(format!(
                "notQName {tok:?} is not in a namespace the wildcard permits"
            ));
        }
    }
}

/// Whether a wildcard whose namespace constraint is given by `namespace` (or, exclusively,
/// `not_namespace`) permits the namespace `name_ns` (`None` = the absent/no-namespace). `target` is
/// the schema's target namespace.
fn wildcard_ns_allows(
    namespace: Option<&str>,
    not_namespace: Option<&str>,
    name_ns: Option<&str>,
    target: Option<&str>,
) -> bool {
    let in_set = |tok: &str| match tok {
        "##targetNamespace" => name_ns == target,
        "##local" => name_ns.is_none(),
        uri => name_ns == Some(uri),
    };
    if let Some(ns) = namespace {
        let tokens: Vec<&str> = ns.split_whitespace().collect();
        match tokens.as_slice() {
            ["##any"] => true,
            // `##other`: any namespace other than the target and other than absent.
            ["##other"] => name_ns.is_some() && name_ns != target,
            _ => tokens.iter().any(|t| in_set(t)),
        }
    } else if let Some(nn) = not_namespace {
        !nn.split_whitespace().any(in_set)
    } else {
        true
    }
}

/// `xs:simpleContent` / `xs:complexContent` must wrap exactly one restriction or extension (XSTS
/// `ComplexType_w3c/ctC009`).
pub(super) fn check_derivation_wrapper(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    let derivations = xsd_children(node)
        .filter(|&c| matches!(c.local_name(), Some("restriction" | "extension")))
        .count();
    if derivations != 1 {
        ctx.error(format!(
            "xs:{local} must contain exactly one restriction or extension"
        ));
    }
}

/// The set of no-namespace attributes the schema-for-schemas allows on each XSD element (XSD 1.0
/// plus the 1.1 additions exemel supports). `None` means "don't check this element".
fn allowed_attributes(local: &str) -> Option<&'static [&'static str]> {
    Some(match local {
        "schema" => &[
            "id",
            "targetNamespace",
            "version",
            "finalDefault",
            "blockDefault",
            "attributeFormDefault",
            "elementFormDefault",
            "defaultAttributes",
            "xpathDefaultNamespace",
        ],
        "element" => &[
            "id",
            "name",
            "ref",
            "type",
            "minOccurs",
            "maxOccurs",
            "default",
            "fixed",
            "form",
            "nillable",
            "abstract",
            "substitutionGroup",
            "block",
            "final",
            "targetNamespace",
        ],
        "attribute" => &[
            "id",
            "name",
            "ref",
            "type",
            "use",
            "default",
            "fixed",
            "form",
            "targetNamespace",
            "inheritable",
        ],
        "complexType" => &[
            "id",
            "name",
            "abstract",
            "final",
            "block",
            "mixed",
            "defaultAttributesApply",
        ],
        "simpleType" => &["id", "name", "final"],
        "complexContent" => &["id", "mixed"],
        "simpleContent" | "annotation" => &["id"],
        "restriction" | "extension" => &["id", "base"],
        "sequence" | "choice" | "all" => &["id", "minOccurs", "maxOccurs"],
        "group" => &["id", "name", "ref", "minOccurs", "maxOccurs"],
        "attributeGroup" | "key" | "unique" => &["id", "name", "ref"],
        "any" => &[
            "id",
            "namespace",
            "processContents",
            "minOccurs",
            "maxOccurs",
            "notNamespace",
            "notQName",
        ],
        "anyAttribute" => &[
            "id",
            "namespace",
            "processContents",
            "notNamespace",
            "notQName",
        ],
        "enumeration" | "pattern" => &["id", "value"],
        "length" | "minLength" | "maxLength" | "minInclusive" | "maxInclusive" | "minExclusive"
        | "maxExclusive" | "totalDigits" | "fractionDigits" | "whiteSpace" | "explicitTimezone" => {
            &["id", "value", "fixed"]
        }
        "list" => &["id", "itemType"],
        "union" => &["id", "memberTypes"],
        "keyref" => &["id", "name", "refer", "ref"],
        "selector" | "field" => &["id", "xpath", "xpathDefaultNamespace"],
        "notation" => &["id", "name", "public", "system"],
        "include" | "redefine" | "override" => &["id", "schemaLocation"],
        "import" => &["id", "namespace", "schemaLocation"],
        "documentation" | "appinfo" => &["source"],
        "assert" | "assertion" => &["id", "test", "xpathDefaultNamespace"],
        "alternative" => &["id", "test", "type", "xpathDefaultNamespace"],
        "openContent" => &["id", "mode"],
        "defaultOpenContent" => &["id", "mode", "appliesToEmpty"],
        _ => return None,
    })
}

/// Flag no-namespace attributes not in the schema-for-schemas set for the element (XSTS
/// `Attribute_w3c/attH001`). Foreign-namespaced attributes are allowed and handled elsewhere.
pub(super) fn check_allowed_attributes(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    let Some(allowed) = allowed_attributes(local) else {
        return;
    };
    for att in node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
    {
        if att.namespace_uri().is_none()
            && let Some(n) = att.local_name()
            && !allowed.contains(&n)
        {
            ctx.error(format!("xs:{local} has an unknown attribute {n:?}"));
        }
    }
}

/// A complexType's content is well-formed: at most one `simpleContent`/`complexContent` (and if
/// present, it is the sole content); otherwise at most one direct model group and at most one
/// `anyAttribute` (XSD src-ct; XSTS ComplexType_w3c/ctB005-ctB013, ctB037, ctB044, ctB049).
pub(super) fn check_complex_type_content(node: SchemaRef<'_>, ctx: &Ctx) {
    let mut derived_content = 0usize;
    let mut model_groups = 0usize;
    let mut any_attributes = 0usize;
    let mut has_explicit_model = false;
    let mut seen_attribute = false;
    let mut model_after_attribute = false;
    let mut anyattr_before_attribute = false;
    for c in xsd_children(node) {
        match c.local_name() {
            Some("simpleContent" | "complexContent") => derived_content += 1,
            Some("group" | "all" | "sequence" | "choice") => {
                model_groups += 1;
                has_explicit_model = true;
                if seen_attribute {
                    model_after_attribute = true;
                }
            }
            Some("anyAttribute") => {
                any_attributes += 1;
                has_explicit_model = true;
                seen_attribute = true;
            }
            Some("attribute" | "attributeGroup") => {
                has_explicit_model = true;
                seen_attribute = true;
                if any_attributes > 0 {
                    anyattr_before_attribute = true;
                }
            }
            _ => {}
        }
    }
    if derived_content > 1 {
        ctx.error("xs:complexType may have at most one simpleContent/complexContent".to_string());
    }
    if derived_content >= 1 && has_explicit_model {
        ctx.error(
            "xs:complexType with simpleContent/complexContent must have no other content"
                .to_string(),
        );
    }
    if model_groups > 1 {
        ctx.error("xs:complexType may have at most one model group".to_string());
    }
    if any_attributes > 1 {
        ctx.error("xs:complexType may have at most one anyAttribute".to_string());
    }
    // The content model precedes attributes, and anyAttribute follows all attributes (XSD src-ct;
    // XSTS ComplexType_w3c/ctB091).
    if model_after_attribute {
        ctx.error("xs:complexType model group must precede its attributes".to_string());
    }
    if anyattr_before_attribute {
        ctx.error("xs:anyAttribute must follow all attributes".to_string());
    }
}

/// Apply the defining document's `xs:schema/@defaultAttributes` attribute group to a complex type:
/// its attribute uses are added to every complex type in that document, unless the type sets
/// `defaultAttributesApply="false"` (XSD 1.1; XSTS Open/open201, open205, open044).
pub(super) fn apply_default_attributes(
    ct: &mut ComplexType,
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) {
    let doc = node.document();
    if xsd_boolean(attr(node, "defaultAttributesApply").as_deref()) == Some(false) {
        return;
    }
    // A complex type declared inside xs:override belongs to the overridden *target* document, not
    // this one, so this document's default attribute group does not apply to it (XSTS
    // Open/open045.n2). A redefined type (xs:redefine) *does* inherit it (open044).
    if node
        .parent()
        .is_some_and(|p| p.local_name() == Some("override"))
    {
        return;
    }
    let Some(root) = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return;
    };
    let Some(group) = attr(root, "defaultAttributes") else {
        return;
    };
    let key = component_reference_key(ctx, root, &group);
    let name = attribute_group_guard_key(&key);
    if guard.contains(&name) {
        return;
    }
    if let Some((idx, target)) = ctx.attribute_groups.get(&key).copied() {
        guard.push(name);
        collect_attributes(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, target),
            ctx,
            guard,
            &mut ct.attributes,
            &mut ct.attribute_wildcard,
        );
        guard.pop();
    }
}

/// Parse the *base* of a derivation, reusing an already-parsed result for the same defining node.
///
/// A base type is parsed once per derivation that names it, and parsing it re-parses its own base
/// in turn, so caching collapses an `n`-level chain to one parse per type instead of O(n^3), which
/// would otherwise re-run every derivation check once per (level, ancestor) pair.
///
/// Only a parse made with an empty attribute-group `guard` is cached: a non-empty guard can prune a
/// self-referential `xs:attributeGroup` expansion, so the result would depend on the path taken to
/// reach the type rather than on the type alone. Errors a base parse reports are recorded on the
/// first parse only, which deduplicates diagnostics across levels.
pub(super) fn parse_base_complex_type(
    bidx: usize,
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) -> ComplexType {
    if !guard.is_empty() {
        return parse_complex_type(node, ctx, guard);
    }
    if let Some(hit) = ctx.cached_complex_type((bidx, node.handle())) {
        if !ctx.charge_complex_type_copy(&hit) {
            return unresolved_complex_type();
        }
        return (*hit).clone();
    }
    let ct = parse_complex_type(node, ctx, guard);
    if
    // #[gamma::skip(cond.always_false, tag="equivalent", reason="This context has already recorded a compilation resource failure. cache_complex_type also refuses every copy after that failure, and the compiler returns the recorded resource error rather than publishing either this partial type or the inert fallback.")]
    ctx.resource_exhausted() {
        return unresolved_complex_type();
    }
    ctx.cache_complex_type((bidx, node.handle()), &ct);
    ct
}

pub(super) fn parse_complex_type(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) -> ComplexType {
    let Some(_depth) = ctx.enter_type(node) else {
        // Dedicated cycle checks attribute the error to the actual cycle members. This inert
        // complex result must not create spurious simple-content diagnostics while unwinding.
        return unresolved_complex_type();
    };
    let mixed = xsd_bool_true(attr(node, "mixed").as_deref());
    let is_abstract = xsd_bool_true(attr(node, "abstract").as_deref());
    let final_ = parse_derivation_set(attr(node, "final").as_deref());
    let block = effective_block(node);

    if let Some(sc) = xsd_children(node).find(|&c| is_xsd(c, "simpleContent")) {
        let mut ct = parse_simple_content(sc, ctx, guard, mixed, is_abstract, final_);
        ct.block = block;
        ct.assertions.extend(parse_asserts(node, ctx));
        ct.open_content = parse_open_content(node, ctx).or(ct.open_content);
        apply_default_attributes(&mut ct, node, ctx, guard);
        model_storage::complex(&mut ct);
        return ct;
    }
    if let Some(cc) = xsd_children(node).find(|&c| is_xsd(c, "complexContent")) {
        let mut ct = parse_complex_content(cc, ctx, guard, mixed, is_abstract, final_);
        ct.block = block;
        ct.assertions.extend(parse_asserts(node, ctx));
        ct.open_content = parse_open_content(node, ctx).or(ct.open_content);
        apply_default_attributes(&mut ct, node, ctx, guard);
        model_storage::complex(&mut ct);
        return ct;
    }

    let content = parse_content_group(node, ctx, guard);
    check_element_declarations_consistent(&content, ctx);
    let mut attributes = Vec::new();
    let mut attribute_wildcard = None;
    collect_attributes(node, ctx, guard, &mut attributes, &mut attribute_wildcard);
    // XSD 1.0 §3.4.2: `use="prohibited"` combined with a `fixed`/`default` value constraint is a
    // contradiction (a prohibited attribute cannot carry a value). XSD 1.1 makes this a schema
    // error, but XSD 1.0 has no such rule and resolves the contradiction leniently — the value
    // constraint wins, so the attribute is an ordinary (optional) attribute use whose fixed/default
    // value applies. A prohibited attribute *without* a value constraint still prohibits (XSTS
    // Attribute_w3c/attP031 valid in 1.0 vs attF001/attJ002 invalid; prohibited+fixed is a 1.1 error).
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10 {
        for a in &mut attributes {
            if a.fixed.is_some() || a.default.is_some() {
                a.prohibited = false;
            }
        }
    }
    let open_content = open_content_with_default(node, &content, mixed, ctx);
    let mut ct = ComplexType {
        attributes,
        attribute_wildcard,
        content,
        mixed,
        is_abstract,
        derivation: None,
        final_,
        block,
        assertions: parse_asserts(node, ctx),
        open_content,
    };
    apply_default_attributes(&mut ct, node, ctx, guard);
    model_storage::complex(&mut ct);
    ct
}

pub(super) fn parse_content_group(
    parent: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) -> Content {
    let group = xsd_children(parent).find(|&c| {
        is_xsd(c, "sequence") || is_xsd(c, "choice") || is_xsd(c, "all") || is_xsd(c, "group")
    });
    match group {
        None => Content::Empty,
        Some(g) if is_xsd(g, "group") => match parse_group_ref(g, ctx, guard, 0) {
            Some(grp) => Content::Elements(wrap_root_occurs(g, grp)),
            None => Content::Empty,
        },
        Some(g) => Content::Elements(wrap_root_occurs(g, parse_group(g, ctx, guard, 0))),
    }
}

/// Preserve a *root* content-model group's own `minOccurs`/`maxOccurs`. A [`Group`] carries no
/// occurrence bounds (only a [`Particle`] does), so a top-level `<xs:sequence minOccurs="2">` or an
/// optional `<xs:group ref minOccurs="0">` would otherwise lose its bounds. When the bounds are the
/// default `(1, 1)` the group is returned unchanged; otherwise it is wrapped in a synthetic
/// single-particle sequence carrying the bounds.
fn wrap_root_occurs(node: SchemaRef<'_>, inner: Group) -> Group {
    let (min, max) = occurs(node);
    if min == 1 && matches!(max, MaxOccurs::Bounded(1)) {
        return inner;
    }
    Group {
        compositor: Compositor::Sequence,
        particles: vec![Particle {
            term: Term::Group(inner),
            min_occurs: min,
            max_occurs: max,
        }],
    }
}

/// Report the XSD 1.1 error (W3C bug 14559) when a `simpleContent` *restriction* leaves the content
/// type as the ur simple type `xs:anySimpleType`: if the base's simple content is an unrestricted
/// derivation of `xs:anySimpleType` and this restriction adds no narrowing (no inline `simpleType`
/// and no facets), the resulting content type is still `anySimpleType`, which is invalid in 1.1 but
/// was permitted in 1.0 (XSTS `SimpleType_w3c/stZ007`).
fn check_simplecontent_anysimpletype_restriction(
    der: SchemaRef<'_>,
    method: DerivationMethod,
    base: &str,
    ctx: &Ctx,
) {
    if method == DerivationMethod::Restriction
        && ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
        && !simple_content_narrows(der)
        && simple_content_base_is_bare_anysimpletype(ctx, local_ref(base), &mut Vec::new())
    {
        ctx.error(
            "a simpleContent restriction may not leave the content type as xs:anySimpleType \
             (XSD 1.1)"
                .to_string(),
        );
    }
}

/// Whether a `simpleContent` derivation element (`extension`/`restriction`) narrows the value space
/// with an inline `simpleType` child or any facet child. Used to decide whether a simpleContent
/// restriction leaves the content type unchanged (XSD 1.1 stZ007 check).
fn simple_content_narrows(der: SchemaRef<'_>) -> bool {
    xsd_children(der).any(|c| matches!(c.local_name(), Some(l) if l == "simpleType" || is_facet(l)))
}

/// Whether the named complex type's `simpleContent` is an *unrestricted* derivation of the ur simple
/// type `xs:anySimpleType`: every step in the derivation chain is a simpleContent
/// extension/restriction that adds no narrowing, ending at a base of `xs:anySimpleType`.
pub(super) fn simple_content_base_is_bare_anysimpletype(
    ctx: &Ctx,
    base_local: &str,
    seen: &mut Vec<String>,
) -> bool {
    let mut visited: BTreeSet<String> = seen.iter().cloned().collect();
    let mut current = base_local.to_string();
    // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "Every exit from this loop returns from the function; its diverging expression never produces a value for negation")]
    loop {
        if
        // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "Ignoring expansion and visited guards appends cyclic simpleContent bases until OutOfMemory")]
        !ctx.charge_expansions(1) || !visited.insert(current.clone()) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        seen.push(current.clone());
        let Some((idx, node)) = ctx.complex_types.get(current.as_str()).copied() else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let Some(sc) =
            xsd_children(NodeRef::new(ctx.doc(idx), node)).find(|&c| is_xsd(c, "simpleContent"))
        else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        let Some(der) =
            xsd_children(sc).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"))
        else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        };
        if simple_content_narrows(der) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original return value")]
                false;
        }
        let base = attr(der, "base").unwrap_or_default();
        if local_ref(&base) == "anySimpleType" {
            return true;
        }
        current = local_ref(&base).to_string();
    }
}

/// Wrap a simple type as the `simpleContent` of a complex type.
fn simple_content(st: SimpleType) -> Content {
    Content::Simple(SimpleRef::Inline(Rc::new(st)))
}

fn parse_simple_content(
    sc: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    mixed: bool,
    is_abstract: bool,
    final_: DerivationSet,
) -> ComplexType {
    let doc = sc.document();
    let mut attributes = Vec::new();
    let mut attribute_wildcard = None;
    let mut content = simple_content(SimpleType::atomic(BuiltIn::String));
    let mut derivation = None;
    let mut assertions = parse_asserts(sc, ctx);
    let mut open_content = parse_open_content(sc, ctx);
    if let Some(der) =
        xsd_children(sc).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"))
    {
        let method = if is_xsd(der, "extension") {
            DerivationMethod::Extension
        } else {
            DerivationMethod::Restriction
        };
        let base = attr(der, "base").unwrap_or_else(|| CompactString::from("xs:string"));
        derivation = Some(Derivation {
            method,
            base: type_reference_key(ctx, der, &base).into(),
        });
        let base_builtin = base_is_builtin(der, &base);
        content = simple_content_from_base(der, ctx, &base, base_builtin);
        // Collect the derivation's own attributes separately, so a restriction step can be checked
        // against the base's attribute uses before they are merged.
        let mut own_attrs = Vec::new();
        let mut own_wildcard = None;
        collect_attributes(der, ctx, guard, &mut own_attrs, &mut own_wildcard);
        let mut base_wildcard = None;
        let inline_simple_type = (method == DerivationMethod::Restriction)
            .then(|| xsd_children(der).find(|&c| is_xsd(c, "simpleType")))
            .flatten();
        if let Some((bidx, bnode)) = redefine_original_complex_type(ctx, sc, &base)
            .or_else(|| resolve_base_complex_type(ctx, der, &base))
            .filter(|_| !base_builtin)
        {
            let base_ct =
                parse_base_complex_type(bidx, NodeRef::new((ctx).doc(bidx), bnode), ctx, guard);
            base_wildcard.clone_from(&base_ct.attribute_wildcard);
            // Attribute Use restriction: a simpleContent restriction may not relax a required base
            // attribute to optional, drop/change a fixed value, etc. (XSTS
            // Particles_w3c/particlesZ030_d). An unresolvable base is never punished.
            if method == DerivationMethod::Restriction && ctx.ref_is_knowable(der, base.trim()) {
                check_restriction_content_constraints(&base_ct, mixed, &own_attrs, ctx);
            }
            attributes.extend(base_ct.attributes);
            if let Content::Simple(sr) = base_ct.content {
                // A simpleContent *restriction* of a complex base narrows the base's simple content
                // with its own facets (enumeration/pattern/length/…); keep the base's value variety
                // but apply the restriction's facets rather than discarding them (XSTS
                // ibmData/S3_12/s3_12ii03: an enumeration on a simpleContent restriction of a complex
                // base). An extension takes the base's simple content unchanged.
                content = match (method, &sr) {
                    (DerivationMethod::Restriction, SimpleRef::Inline(base_simple))
                        if inline_simple_type.is_none() =>
                    {
                        simple_content(SimpleType {
                            variety: base_simple.variety.clone(),
                            facets: merge_facets(
                                base_simple.facets.clone(),
                                parse_facets(der, ctx),
                            ),
                            id_kind: base_simple.id_kind,
                            base: base_simple.base.clone(),
                        })
                    }
                    _ => Content::Simple(sr),
                };
            }
            assertions.extend(base_ct.assertions);
            if open_content.is_none() {
                open_content = base_ct.open_content;
            }
        }
        // A simpleContent *restriction* may carry an inline `<xs:simpleType>` that *is* the content's
        // value type — used to narrow the simple content (notably when the base is a complex type
        // whose mixed/simple content is restricted to a specific simple type) — plus sibling facet
        // elements restricting that inline simple type (XSD §3.4.2; XSTS CTA/cta0001).
        if let Some(st_node) = inline_simple_type {
            let mut st = parse_simple_type(st_node, ctx);
            st.facets = merge_facets(st.facets, parse_facets(der, ctx));
            content = simple_content(st);
        }
        assertions.extend(parse_asserts(der, ctx));
        open_content = parse_open_content(der, ctx).or(open_content);
        attributes = if method == DerivationMethod::Restriction {
            merge_restriction_attributes(&attributes, &own_attrs)
        } else {
            attributes.extend(own_attrs);
            attributes
        };
        check_simplecontent_anysimpletype_restriction(der, method, &base, ctx);
        // An extension unions the base's attribute wildcard with its own; a restriction keeps its
        // own (narrowed) wildcard (XSD Attribute Wildcard Union; XSTS Wild/wild045, wild046).
        attribute_wildcard = if method == DerivationMethod::Extension {
            union_extension_wildcard(base_wildcard, own_wildcard, ctx)
        } else {
            own_wildcard
        };
    }
    collect_attributes(sc, ctx, guard, &mut attributes, &mut attribute_wildcard);
    ComplexType {
        attributes,
        attribute_wildcard,
        content,
        mixed,
        is_abstract,
        derivation,
        final_,
        block: DerivationSet::default(),
        assertions,
        open_content: open_content.or_else(|| document_default_open_content(doc, ctx)),
    }
}

/// The schema-validity checks for a `complexContent`/`simpleContent` restriction: content
/// subsumption, cardinality, structure, attribute-use constraints, attribute wildcards and `final`.
pub(super) fn check_complex_restriction(
    base: &ComplexType,
    base_name: &str,
    derived_content: &Content,
    mixed: bool,
    attributes: &[AttributeDecl],
    attribute_wildcard: Option<&Wildcard>,
    ctx: &Ctx,
) {
    check_restriction_subsumption(derived_content, &base.content, ctx);
    check_restriction_cardinality(derived_content, &base.content, ctx);
    check_restriction_structure(derived_content, &base.content, ctx);
    // A complexContent restriction requires a base with complex (element/empty) content — a
    // simple-content base cannot be restricted through complexContent (XSTS
    // Particles_w3c/particlesZ039). Only reached with a namespace-correctly resolved base.
    if matches!(base.content, Content::Simple(_)) {
        ctx.error(
            "a complexContent restriction requires a base type with complex content".to_string(),
        );
    }
    check_restriction_content_constraints(base, mixed, attributes, ctx);
    // A restriction may not introduce an attribute wildcard the base lacks, widen the base's
    // wildcard, or add an attribute the base's wildcard does not permit (XSD derivation-ok; XSTS
    // ComplexType_w3c/ctO004, ctO005, ctO007).
    match (attribute_wildcard, &base.attribute_wildcard) {
        (Some(_), None) => ctx.error(
            "a restriction may not add an attribute wildcard absent from the base".to_string(),
        ),
        (Some(dw), Some(bw)) => {
            if !wildcard_ns_subset(&dw.namespace, &bw.namespace, ctx.target_ns.as_deref()) {
                ctx.error(
                    "a restriction's attribute wildcard must be a subset of the base's".to_string(),
                );
            }
            // processContents must be identical or *stronger* (strict > lax > skip); weakening it is
            // invalid (E1-21 errata; XSTS Errata10_w3c/errC009).
            if process_contents_rank(dw.process) < process_contents_rank(bw.process) {
                ctx.error(
                    "a restriction's attribute wildcard may not weaken processContents".to_string(),
                );
            }
            // Wildcard Subset (XSD 1.1 §3.10.6.2): a `##defined`/`##definedSibling` keyword in the
            // base's disallowed names denotes an open-ended excluded set, so the derived wildcard must
            // also carry it — dropping it always widens the wildcard (XSTS Wild/wild057). The QName
            // part of disallowed-names subset is left lenient (namespace-dependent, higher FN risk).
            let has_defined = |ws: &[NotQName]| ws.iter().any(|n| matches!(n, NotQName::Defined));
            let has_sibling =
                |ws: &[NotQName]| ws.iter().any(|n| matches!(n, NotQName::DefinedSibling));
            if (has_defined(&bw.not_qnames) && !has_defined(&dw.not_qnames))
                || (has_sibling(&bw.not_qnames) && !has_sibling(&dw.not_qnames))
            {
                ctx.error(
                    "a restriction's attribute wildcard must preserve the base's \
                     notQName ##defined/##definedSibling exclusion"
                        .to_string(),
                );
            }
        }
        _ => {}
    }
    if let Some(bw) = &base.attribute_wildcard {
        for da in attributes {
            let in_base = base
                .attributes
                .iter()
                .any(|ba| ba.name == da.name && ba.namespace == da.namespace);
            if !in_base && !wildcard_permits(bw, da.namespace.as_deref(), ctx.target_ns.as_deref())
            {
                ctx.error(format!(
                    "restriction adds attribute {:?} not permitted by the base's wildcard",
                    da.name
                ));
            }
        }
    }
    if complex_type_final_blocks(ctx, base_name, "restriction") {
        ctx.error("the base complex type is 'final' for restriction".to_string());
    }
    // A restricted attribute's type must be a valid restriction of the base attribute's type
    // (XSD derivation-ok / AttributeUse restriction; XSTS Particles_w3c/particlesZ013 changes an
    // integer attribute to a union). `SimpleRef::Named` is a bare QName and the derivation walk is
    // local-name keyed, so this needs the type tables to be free of local-name collisions.
    if !ctx.type_locals_unambiguous() {
        return;
    }
    for da in attributes {
        let SimpleRef::Named(dt) = &da.simple else {
            continue;
        };
        if let Some(ba) = base
            .attributes
            .iter()
            .find(|ba| ba.name == da.name && ba.namespace == da.namespace)
            && let SimpleRef::Named(bt) = &ba.simple
            && type_provably_not_derived(dt, bt, ctx)
        {
            ctx.error(format!(
                "restriction changes attribute {:?} to a type not derived from the base's",
                da.name
            ));
        }
    }
}

/// XSD 1.1 openContent extension rule (cos-ct-extends 1.4.3.2.2): when both the base and the
/// extension have open content, the extension may not change an `interleave` base to `suffix` (the
/// base and extension wildcards otherwise combine by union, so no subset relation is required)
/// (XSTS `openContent/s3_4_1si05`, `s3_4_1si06`).
pub(super) fn check_extension_open_content(
    base: Option<&OpenContent>,
    derived: Option<&OpenContent>,
    ctx: &Ctx,
) {
    let (Some(base), Some(derived)) = (base, derived) else {
        return;
    };
    if base.mode == OpenContentMode::Interleave && derived.mode == OpenContentMode::Suffix {
        ctx.error("an extension may not change an interleave open content to suffix".to_string());
    }
}

/// The effective open content of a complexContent *extension* (XSD 1.1 cos-ct-extends 1.4.3.2.2.3):
/// if only one of the base/extension has open content, it is used as-is; if both do, the result
/// keeps the extension's mode and the *union* of the two wildcards, so an element admitted by either
/// the base's or the extension's wildcard is allowed (XSTS Open/open047).
pub(super) fn combine_extension_open_content(
    base: Option<OpenContent>,
    derived: Option<OpenContent>,
    target_ns: Option<&str>,
) -> Option<OpenContent> {
    match (base, derived) {
        (b, None) => b,
        (None, d) => d,
        (Some(base), Some(derived)) => {
            let wildcard = union_wildcards(
                Some(base.wildcard),
                Some(derived.wildcard.clone()),
                target_ns,
            )
            .unwrap_or(derived.wildcard);
            Some(OpenContent {
                mode: derived.mode,
                wildcard,
            })
        }
    }
}

fn check_extension_content(
    ctx: &Ctx,
    base_name: &str,
    base: &ComplexType,
    derived_content: &Content,
    derived_mixed: bool,
) {
    if complex_type_final_blocks(ctx, base_name, "extension") {
        ctx.error("the base complex type is 'final' for extension".to_string());
    }
    // A complexContent extension may not add element content to a base with simple content
    // (XSD cos-ct-extends; XSTS Additional_w3c/addB033).
    if matches!(base.content, Content::Simple(_)) && !content_effectively_empty(derived_content) {
        ctx.error("cannot extend a simple-content type with element content".to_string());
    }
    // When the base already has element content, an extension may not turn a non-mixed base into a
    // mixed type (XSD cos-ct-extends 1.4.3.2.2.1; XSTS ComplexType_w3c/ctF008, ctZ010a). A base with
    // empty content is exempt (1.4.3.2.1); a mixed base extended without re-declaring `mixed`
    // inherits mixedness, so only the add-mixed direction is flagged.
    if derived_mixed
        && !base.mixed
        && !content_effectively_empty(&base.content)
        && !matches!(base.content, Content::Simple(_))
    {
        ctx.error("an extension may not turn a non-mixed base into a mixed type".to_string());
    }
    // An `xs:all` group must be the entire content model, so mixing an all with non-all content
    // across an extension is illegal — but extending an all-base with another all is allowed
    // (XSD 1.1 merges them) (XSD cos-all-limited; XSTS Particles_w3c/particlesFb002,
    // ModelGroups_w3c/mgZ003).
    let d_all = content_is_all(derived_content);
    let b_all = content_is_all(&base.content);
    let d_empty = content_effectively_empty(derived_content);
    let b_empty = content_effectively_empty(&base.content);
    if (d_all && !b_empty && !b_all) || (b_all && !d_empty && !d_all) {
        ctx.error("xs:all must be the entire content model of a type".to_string());
    }
}

/// The namespace URI a `QName` `ref`/`base` value resolves to in the scope of node `at`, or `None`
/// for the absent namespace. Used to disambiguate same-local-name components across imported
/// namespaces (the flat component tables are keyed by local name only).
pub(super) fn resolve_ref_namespace(at: SchemaRef<'_>, qname: &str) -> Option<CompactString> {
    reference_namespace(at, qname).map(CompactString::from)
}

pub(super) fn reference_namespace<'a>(at: SchemaRef<'a>, qname: &str) -> Option<&'a str> {
    #[cfg(test)]
    REFERENCE_NAMESPACE_BYTES.with(|count| count.set(count.get() + qname.len()));
    let prefix = qname.trim().split_once(':').map(|(p, _)| p);
    at.namespace_for_prefix(prefix)
}

pub(super) fn shared_type_namespace(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> Option<Rc<str>> {
    if let Some(namespace) = reference_namespace(at, qname) {
        return (!namespace.is_empty()).then(|| ctx.model_pool.string(namespace));
    }
    let key = type_reference_key(ctx, at, qname);
    ctx.model_pool.namespace(key_ns(&key))
}

pub(super) fn simple_type_reference(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> SimpleRef {
    let key = if let Some(namespace) = reference_namespace(at, qname) {
        ExpandedKey::new(Some(namespace), local_ref(qname))
    } else {
        ExpandedKey::Spilled(type_reference_key(ctx, at, qname))
    };
    SimpleRef::Named(ctx.model_pool.string(key.as_str()).into())
}

pub(super) fn type_reference_key(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> String {
    let local = local_ref(qname);
    if let Some(namespace) = reference_namespace(at, qname) {
        return expanded_key(Some(namespace), local);
    }
    let ns = resolve_ref_namespace(at, qname).or_else(|| {
        if qname.contains(':') {
            return None;
        }
        let absent_key = expanded_key(None, local);
        if ctx.simple_types_ns.contains_key(&absent_key)
            || ctx.complex_types_ns.contains_key(&absent_key)
        {
            return None;
        }
        if let Some(root) = at.document().root().child_elements().next()
            && attr(root.as_node(), "targetNamespace").is_none()
        {
            let effective = ctx.effective_ns_of_doc(at.document());
            let key = expanded_key(effective.as_deref(), local);
            if ctx.simple_types_ns.contains_key(&key) || ctx.complex_types_ns.contains_key(&key) {
                return effective;
            }
        }
        (!matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
            || matches!(local, "anyType" | "anyAtomicType"))
        .then(|| XSD_NS.into())
    });
    expanded_key(ns.as_deref(), local)
}

/// The expanded-name key a `group`/`attributeGroup` reference `qname` written at `at` resolves to:
/// the namespace its prefix (or the default namespace) binds, or, for an unprefixed reference in a
/// document with no `targetNamespace`, the namespace that document was absorbed into (chameleon
/// include, XSD §4.2.3).
pub(super) fn component_reference_key(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> String {
    #[cfg(test)]
    COMPONENT_REFERENCE_KEY_BYTES.with(|count| count.set(count.get() + qname.len()));
    let qname = qname.trim();
    let ns = resolve_ref_namespace(at, qname).or_else(|| {
        let root =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The parsed component belongs to a registered schema document that necessarily has a document element.")]
        at.document().root().child_elements().next()?;
        (attr(root.as_node(), "targetNamespace").is_none() && !qname.contains(':'))
            .then(|| ctx.effective_ns_of_doc(at.document()))
            .flatten()
    });
    expanded_key(ns.as_deref(), local_ref(qname))
}

#[cfg(test)]
std::thread_local! {
    pub(super) static REFERENCE_NAMESPACE_BYTES: Cell<usize> = const { Cell::new(0) };
    pub(super) static COMPONENT_REFERENCE_KEY_BYTES: Cell<usize> = const { Cell::new(0) };
}

/// The model group definition a `group` reference written at `at` resolves to.
pub(super) fn group_loc(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> Option<Loc> {
    ctx.groups
        .get(&component_reference_key(ctx, at, qname))
        .copied()
}

/// The recursion-guard entry for an attribute group, distinct from a same-named model group's.
pub(super) fn attribute_group_guard_key(key: &str) -> String {
    format!("\u{0}a\u{0}{key}")
}

pub(super) fn simple_type_loc(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> Option<Loc> {
    ctx.simple_types_ns
        .get(&type_reference_key(ctx, at, qname))
        .copied()
        .or_else(|| {
            (ctx.simple_types_ns.is_empty()
                && ctx.complex_types_ns.is_empty()
                && resolve_ref_namespace(at, qname).is_none())
            .then(|| ctx.simple_types.get(local_ref(qname)).copied())
            .flatten()
        })
}

/// The simple content a `simpleContent` derivation takes from `base`, with the derivation's own
/// facets merged onto the base's. A built-in base never resolves through the local-name-keyed
/// `simple_types` table; see [`base_is_builtin`].
fn simple_content_from_base(
    der: SchemaRef<'_>,
    ctx: &Ctx,
    base: &str,
    base_builtin: bool,
) -> Content {
    if let Some((sidx, snode)) = simple_type_loc(ctx, der, base).filter(|_| !base_builtin) {
        let base_st = parse_simple_type(NodeRef::new(ctx.doc(sidx) as &dyn Navigator, snode), ctx);
        simple_content(SimpleType {
            variety: base_st.variety,
            facets: merge_facets(base_st.facets, parse_facets(der, ctx)),
            id_kind: base_st.id_kind,
            base: Some(type_reference_key(ctx, der, base).into()),
        })
    } else {
        let key = type_reference_key(ctx, der, base);
        let builtin = key_ns(&key) == Some(XSD_NS);
        simple_content(SimpleType {
            variety: SimpleVariety::Atomic(if builtin {
                BuiltIn::resolve(key_local(&key))
            } else {
                BuiltIn::Unsupported
            }),
            facets: parse_facets(der, ctx),
            id_kind: if builtin {
                builtin_id_kind(key_local(&key))
            } else {
                IdKind::None
            },
            base: Some(key.into()),
        })
    }
}

/// Whether the `QName` `base`, resolved against the in-scope namespaces at `at`, names a built-in XSD
/// type. The `complex_types`/`simple_types` tables are keyed by local name only, so without this a
/// user type shadowing a built-in name (a `complexType` called `anySimpleType`, say) would capture a
/// reference to the built-in and appear to derive from itself — an unbounded compile recursion that
/// only the depth cap stopped (XSTS ibmData `typeAlternatives/s3_12v04`).
pub(super) fn base_is_builtin(at: SchemaRef<'_>, base: &str) -> bool {
    resolve_ref_namespace(at, base).as_deref() == Some(XSD_NS)
}

/// The built-in type named by the expanded `key`, or [`BuiltIn::Unsupported`] when `key` is outside
/// the XSD namespace (a user type may reuse a built-in local name).
pub(super) fn builtin_of_key(key: &str) -> BuiltIn {
    if key_ns(key) == Some(XSD_NS) {
        BuiltIn::resolve(key_local(key))
    } else {
        BuiltIn::Unsupported
    }
}

/// The built-in type that the type reference `qname` written at `at` names, by expanded name.
pub(super) fn referenced_builtin(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> BuiltIn {
    builtin_of_key(&type_reference_key(ctx, at, qname.trim()))
}

/// Find a top-level `complexType` named `local` whose defining document targets namespace `want_ns`,
/// disambiguating same-local-name types imported from different namespaces. A document without a
/// `targetNamespace` (chameleon include) contributes to `want_ns == None`.
pub(super) fn find_complex_type_in_ns(
    ctx: &Ctx,
    want_ns: Option<&str>,
    local: &str,
) -> Option<(usize, NodeHandle)> {
    find_global_in_ns(ctx, "complexType", want_ns, local)
}

/// Locate a top-level schema component of kind `kind` by its *expanded* name.
///
/// The flat `complex_types`/`elements`/… tables are keyed by local name only, so two components
/// with the same local name in different namespaces alias each other. Any check that could report an
/// error from such a collision must resolve through this instead.
pub(super) fn find_global_in_ns(
    ctx: &Ctx,
    kind: &str,
    want_ns: Option<&str>,
    local: &str,
) -> Option<(usize, NodeHandle)> {
    for (idx, d) in ctx.docs.iter().map(Box::as_ref).enumerate() {
        let Some(root) = d
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            // #[gamma::skip(loop.continue_to_break, tag="equivalent", reason="Production Ctx documents have passed schema-root validation before registration. A registered schema document cannot lack its document element, so this missing-root arm is unreachable.")]
            continue;
        };
        if ctx.effective_ns(idx).as_deref() != want_ns {
            continue;
        }
        for c in xsd_children(root) {
            if is_xsd(c, kind) && attr(c, "name").as_deref() == Some(local) {
                return Some((idx, c.handle()));
            }
        }
    }
    None
}

/// Resolve a complexContent restriction's base type in the import-free case, namespace-correctly.
/// The flat `complex_types` table is keyed by local name only, so when several schema documents are
/// loaded together via `xsi:schemaLocation` (no `xs:import`, hence `imports_present` is false) a
/// same-local-name type from another namespace could shadow the intended base. Resolve the base's
/// namespace from the reference and prefer the type in that namespace, falling back to the local
/// table (single-doc / chameleon) (XSTS `Particles_w3c/particlesOb042,particlesOb057`).
pub(super) fn resolve_base_complex_type(
    ctx: &Ctx,
    der: SchemaRef<'_>,
    base_name: &str,
) -> Option<(usize, NodeHandle)> {
    if let Some(cc) = der.parent()
        && let Some(original) = redefine_original_complex_type(ctx, cc, base_name)
    {
        return Some(original);
    }
    let base_ns = resolve_ref_namespace(der, base_name);
    if base_ns.as_deref() == Some(XSD_NS) {
        return None;
    }
    ctx.complex_types_ns
        .get(&type_reference_key(ctx, der, base_name))
        .copied()
        .or_else(|| {
            (ctx.simple_types_ns.is_empty() && ctx.complex_types_ns.is_empty() && base_ns.is_none())
                .then(|| ctx.complex_types.get(local_ref(base_name)).copied())
                .flatten()
        })
}

/// Whether a content model contains a wildcard (`xs:any`) particle anywhere in its group tree.
/// Used to restrict the import-present structure check to the FN-safe wildcard-restriction cases:
/// the general `group_group_invalid` heuristic over-rejects complex element-only restrictions whose
/// imported components cannot be fully resolved (e.g. the XSD schema-for-schemas — XSTS
/// `Additional_w3c/addB064`, `addD003`), but the wildcard-namespace (`NSCompat`/`NSSubset`) checks are sound.
pub(super) fn content_has_wildcard(content: &Content) -> bool {
    fn group_has_wildcard(g: &Group) -> bool {
        g.particles.iter().any(|p| match &p.term {
            Term::Any(_) => true,
            Term::Group(inner) => group_has_wildcard(inner),
            Term::Element(_) => false,
        })
    }
    matches!(content, Content::Elements(g) if group_has_wildcard(g))
}

/// XSD 1.1 forbids deriving complex content from a simple-content base through `complexContent`
/// (it is valid in XSD 1.0) (XSTS `Particles_w3c/particlesZ031`).
fn check_complex_extension_base_kind(base: &ComplexType, ctx: &Ctx) {
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
        && matches!(base.content, Content::Simple(_))
    {
        ctx.error(
            "a complexContent extension may not derive from a simple-content base in XSD 1.1"
                .to_string(),
        );
    }
}

/// complexType/@mixed and complexContent/@mixed, when both explicitly present, must agree (XSD
/// ct-props-correct / src-ct; XSTS Complex/complex001). `cc` is the `complexContent` node.
fn check_mixed_attr_consistency(cc: SchemaRef<'_>, ctx: &Ctx) {
    if let Some(ct_node) = cc.parent()
        && let Some(ct_mixed) = attr(ct_node, "mixed")
        && let Some(cc_mixed) = attr(cc, "mixed")
    {
        let as_bool = |v: &str| matches!(v.trim(), "true" | "1");
        if as_bool(&ct_mixed) != as_bool(&cc_mixed) {
            ctx.error("complexType 'mixed' conflicts with complexContent 'mixed'".to_string());
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "linear complexContent extension/restriction parse; splitting would obscure the flow"
)]
pub(super) fn parse_complex_content(
    cc: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    mixed_attr: bool,
    is_abstract: bool,
    final_: DerivationSet,
) -> ComplexType {
    let doc = cc.document();
    let mixed = mixed_attr || xsd_bool_true(attr(cc, "mixed").as_deref());
    check_mixed_attr_consistency(cc, ctx);
    let Some(der) = xsd_children(cc).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"))
    else {
        return ComplexType {
            attributes: Vec::new(),
            attribute_wildcard: None,
            content: Content::Empty,
            mixed,
            is_abstract,
            derivation: None,
            final_,
            block: DerivationSet::default(),
            assertions: parse_asserts(cc, ctx),
            open_content: parse_open_content(cc, ctx)
                .or_else(|| document_default_open_content(doc, ctx)),
        };
    };
    let method = if is_xsd(der, "extension") {
        DerivationMethod::Extension
    } else {
        DerivationMethod::Restriction
    };
    let base_name = attr(der, "base");
    // A complexContent derivation's base must be a complex type (`xs:anyType` or a user complex
    // type), never a simple type or a built-in datatype (XSD src-ct.1; XSTS ComplexType_w3c/ctJ002).
    if let Some(bn) = &base_name
        && ctx.ref_is_knowable(der, bn.trim())
        && (simple_type_loc(ctx, der, bn).is_some()
            || (base_is_builtin(der, bn) && !matches!(BuiltIn::resolve(bn), BuiltIn::Unsupported)))
    {
        ctx.error("a complexContent base must be a complex type".to_string());
    }
    let derivation = base_name.as_ref().map(|base| Derivation {
        method,
        base: type_reference_key(ctx, der, base).into(),
    });
    let derived_content = parse_content_group(der, ctx, guard);
    let mut attributes = Vec::new();
    let mut attribute_wildcard = None;
    collect_attributes(der, ctx, guard, &mut attributes, &mut attribute_wildcard);
    if method == DerivationMethod::Restriction
        && let Some(base_name) = &base_name
        && let Some((idx, node)) = redefine_original_complex_type(ctx, cc, base_name)
            .or_else(|| resolve_base_complex_type(ctx, der, base_name))
    {
        let original = parse_base_complex_type(idx, NodeRef::new(ctx.doc(idx), node), ctx, guard);
        if ctx.charge_expansions(original.attributes.len())
            && ctx.charge_expansions(attributes.len())
        {
            attributes = merge_restriction_attributes(&original.attributes, &attributes);
        }
    }

    if method == DerivationMethod::Extension
        && let Some(base_name) = &base_name
        && !base_is_builtin(der, base_name)
        && let Some((bidx, bnode)) = redefine_original_complex_type(ctx, cc, base_name)
            .or_else(|| resolve_base_complex_type(ctx, der, base_name))
    {
        let base = parse_base_complex_type(bidx, NodeRef::new((ctx).doc(bidx), bnode), ctx, guard);
        check_extension_content(ctx, base_name, &base, &derived_content, mixed);
        check_complex_extension_base_kind(&base, ctx);
        // An extension with no `xs:openContent` child inherits the schema's default open content
        // (which then combines with / must validly extend the base's); an *explicit* child — even
        // `mode="none"` — suppresses the default (XSTS Open/open030 vs open031).
        let derived_oc = if xsd_children(der).any(|c| is_xsd(c, "openContent")) {
            parse_open_content(der, ctx)
        } else {
            document_default_open_content(doc, ctx)
        };
        check_extension_open_content(base.open_content.as_ref(), derived_oc.as_ref(), ctx);
        let mut merged_attrs = base.attributes;
        merged_attrs.extend(attributes);
        let content = combine_content(base.content, derived_content);
        // Element Declarations Consistent applies to the effective (base ++ extension) content
        // model (XSTS Complex/complex017).
        check_element_declarations_consistent(&content, ctx);
        let attribute_wildcard =
            union_extension_wildcard(base.attribute_wildcard, attribute_wildcard, ctx);
        return ComplexType {
            attributes: merged_attrs,
            attribute_wildcard,
            content,
            mixed: mixed || base.mixed,
            is_abstract,
            derivation,
            final_,
            block: DerivationSet::default(),
            assertions: {
                let mut a = base.assertions;
                a.extend(parse_asserts(der, ctx));
                a
            },
            open_content: combine_extension_open_content(
                base.open_content,
                derived_oc,
                ctx.target_ns.as_deref(),
            )
            .or_else(|| document_default_open_content(doc, ctx)),
        };
    }
    if method == DerivationMethod::Restriction
        && let Some(base_name) = &base_name
    {
        check_restriction_derivation(
            der,
            ctx,
            guard,
            base_name,
            &derived_content,
            mixed,
            &attributes,
            attribute_wildcard.as_ref(),
        );
    }
    // XSD 1.1 {assertions}: a complex type's assertions are the base type's assertions followed by
    // the <assert> children of this derivation step — for *restriction* as well as extension (XSD
    // §3.4.2.2; XSTS Assert/assert007,008 where the base t1 assert must still fire on a restricted
    // t2). The extension branch above already prepends them; do the same for restriction, walking
    // the derivation chain cheaply (collecting <assert> nodes) rather than re-parsing base types.
    let mut assertions = base_name
        .as_ref()
        .and_then(|base_name| {
            redefine_original_complex_type(ctx, cc, base_name)
                .or_else(|| resolve_base_complex_type(ctx, der, base_name))
        })
        .map(|(bidx, bnode)| {
            collect_ct_assertions(ctx, NodeRef::new(ctx.doc(bidx), bnode), &Vec::new())
        })
        .unwrap_or_default();
    assertions.extend(parse_asserts(der, ctx));
    ComplexType {
        attributes,
        attribute_wildcard,
        content: derived_content,
        mixed,
        is_abstract,
        derivation,
        final_,
        block: DerivationSet::default(),
        assertions,
        open_content: parse_open_content(der, ctx)
            .or_else(|| document_default_open_content(doc, ctx)),
    }
}

/// Whether a content model's root group is an `xs:all` compositor.
fn content_is_all(content: &Content) -> bool {
    matches!(content, Content::Elements(g) if g.compositor == Compositor::All)
}

/// Whether a content model carries no actual element/wildcard particle (`Content::Empty` or a
/// model group that expands to nothing) — so it contributes nothing to a combined content model.
pub(super) fn content_effectively_empty(content: &Content) -> bool {
    match content {
        Content::Empty => true,
        Content::Simple(_) => false,
        Content::Elements(g) => {
            let mut elements = Vec::new();
            let mut wildcards = Vec::new();
            collect_terms(g, &mut elements, &mut wildcards);
            elements.is_empty() && wildcards.is_empty()
        }
    }
}

pub(super) fn combine_content(base: Content, derived: Content) -> Content {
    let base_group = match base {
        Content::Elements(g) => Some(g),
        _ => None,
    };
    let derived_group = match derived {
        Content::Elements(g) => Some(g),
        _ => None,
    };
    match (base_group, derived_group) {
        (None, None) => Content::Empty,
        (Some(g), None) | (None, Some(g)) => Content::Elements(g),
        (Some(b), Some(d)) => {
            // An XSD 1.1 extension of an `all` base by an `all` merges into a single (unordered) all
            // group, not a sequence of two — otherwise the base and extension members would be forced
            // into two ordered blocks (XSTS All/all301,all304,all306,all314). The all-groups may be
            // wrapped in a synthetic occurrence sequence (`minOccurs="0"`), so unwrap first and
            // re-apply the base group's occurrence to the merged group.
            if let (Some((ba, bmin, bmax)), Some((da, _, _))) =
                (unwrap_all_group(&b), unwrap_all_group(&d))
            {
                let mut particles = ba.particles.clone();
                particles.extend(da.particles.iter().cloned());
                let merged = Group {
                    compositor: Compositor::All,
                    particles,
                };
                wrap_group_occurrence(merged, bmin, bmax)
            } else {
                Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![group_particle(b), group_particle(d)],
                })
            }
        }
    }
}

/// Unwrap a group that is (or is a synthetic single-particle occurrence sequence wrapping) an
/// `xs:all` group, returning the inner all-group and its effective `(minOccurs, maxOccurs)`.
fn unwrap_all_group(g: &Group) -> Option<(&Group, u32, MaxOccurs)> {
    if g.compositor == Compositor::All {
        return Some((g, 1, MaxOccurs::Bounded(1)));
    }
    if g.particles.len() == 1
        && let Term::Group(inner) = &g.particles[0].term
        && inner.compositor == Compositor::All
    {
        return Some((inner, g.particles[0].min_occurs, g.particles[0].max_occurs));
    }
    None
}

/// Wrap a group in a synthetic single-particle occurrence sequence unless the occurrence is the
/// default `(1, 1)` (in which case the group stands alone).
fn wrap_group_occurrence(g: Group, min: u32, max: MaxOccurs) -> Content {
    if min == 1 && matches!(max, MaxOccurs::Bounded(1)) {
        Content::Elements(g)
    } else {
        Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Group(g),
                min_occurs: min,
                max_occurs: max,
            }],
        })
    }
}

fn group_particle(group: Group) -> Particle {
    Particle {
        term: Term::Group(group),
        min_occurs: 1,
        max_occurs: MaxOccurs::Bounded(1),
    }
}

/// Maximum compositor depth, counting the root as zero.
/// Exceeding this bound rejects compilation rather than publishing a truncated model.
pub(super) const MAX_GROUP_DEPTH: usize = 100;

pub(super) fn parse_group(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    depth: usize,
) -> Group {
    let compositor = match node.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The original sequence fallback and both replacement strings all select the same wildcard match arm, Compositor::Sequence.")]
        "sequence",
    ) {
        "choice" => Compositor::Choice,
        "all" => Compositor::All,
        _ => Compositor::Sequence,
    };
    let mut particles = Vec::new();
    if depth > MAX_GROUP_DEPTH {
        ctx.group_depth_exhausted.set(true);
    } else if ctx.charge_expansions(1) {
        for child in xsd_children(node) {
            if ctx.resource_exhausted() {
                // #[gamma::skip(loop.break_to_continue, tag="equivalent", reason="Once the resource flag is set, every remaining immutable child iteration takes this same branch without parsing, charging, or changing the group. Continuing only drains the finite child iterator.")]
                break;
            }
            if let Some(p) = parse_particle(child, ctx, guard, depth) {
                particles.push(p);
            }
        }
    }
    Group {
        compositor,
        particles,
    }
}

fn parse_particle(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    depth: usize,
) -> Option<Particle> {
    #[cfg(test)]
    tests::PARTICLE_VISITS.with(|count| count.set(count.get() + 1));
    let doc = node.document();
    let (min, max) = occurs(node);
    let local =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The sole production caller iterates xsd_children, which supplies element nodes with a present local name")]
        node.local_name()?;
    if !matches!(
        local,
        "element" | "sequence" | "choice" | "all" | "group" | "any"
    ) || !ctx.charge_expansions(1)
    {
        return None;
    }
    let term = match local {
        "element" => {
            if let Some(r) = attr(node, "ref") {
                let name = local_ref(&r);
                let Some((idx, target)) = resolve_element_loc(ctx, node, &r) else {
                    ctx.error_at(
                        node,
                        format!("element reference {r:?} could not be resolved"),
                    );
                    return None;
                };
                // The referenced element's namespace is the namespace the `ref` QName resolves to
                // (the defining document's target namespace), NOT the referencing document's target
                // namespace. `parse_element` derives it from `ctx.target_ns` (the main document), so
                // for an imported element (`imp:foo`) we must override it with the ref's resolved
                // namespace — otherwise wildcard-namespace restriction checks misclassify it
                // (XSTS Particles_w3c/particlesJj001, Jk*, Q*, R*).
                let ref_ns = resolve_ref_namespace(node, &r).or_else(|| {
                    // A chameleon-included document (no `targetNamespace` of its own) absorbs its
                    // no-namespace components — and an *unprefixed* reference to one — into the
                    // including namespace, so `ref="temp"` there resolves to the absorbed namespace,
                    // not no-namespace (XSD §4.2.1; XSTS saxonData/Assert/assert020, assert021).
                    let is_chameleon = doc
                        .root()
                        .child_elements()
                        .next()
                        .map(crate::dom::ElementRef::as_node)
                        .is_none_or(|r| attr(r, "targetNamespace").is_none());
                    is_chameleon.then(|| ctx.effective_ns_of_doc(doc)).flatten()
                });
                let key = format!("\u{0}e\u{0}{}", expanded_key(ref_ns.as_deref(), name));
                if guard.contains(&key) {
                    let mut el = recursive_element_placeholder(
                        NodeRef::new(ctx.doc(idx) as &dyn Navigator, target),
                        ctx,
                    );
                    // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="resolve_element_loc selects the canonical element with the reference's expanded namespace; recursive_element_placeholder already takes that selected document's effective namespace. This assignment repeats the same namespace.")]
                    el.namespace = ctx.model_pool.namespace(ref_ns.as_deref());
                    Term::Element(el)
                } else {
                    let outer = mem::take(guard);
                    guard.extend(
                        outer
                            .iter()
                            .filter(|name| name.starts_with("\u{0}e\u{0}"))
                            .cloned(),
                    );
                    guard.push(key);
                    let mut el = parse_element(
                        NodeRef::new(ctx.doc(idx) as &dyn Navigator, target),
                        ctx,
                        guard,
                        // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="parse_element's global argument only chooses declaration.namespace. This reference arm unconditionally replaces that field with ref_ns immediately afterward; all other declaration fields are independent of global.")]
                        false,
                    );
                    *guard = outer;
                    el.namespace = ctx.model_pool.namespace(ref_ns.as_deref());
                    el.reference = true;
                    Term::Element(el)
                }
            } else {
                Term::Element(parse_element(node, ctx, guard, false))
            }
        }
        "sequence" | "choice" | "all" => Term::Group(parse_group(node, ctx, guard, depth + 1)),
        "group" => Term::Group(parse_group_ref(node, ctx, guard, depth + 1)?),
        // The guard above admits only particle names, so this is `any`.
        _ => Term::Any(parse_wildcard(node, ctx)),
    };
    Some(Particle {
        term,
        min_occurs: min,
        max_occurs: max,
    })
}

/// Breaks a compilation cycle while retaining the referenced element's identity.
/// Validation resolves this placeholder to its global declaration and checks nested content.
pub(super) fn recursive_element_placeholder(node: SchemaRef<'_>, ctx: &Ctx) -> ElementDecl {
    ElementDecl {
        name: attr(node, "name").unwrap_or_default(),
        namespace: ctx
            .model_pool
            .namespace(ctx.effective_ns_of_doc(node.document()).as_deref()),
        type_ref: TypeRef::Inline(Box::new(TypeDef::Simple(Rc::new(SimpleType::atomic(
            BuiltIn::Error,
        ))))),
        implicit_any_type: false,
        nillable: xsd_bool_true(attr(node, "nillable").as_deref()),
        is_abstract: false,
        fixed: None,
        default: None,
        substitution_group: Vec::new(),
        block: DerivationSet::default(),
        constraints: Vec::new(),
        alternatives: Vec::new(),
        reference: true,
        recursive: true,
    }
}

/// An inert result for a failed compilation descent, never an accept-anything recovery.
fn unresolved_complex_type() -> ComplexType {
    ComplexType {
        attributes: Vec::new(),
        attribute_wildcard: None,
        content: Content::Empty,
        mixed: false,
        is_abstract: true,
        derivation: None,
        final_: DerivationSet::default(),
        block: DerivationSet::default(),
        assertions: Vec::new(),
        open_content: None,
    }
}

pub(super) fn parse_group_ref(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    depth: usize,
) -> Option<Group> {
    let r = attr(node, "ref")?;
    let name = local_ref(&r);
    let key = component_reference_key(ctx, node, &r);
    // A group reference *inside the redefinition of a group of the same name* denotes the ·original·
    // group in the redefined document, not the (self-referential) redefinition. Resolving it via the
    // `groups` table would find the redefinition and hit the recursion guard, collapsing it to a
    // lenient accept-any group (a repeatable wildcard) that then spuriously competes with a following
    // element for Unique Particle Attribution (XSTS sunData/combined/xsd003b).
    if let Some((oidx, onode)) = redefine_original_group(ctx, node, name)
        && key == expanded_key(ctx.effective_ns_of_doc(node.document()).as_deref(), name)
    {
        let gdoc = ctx.doc(oidx);
        if let Some(inner) = group_compositor_child(NodeRef::new(gdoc as &dyn Navigator, onode)) {
            guard.push(key);
            let group = parse_group_ref_descent(inner, ctx, guard, depth, "redefine-original");
            guard.pop();
            return Some(group);
        }
    }
    if guard.contains(&key) {
        ctx.error_at(node, format!("cyclic group reference {r:?}"));
        return None;
    }
    // A reference that resolves to nothing (for example into an imported namespace whose document
    // was never loaded) must fail compilation rather than silently drop the particle (XSD §5.3).
    let Some((idx, target)) = ctx.groups.get(&key).copied() else {
        ctx.error_at(node, format!("group reference {r:?} could not be resolved"));
        return None;
    };
    let gdoc = ctx.doc(idx);
    let target = NodeRef::new(gdoc, target);
    let inner = group_compositor_child(target)?;
    guard.push(key);
    let group = parse_group_ref_descent(inner, ctx, guard, depth, "normal");
    guard.pop();
    Some(group)
}

/// Parse a referenced group's compositor after its recursion guard has been entered.
///
/// Keeping this transition separate lets tests observe the exact guarded recursive state without
/// changing the production parser's behavior.
fn parse_group_ref_descent(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    depth: usize,
    branch: &'static str,
) -> Group {
    #[cfg(test)]
    record_group_ref_descent(branch, guard, depth);
    #[cfg(not(test))]
    let _ = branch;
    parse_group(node, ctx, guard, depth)
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
struct GroupRefDescent {
    branch: &'static str,
    guard: Vec<String>,
    depth: usize,
}

#[cfg(test)]
std::thread_local! {
    static GROUP_REF_DESCENTS: RefCell<Option<Vec<GroupRefDescent>>> =
        const { RefCell::new(None) };
}

#[cfg(test)]
struct GroupRefRecording;

#[cfg(test)]
impl GroupRefRecording {
    fn start() -> Self {
        GROUP_REF_DESCENTS.with(|descents| *descents.borrow_mut() = Some(Vec::new()));
        Self
    }
}

#[cfg(test)]
impl Drop for GroupRefRecording {
    fn drop(&mut self) {
        GROUP_REF_DESCENTS.with(|descents| *descents.borrow_mut() = None);
    }
}

#[cfg(test)]
fn record_group_ref_descent(branch: &'static str, guard: &[String], depth: usize) {
    GROUP_REF_DESCENTS.with(|descents| {
        if let Some(recording) = descents.borrow_mut().as_mut() {
            recording.push(GroupRefDescent {
                branch,
                guard: guard.to_vec(),
                depth,
            });
        }
    });
}

#[cfg(test)]
fn take_group_ref_descents() -> Vec<GroupRefDescent> {
    GROUP_REF_DESCENTS.with(|descents| {
        descents
            .borrow_mut()
            .as_mut()
            .map(mem::take)
            .unwrap_or_default()
    })
}

fn group_compositor_child(group: SchemaRef<'_>) -> Option<SchemaRef<'_>> {
    xsd_children(group)
        .find(|&child| matches!(child.local_name(), Some("sequence" | "choice" | "all")))
}

/// A lenient accept-any content group (a single skip wildcard, any number of times), used to break
/// recursive group references while keeping the surrounding content model non-empty.
#[cfg(test)]
pub(super) fn lenient_any_group() -> Group {
    Group {
        compositor: Compositor::Sequence,
        particles: vec![Particle {
            term: Term::Any(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            }),
            min_occurs: 0,
            max_occurs: MaxOccurs::Unbounded,
        }],
    }
}

fn parse_wildcard(node: SchemaRef<'_>, ctx: &Ctx) -> Wildcard {
    let doc = node.document();
    let process = attr(node, "processContents");
    let process = match process.as_deref() {
        Some("skip") => ProcessContents::Skip,
        Some("lax") => ProcessContents::Lax,
        _ => ProcessContents::Strict,
    };
    // `##other`, `##targetNamespace` and `##local` are resolved against the target namespace of the
    // document that *contains* the wildcard, which for an imported (or chameleon) document is not the
    // main schema's target namespace (XSD §3.10; XSTS Wildcards_w3c/wildZ013c: an imported
    // no-namespace `anyAttribute namespace="##other"` means "not absent", not "not the main ns").
    let doc_ns = ctx.effective_ns_of_doc(doc);
    let doc_ns = doc_ns.as_deref();
    let namespace = if let Some(list) = attr(node, "notNamespace") {
        WildcardNs::NotList(
            list.split_whitespace()
                .map(|tok| wildcard_ns_token(tok, doc_ns))
                .collect(),
        )
    } else {
        match attr(node, "namespace").as_deref() {
            None | Some("##any") => WildcardNs::Any,
            Some("##other") if doc_ns == ctx.target_ns.as_deref() => WildcardNs::Other,
            // Cross-document `##other`: capture the containing document's namespace explicitly so it
            // excludes the right namespace (and absent) rather than the main schema's namespace, which
            // the abstract `Other` match would use.
            Some("##other") => {
                let mut blocked = vec![None];
                if let Some(ns) = doc_ns {
                    blocked.push(Some(ns.to_string()));
                }
                WildcardNs::NotList(blocked)
            }
            Some(list) => WildcardNs::List(
                list.split_whitespace()
                    .map(|tok| wildcard_ns_token(tok, doc_ns))
                    .collect(),
            ),
        }
    };
    let not_qnames = attr(node, "notQName")
        .map(|list| {
            list.split_whitespace()
                .map(|tok| match tok {
                    "##defined" => NotQName::Defined,
                    "##definedSibling" => NotQName::DefinedSibling,
                    qname => NotQName::QName(expand_schema_qname(node, qname)),
                })
                .collect()
        })
        .unwrap_or_default();
    Wildcard {
        namespace,
        process,
        not_qnames,
    }
}

fn wildcard_ns_token(tok: &str, target_ns: Option<&str>) -> Option<String> {
    match tok {
        "##targetNamespace" => target_ns.map(ToString::to_string),
        "##local" => None,
        uri => Some(uri.to_string()),
    }
}

fn expand_schema_qname(node: SchemaRef<'_>, qname: &str) -> String {
    // A `notQName` QName resolves by the standard namespace rules: a prefixed name uses its prefix
    // binding, an unprefixed name uses the in-scope *default* namespace (`xmlns=…`), which is not
    // necessarily the target namespace (XSTS wildcard/s3_10_1v02: an unprefixed `b` under
    // `xmlns="…XMLSchema"` names `{XMLSchema}b`, so a `{target}b` element is still permitted).
    let (ns, local) = match qname.split_once(':') {
        Some((prefix, local)) => (node.namespace_for_prefix(Some(prefix)), local),
        None => (node.namespace_for_prefix(None), qname),
    };
    expanded_key(ns, local)
}

/// XSD 1.1 openContent schema-representation rules: an `xs:openContent`/`xs:defaultOpenContent`
/// whose `mode` is not `none` must have an `xs:any` child (XSTS `openContent/s3_4_1si01`). A
/// `mode="none"` open content, or one with an `xs:any`, is fine.
pub(super) fn check_open_content_schema(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        // xs:defaultOpenContent must precede every top-level component declaration (it belongs to
        // the schema prelude) (XSTS openContent/s3_4_1si02).
        let mut seen_component = false;
        for child in xsd_children(root) {
            match child.local_name() {
                Some("defaultOpenContent") if seen_component => ctx.error(
                    "xs:defaultOpenContent must appear before any component declaration"
                        .to_string(),
                ),
                Some(
                    "element" | "attribute" | "complexType" | "simpleType" | "group"
                    | "attributeGroup" | "notation",
                ) => seen_component = true,
                _ => {}
            }
        }
        for node in root.descendants() {
            let local = node.local_name();
            if !matches!(local, Some("openContent" | "defaultOpenContent")) {
                continue;
            }
            let any = xsd_children(node).find(|&c| is_xsd(c, "any"));
            if attr(node, "mode").as_deref() == Some("none") {
                // mode="none" means no open content, so a child wildcard is contradictory
                // (XSTS Open/open036).
                if any.is_some() {
                    ctx.error(
                        "xs:openContent with mode='none' must not have an xs:any child".to_string(),
                    );
                }
                continue;
            }
            let Some(any) = any else {
                ctx.error(
                    "xs:openContent whose mode is not 'none' must have an xs:any child".to_string(),
                );
                continue;
            };
            // The open-content wildcard is a single, non-repeatable particle: `minOccurs`/`maxOccurs`
            // are not permitted on it (XSTS Open/open048).
            if attr(any, "minOccurs").is_some() || attr(any, "maxOccurs").is_some() {
                ctx.error(
                    "the xs:any of an xs:openContent may not have minOccurs/maxOccurs".to_string(),
                );
            }
        }
    }
}

/// The `xs:defaultOpenContent` in effect for a complex type defined in `doc`. XSD 1.1 §3.4.2 scopes
/// a document's default open content to the complex types declared in that *same* document, so a
/// type in an `include`d document inherits *that* document's default (or none), never the main
/// document's (XSTS Open/open041).
fn document_default_open_content(doc: &dyn Navigator, ctx: &Ctx) -> Option<OpenContent> {
    let node = ctx.default_open_content_node(doc)?;
    let root =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The successful default-open-content lookup above already found this document element in the same immutable navigator.")]
    doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)?;
    let ns = attr(root, "targetNamespace").or_else(|| ctx.target_ns.clone());
    parse_open_content_inner(node, ns.as_deref())
}

/// Whether the `xs:defaultOpenContent` of the document defining a type has `appliesToEmpty="true"`.
fn document_default_applies_to_empty(doc: &dyn Navigator, ctx: &Ctx) -> bool {
    ctx.default_open_content_node(doc)
        .is_some_and(|c| xsd_bool_true(attr(c, "appliesToEmpty").as_deref()))
}

pub(super) fn parse_open_content(node: SchemaRef<'_>, ctx: &Ctx) -> Option<OpenContent> {
    xsd_children(node)
        .find(|&c| is_xsd(c, "openContent"))
        .and_then(|oc| parse_open_content_inner(oc, ctx.target_ns.as_deref()))
}

/// The effective open content of a complex type defined directly by `node`: an explicit
/// `xs:openContent` child (even `mode="none"`, which yields no open content) overrides the schema's
/// `xs:defaultOpenContent`; only a type with no explicit `xs:openContent` inherits the default, and
/// the default is withheld from an empty content model unless it has `appliesToEmpty="true"`
/// (XSTS Open/open004, open012).
fn open_content_with_default(
    node: SchemaRef<'_>,
    content: &Content,
    mixed: bool,
    ctx: &Ctx,
) -> Option<OpenContent> {
    let doc = node.document();
    if xsd_children(node).any(|c| is_xsd(c, "openContent")) {
        return parse_open_content(node, ctx);
    }
    // A complex type declared inside xs:override belongs to the overridden *target* document, not
    // this one, so this document's default open content does not apply to it (XSTS Open/open043.n2).
    // A redefined type (xs:redefine) *does* inherit it (mirrors default attributes, open044).
    if node
        .parent()
        .is_some_and(|p| p.local_name() == Some("override"))
    {
        return None;
    }
    // A mixed type is not "empty" (its content type is mixed, not empty), so appliesToEmpty only
    // withholds the default from a non-mixed empty content model (XSTS Open/open012 vs open013).
    if content_effectively_empty(content) && !mixed && !document_default_applies_to_empty(doc, ctx)
    {
        return None;
    }
    document_default_open_content(doc, ctx)
}

fn parse_open_content_inner(node: SchemaRef<'_>, target_ns: Option<&str>) -> Option<OpenContent> {
    if attr(node, "mode").as_deref() == Some("none") {
        return None;
    }
    let mode = match attr(node, "mode").as_deref() {
        Some("suffix") => OpenContentMode::Suffix,
        _ => OpenContentMode::Interleave,
    };
    let any = xsd_children(node).find(|&c| is_xsd(c, "any"))?;
    let ctx = Ctx {
        docs: Vec::new(),
        regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
        value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
        enumeration_namespace_pool: RefCell::default(),
        loaded_schemas: SecureMap::new(),
        namespace_copies: BTreeMap::new(),
        doc_effective_ns: Vec::new(),
        target_ns: target_ns.map(CompactString::from),
        attribute_form_qualified:
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This temporary context is consumed only by parse_wildcard, which never reads attribute_form_qualified.")]
        false,
        elements: BTreeMap::new(),
        elements_ns: BTreeMap::new(),
        attributes: BTreeMap::new(),
        attributes_ns: BTreeMap::new(),
        groups: BTreeMap::new(),
        attribute_groups: BTreeMap::new(),
        complex_types: BTreeMap::new(),
        simple_types: BTreeMap::new(),
        complex_types_ns: BTreeMap::new(),
        simple_types_ns: BTreeMap::new(),
        notations: BTreeSet::new(),
        notations_ns: BTreeSet::new(),
        imports_present:
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This temporary context is consumed only by parse_wildcard, which never reads imports_present.")]
        false,
        type_locals_unambiguous: OnceCell::new(),
        namespaceless_import:
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This temporary context is consumed only by parse_wildcard, which never reads namespaceless_import.")]
        false,
        depth: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "parse_wildcard does not read or charge this temporary context's type nesting depth.")]
            0,
        ),
        depth_exhausted: Cell::new(
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "parse_wildcard does not inspect this temporary type-depth failure marker.")]
            false,
        ),
        group_depth_exhausted: Cell::new(
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "parse_wildcard does not inspect this temporary group-depth failure marker.")]
            false,
        ),
        parsing: RefCell::new(Vec::new()),
        options: crate::xsd::schema_options::SchemaOptions::default(),
        errors: RefCell::new(Vec::new()),
        error_context: RefCell::new(BTreeMap::new()),
        ic_index: RefCell::new(None),
        attribute_closures: RefCell::new(None),
        redefine_attribute_closures: RefCell::new(None),
        default_open_content: RefCell::new(BTreeMap::new()),
        top_level_definitions: RefCell::new(BTreeMap::new()),
        substitution_forest: OnceCell::new(),
        substitution_ancestry: RefCell::new(BTreeMap::new()),
        complex_type_cache: RefCell::new(BTreeMap::new()),
        simple_type_cache: RefCell::new(BTreeMap::new()),
        model_pool: ModelPool::default(),
        type_peak_depth: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "parse_wildcard neither reads nor updates this temporary type peak-depth counter.")]
            0,
        ),
        type_cycle_failures: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "parse_wildcard neither reads nor updates this temporary type-cycle counter.")]
            0,
        ),
        component_expansions: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "parse_wildcard neither reads nor charges this temporary component-expansion counter.")]
            0,
        ),
        regex_instructions: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "parse_wildcard neither reads nor charges this temporary regex-instruction counter.")]
            0,
        ),
        regex_table_work: Cell::new(
            // #[gamma::skip(literal.int_increment, tag="equivalent", reason="This temporary context is used only by parse_wildcard, which neither reads nor charges the regex-table-work counter.")]
            0,
        ),
        regex_cache: RefCell::new(BTreeMap::new()),
        resource_failure: Cell::new(None),
    };
    Some(OpenContent {
        mode,
        wildcard: parse_wildcard(any, &ctx),
    })
}

/// Collect a complex type's full XSD 1.1 `{assertions}` by walking its derivation chain (base
/// assertions first, then this step's own), cheaply — inspecting `<assert>` nodes rather than
/// re-parsing base type definitions (which would be exponential over deep restriction chains). The
/// `guard` breaks self-referential base cycles.
fn collect_ct_assertions(ctx: &Ctx, ct_node: SchemaRef<'_>, guard: &[String]) -> Vec<Assertion> {
    // `<assert>` children live on the extension/restriction step (for simple/complexContent) or
    // directly on the complexType (for a plain model-group type); the base name lives on the step.
    let mut seen: BTreeSet<String> = guard.iter().cloned().collect();
    let mut holders = Vec::new();
    let mut current = ct_node;
    loop {
        if !ctx.charge_expansions(1) {
            // #[gamma::skip(loop.break_to_continue, tag="timeout", reason="Once the expansion budget is exhausted the unchanged assertion-collection cursor must terminate.")]
            // #[gamma::skip(loop.delete_break, tag="equivalent", reason="After a recorded resource failure parse_asserts cannot admit an assertion. Continuing this finite, seen-key-guarded base walk therefore still returns the same empty assertion list; it only delays the failure exit.")]
            break;
        }
        let content_child = xsd_children(current)
            .find(|&c| is_xsd(c, "complexContent") || is_xsd(c, "simpleContent"));
        let (holder, base_name) = if let Some(cc) = content_child {
            let der =
                xsd_children(cc).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"));
            (der.unwrap_or(cc), der.and_then(|d| attr(d, "base")))
        } else {
            (current, None)
        };
        holders.push(holder);
        let Some(base_name) = base_name else {
            break;
        };
        let key = local_ref(&base_name).to_string();
        if !seen.insert(key) {
            break;
        }
        let Some((bidx, bnode)) = redefine_original_complex_type(ctx, current, &base_name)
            .or_else(|| resolve_base_complex_type(ctx, holder, &base_name))
        else {
            break;
        };
        current = NodeRef::new(ctx.doc(bidx), bnode);
    }
    let mut out = Vec::new();
    for holder in holders.into_iter().rev() {
        out.extend(parse_asserts(holder, ctx));
    }
    out
}

fn parse_asserts(node: SchemaRef<'_>, ctx: &Ctx) -> Vec<Assertion> {
    // An `xs:assert` guarded by a conditional-inclusion attribute the compile version does not
    // satisfy (e.g. `vc:minVersion="1.1"` or `vc:facetAvailable="xs:assertion"` under an XSD 1.0
    // compile) is pruned, so it is not evaluated (XSTS saxonData/VC/vc001, vc024).
    let supported = match ctx.version() {
        crate::xsd::schema_options::SchemaVersion::Xsd11 => 1.1,
        crate::xsd::schema_options::SchemaVersion::Xsd10 => 1.0,
    };
    xsd_children(node)
        .filter(|&c| is_xsd(c, "assert") && !vc_excluded_versioned(c, supported))
        .take_while(|_| ctx.charge_expansions(1))
        .filter_map(|c| {
            attr(c, "test").map(|test| Assertion {
                test: test.as_str().into(),
                namespaces: namespaces_in_scope_of(c),
                default_ns: resolve_xpath_default_ns(c, ctx),
            })
        })
        .collect()
}

pub(super) fn occurs(node: SchemaRef<'_>) -> (u32, MaxOccurs) {
    let min = attr(node, "minOccurs").map_or(1, |s| parse_occurs_count(&s).unwrap_or(1));
    let max = match attr(node, "maxOccurs").as_deref() {
        Some("unbounded") => MaxOccurs::Unbounded,
        Some(n) => MaxOccurs::Bounded(parse_occurs_count(n).unwrap_or(1)),
        None => MaxOccurs::Bounded(1),
    };
    (min, max)
}

/// Parse an occurrence count, saturating a huge but well-formed `nonNegativeInteger` to `u32::MAX`
/// (its exact value is beyond `u32` but the count is enormous); returns `None` for a malformed value.
fn parse_occurs_count(s: &str) -> Option<u32> {
    let t = s.trim();
    match t.parse::<u32>() {
        Ok(n) => Some(n),
        Err(_) if is_overflowing_count(t) => Some(u32::MAX),
        Err(_) => None,
    }
}

/// Whether `s` is a well-formed non-negative integer that is simply too large for `u32`.
fn is_overflowing_count(s: &str) -> bool {
    let t = s.trim();
    let digits = t.strip_prefix('+').unwrap_or(t);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn collect_attributes(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    out: &mut Vec<AttributeDecl>,
    wildcard: &mut Option<Wildcard>,
) {
    collect_attributes_inner(node, ctx, guard, out, wildcard, false);
}

/// Collect the attribute uses (and combined wildcard) of a complex type or attribute group. A
/// `use="prohibited"` attribute is not part of an attribute *group*'s `{attribute uses}` (XSD 1.1
/// §3.6.2 / `Attribute_w3c` attZ015): only a `use="prohibited"` attribute declared *directly* in a
/// complex type's restriction removes a base attribute, so `from_group` drops prohibited members
/// contributed via an `<xs:attributeGroup>` reference.
fn collect_attributes_inner(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    out: &mut Vec<AttributeDecl>,
    wildcard: &mut Option<Wildcard>,
    from_group: bool,
) {
    let _depth = if from_group {
        let Some(depth) = ctx.enter_type(node) else {
            return;
        };
        Some(depth)
    } else {
        if !ctx.charge_expansions(1) {
            return;
        }
        None
    };
    for child in xsd_children(node) {
        if ctx.resource_exhausted() {
            // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Resource exhaustion is sticky; continuing skips every remaining finite child without changing collected attributes or wildcard")]
            break;
        }
        match child.local_name() {
            Some("attribute") => {
                if let Some(a) = parse_attribute(child, ctx) {
                    if from_group && a.prohibited {
                        continue;
                    }
                    out.push(a);
                }
            }
            Some("attributeGroup") => {
                if let Some(r) = attr(child, "ref") {
                    let key = component_reference_key(ctx, child, &r);
                    let guard_key = attribute_group_guard_key(&key);
                    if guard.contains(&guard_key) {
                        continue;
                    }
                    // Like an unresolved group reference, a missing attribute group must fail
                    // compilation instead of silently dropping its attribute uses (XSD §5.3).
                    let Some((idx, target)) = ctx.attribute_groups.get(&key).copied() else {
                        ctx.error_at(
                            child,
                            format!("attribute group reference {r:?} could not be resolved"),
                        );
                        continue;
                    };
                    guard.push(guard_key);
                    let gdoc = ctx.doc(idx);
                    let target = NodeRef::new(gdoc, target);
                    collect_attributes_inner(target, ctx, guard, out, wildcard, true);
                    // A redefined attribute group's self-reference (`<xs:attributeGroup
                    // ref="X"/>` inside the `xs:redefine`d definition of `X`) denotes the
                    // *original* definition. The recursion above skips it as already-guarded, so
                    // expand the original here to pull in its attribute uses (XSTS
                    // AttributeGroup_w3c/attgC035-038; mirrors `collect_attribute_names`).
                    if let Some(redef) = target
                        .parent()
                        .filter(|p| matches!(p.local_name(), Some("redefine" | "override")))
                        && xsd_children(target).any(|cc| {
                            cc.local_name() == Some("attributeGroup")
                                && attr(cc, "ref")
                                    .is_some_and(|cr| component_reference_key(ctx, cc, &cr) == key)
                        })
                        && let Some(oidx) = redefine_original_doc(ctx, redef)
                        && let Some(onode) =
                            top_level_definition(ctx, oidx, "attributeGroup", key_local(&key))
                    {
                        collect_attributes_inner(onode, ctx, guard, out, wildcard, true);
                    }
                    guard.pop();
                }
            }
            Some("anyAttribute") => {
                let w = parse_wildcard(child, ctx);
                *wildcard = Some(intersect_wildcards(
                    wildcard.take(),
                    w,
                    ctx.target_ns.as_deref(),
                ));
            }
            _ => {}
        }
    }
}

/// The effective attribute wildcard of a complex type combining several attribute groups (or a
/// group and its sub-groups) is the *intersection* of their wildcards (XSD 3.4.2 Attribute Wildcard
/// Intersection; XSTS Wild/wild043 and siblings). The namespace intersection narrows the allowed
/// set; `notQName` exclusions accumulate; `processContents` follows the first-seen wildcard.
fn intersect_wildcards(
    existing: Option<Wildcard>,
    new: Wildcard,
    target: Option<&str>,
) -> Wildcard {
    let Some(existing) = existing else {
        return new;
    };
    let namespace = intersect_ns(&existing.namespace, &new.namespace, target);
    let mut not_qnames = existing.not_qnames;
    not_qnames.extend(new.not_qnames);
    Wildcard {
        namespace,
        process: existing.process,
        not_qnames,
    }
}

/// Append every element of `extra` not already in `out` (small set union preserving order).
fn append_unique(out: &mut Vec<Option<String>>, extra: &[Option<String>]) {
    for ns in extra {
        if !out.contains(ns) {
            out.push(ns.clone());
        }
    }
}

/// The set `{no-namespace, target}` that `##other` excludes.
fn other_excluded(target: Option<&str>) -> Vec<Option<String>> {
    let mut set = vec![None, target.map(str::to_string)];
    set.dedup();
    set
}

/// The intersection of two wildcard namespace constraints (exact set semantics).
pub(super) fn intersect_ns(lhs: &WildcardNs, rhs: &WildcardNs, target: Option<&str>) -> WildcardNs {
    use WildcardNs::{Any, List, NotList, Other};
    let keep = |list: &[Option<String>],
                f: &dyn Fn(&Option<String>) -> bool|
     -> Vec<Option<String>> { list.iter().filter(|ns| f(ns)).cloned().collect() };
    match (lhs, rhs) {
        (Any, other) | (other, Any) => other.clone(),
        (Other, Other) => Other,
        (List(xs), List(ys)) => List(keep(xs, &|ns| ys.contains(ns))),
        (List(xs), Other) | (Other, List(xs)) => {
            List(keep(xs, &|ns| ns.is_some() && ns.as_deref() != target))
        }
        (List(xs), NotList(ys)) | (NotList(ys), List(xs)) => List(keep(xs, &|ns| !ys.contains(ns))),
        (NotList(xs), NotList(ys)) => {
            let mut out = xs.clone();
            append_unique(&mut out, ys);
            NotList(out)
        }
        (Other, NotList(ys)) | (NotList(ys), Other) => {
            // Everything that is a real namespace other than the target, minus `ys`: exclude the
            // no-namespace, the target, and every namespace `ys` names.
            let mut out = other_excluded(target);
            append_unique(&mut out, ys);
            NotList(out)
        }
    }
}

/// The wildcard union of two attribute wildcards, used when a complexContent/simpleContent
/// *extension* combines the base's attribute wildcard with the extension's (XSD Attribute Wildcard
/// Union; XSTS Wild/wild045, wild046). The namespace union widens the allowed set; a `notQName`
/// exclusion survives only if *both* wildcards exclude it (an under-approximation that never rejects
/// an attribute either wildcard would admit, so it is FN-safe).
pub(super) fn union_wildcards(
    base: Option<Wildcard>,
    ext: Option<Wildcard>,
    target: Option<&str>,
) -> Option<Wildcard> {
    match (base, ext) {
        (None, w) | (w, None) => w,
        (Some(lhs), Some(rhs)) => {
            let namespace = union_ns(&lhs.namespace, &rhs.namespace, target);
            // An item is *disallowed* by the union only when both wildcards disallow it. For the
            // keyword exclusions (`##defined`/`##definedSibling`) that means both must carry it
            // (intersection). For an explicit `QName` exclusion in one wildcard, the union keeps it
            // only when the *other* wildcard also rejects that name — either its namespace is
            // outside the other's namespace constraint, or the other wildcard excludes the same
            // QName. Dropping it when the other wildcard would admit the name (its namespace and the
            // name are both permitted there) matches the union re-admitting it (XSD 1.1 §3.10.6.3
            // Attribute Wildcard Union; XSTS Wild/wild046.n2 keeps `xml:lang` — excluded by the
            // notNamespace wildcard's `notQName` and outside the `##local` wildcard's namespace).
            let keep = |x: &NotQName, own: &Wildcard, other: &Wildcard| match x {
                NotQName::QName(key) => !wildcard_admits_qname(other, key, target),
                NotQName::Defined | NotQName::DefinedSibling => {
                    let _ = own;
                    other.not_qnames.iter().any(|y| same_not_qname(x, y))
                }
            };
            let mut not_qnames: Vec<NotQName> = lhs
                .not_qnames
                .iter()
                .filter(|x| keep(x, &lhs, &rhs))
                .cloned()
                .collect();
            for x in &rhs.not_qnames {
                if keep(x, &rhs, &lhs) && !not_qnames.iter().any(|y| same_not_qname(x, y)) {
                    not_qnames.push(x.clone());
                }
            }
            Some(Wildcard {
                namespace,
                process: lhs.process,
                not_qnames,
            })
        }
    }
}

/// Whether a wildcard would admit an attribute/element of the given expanded-name `key`: its
/// namespace must satisfy the wildcard's namespace constraint and the name must not be one of the
/// wildcard's explicit `QName` exclusions. The open-ended `##defined`/`##definedSibling` keywords
/// are treated leniently as non-excluding here (the FN-safe direction for the union above).
pub(super) fn wildcard_admits_qname(w: &Wildcard, key: &str, target: Option<&str>) -> bool {
    let ns = key
        .rsplit_once('\u{1f}')
        .and_then(|(ns, _)| (!ns.is_empty()).then_some(ns));
    let ns_ok = match &w.namespace {
        WildcardNs::Any => true,
        WildcardNs::Other => ns.is_some() && ns != target,
        WildcardNs::List(list) => list.iter().any(|allowed| allowed.as_deref() == ns),
        WildcardNs::NotList(list) => !list.iter().any(|blocked| blocked.as_deref() == ns),
    };
    ns_ok
        && !w
            .not_qnames
            .iter()
            .any(|n| matches!(n, NotQName::QName(q) if q == key))
}

pub(super) fn same_not_qname(lhs: &NotQName, rhs: &NotQName) -> bool {
    match (lhs, rhs) {
        (NotQName::QName(x), NotQName::QName(y)) => x == y,
        (NotQName::Defined, NotQName::Defined)
        | (NotQName::DefinedSibling, NotQName::DefinedSibling) => true,
        _ => false,
    }
}

/// Union an extension's base and own attribute wildcards, additionally reporting the XSD 1.0
/// "attribute wildcard union not expressible" error (E1-10 errata; XSTS `Wildcards_w3c/wildZ013`).
fn union_extension_wildcard(
    base: Option<Wildcard>,
    own: Option<Wildcard>,
    ctx: &Ctx,
) -> Option<Wildcard> {
    let unioned = union_wildcards(base, own, ctx.target_ns.as_deref());
    if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10
        && let Some(w) = &unioned
        && !wildcard_ns_expressible_xsd10(&w.namespace)
    {
        ctx.error("the attribute wildcard union is not expressible in XSD 1.0".to_string());
    }
    unioned
}

/// Whether a wildcard namespace constraint is expressible in the XSD 1.0 wildcard model (with the
/// E1-10 errata): `any`, an enumerated set, or a negation of the form `¬{absent}` ("any real
/// namespace") or `¬{one namespace name, absent}` (`##other`). A negation that still admits absent
/// (`¬{a}` with absent allowed) or negates more than one namespace name is not expressible in 1.0.
pub(super) fn wildcard_ns_expressible_xsd10(ns: &WildcardNs) -> bool {
    match ns {
        WildcardNs::Any | WildcardNs::Other | WildcardNs::List(_) => true,
        // Expressible only when it excludes nothing (an empty negation is `any`) or it excludes
        // absent together with at most one real namespace.
        WildcardNs::NotList(list) => {
            list.is_empty()
                || (list.iter().any(Option::is_none)
                    && list.iter().filter(|n| n.is_some()).count() <= 1)
        }
    }
}

/// The union of two wildcard namespace constraints (exact set semantics).
pub(super) fn union_ns(lhs: &WildcardNs, rhs: &WildcardNs, target: Option<&str>) -> WildcardNs {
    use WildcardNs::{Any, List, NotList, Other};
    match (lhs, rhs) {
        (Any, _) | (_, Any) => Any,
        (Other, Other) => Other,
        (List(xs), List(ys)) => {
            let mut out = xs.clone();
            append_unique(&mut out, ys);
            List(out)
        }
        (List(xs), Other) | (Other, List(xs)) => {
            // `##other` is everything except {none, target}; the list re-admits any of those it names.
            NotList(
                other_excluded(target)
                    .into_iter()
                    .filter(|ns| !xs.contains(ns))
                    .collect(),
            )
        }
        (List(xs), NotList(ys)) | (NotList(ys), List(xs)) => {
            // NotList(ys) ∪ List(xs) re-admits xs, so it excludes only ys minus xs.
            NotList(ys.iter().filter(|ns| !xs.contains(ns)).cloned().collect())
        }
        (NotList(xs), NotList(ys)) => {
            NotList(xs.iter().filter(|ns| ys.contains(ns)).cloned().collect())
        }
        (Other, NotList(ys)) | (NotList(ys), Other) => {
            let excluded = other_excluded(target);
            NotList(
                ys.iter()
                    .filter(|ns| excluded.contains(ns))
                    .cloned()
                    .collect(),
            )
        }
    }
}

pub(super) fn parse_attribute(node: SchemaRef<'_>, ctx: &Ctx) -> Option<AttributeDecl> {
    if !ctx.charge_expansions(1) {
        return None;
    }
    let doc = node.document();
    // A `ref` to a built-in predeclared attribute — the XSI attributes (xsi:type/nil/schemaLocation/
    // noNamespaceSchemaLocation, XSD §3.2.7) or the XML-namespace attributes (xml:lang/space/base/id,
    // from the standard xml.xsd) — is always available without a declaration or import: synthesize
    // its declaration so an explicit `use="required"` is enforced and the attribute is admitted on
    // instances (XSTS Complex/complex009,complex010, Additional_w3c/addC001, Wildcards_w3c/wildZ013c).
    if let Some(r) = attr(node, "ref")
        && is_builtin_attribute_ref(node, &r)
    {
        let prefix = r.trim().split_once(':').map(|(p, _)| p);
        let ns = ctx.model_pool.namespace(node.namespace_for_prefix(prefix));
        let local = local_ref(r.trim());
        let builtin = match (ns.as_deref(), local) {
            (_, "type") => BuiltIn::QName,
            (_, "nil") => BuiltIn::Boolean,
            (_, "noNamespaceSchemaLocation" | "base") => BuiltIn::AnyUri,
            (Some(XML_NS_URI), "id") => BuiltIn::NcName,
            _ => BuiltIn::String, // schemaLocation (list of anyURI), xml:lang, xml:space — lenient
        };
        return Some(AttributeDecl {
            name: local.into(),
            namespace: ns,
            simple: SimpleRef::Inline(Rc::new(SimpleType::atomic(builtin))),
            simple_namespace: None,
            required: attr(node, "use").as_deref() == Some("required"),
            prohibited: attr(node, "use").as_deref() == Some("prohibited"),
            fixed: ctx.value_constraint(node, "fixed"),
            default: ctx.value_constraint(node, "default"),
            inheritable: false,
        });
    }
    let (_tdoc, target) = if let Some(r) = attr(node, "ref") {
        let (idx, t) = ctx.attributes.get(local_ref(&r)).copied()?;
        (ctx.doc(idx), NodeRef::new(ctx.doc(idx), t))
    } else {
        (doc, node)
    };
    let name = attr(target, "name")?;
    // For a `ref`: a *prefixed* QName resolves to the prefix's namespace in the referencing document
    // (an imported attribute keeps its own namespace, e.g. `imp:foo`, `spc:points`; XSTS
    // Attribute_w3c/attP032, attQ019, Override/over029). An *unprefixed* ref denotes a global
    // attribute in the referencing schema's (possibly chameleon-adopted) target namespace, kept as
    // `ctx.target_ns` (XSTS ComplexType_w3c/ctE019). A local attribute is namespaced only when
    // qualified.
    let namespace = match attr(node, "ref") {
        Some(r) if r.contains(':') => {
            let prefix = r.trim().split_once(':').map(|(p, _)| p);
            node.namespace_for_prefix(prefix).map(CompactString::from)
        }
        Some(_) => ctx.target_ns.clone(),
        None => {
            // XSD 1.1 allows a local attribute declaration to carry an explicit `targetNamespace`,
            // placing it in a namespace other than the schema's (XSTS constraintsOnAttribute
            // s3_2_3ii02). It wins over the form-derived namespace.
            if let Some(tns) = attr(target, "targetNamespace") {
                Some(tns)
            } else {
                // A local attribute is namespaced (when qualified) in the *defining* document's
                // effective target namespace — an attribute inside an imported attribute group keeps
                // that document's namespace, while a chameleon-included document adopts the includer's
                // (XSTS Open/open205).
                let doc_root = doc
                    .root()
                    .child_elements()
                    .next()
                    .map(crate::dom::ElementRef::as_node);
                let doc_target = ctx.effective_ns_of_doc(doc);
                let doc_form_qualified =
                    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "A parsed attribute belongs to a document containing an element root, so the missing-root qualification fallback is unreachable.")]
                    doc_root.is_some_and(|r| {
                        attr(r, "attributeFormDefault").as_deref() == Some("qualified")
                    }) || (
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "A parsed attribute belongs to a document containing an element root; doc_root cannot be absent and this fallback is always false.")]
                        ctx.attribute_form_qualified && doc_root.is_none());
                let qualified = attr(target, "form").as_deref() == Some("qualified")
                    || (attr(target, "form").is_none() && doc_form_qualified);
                qualified.then_some(doc_target).flatten()
            }
        }
    };
    let (simple, simple_namespace) = if let Some(ty) = attr(target, "type") {
        let ns = ctx.model_pool.namespace(reference_namespace(target, &ty));
        (simple_type_reference(ctx, target, &ty), ns)
    } else if let Some(st) = xsd_children(target).find(|&c| is_xsd(c, "simpleType")) {
        (SimpleRef::Inline(parse_shared_simple_type(st, ctx)), None)
    } else {
        (SimpleRef::Inline(ctx.model_pool.default_string()), None)
    };
    Some(AttributeDecl {
        name,
        namespace: ctx.model_pool.namespace(namespace.as_deref()),
        simple,
        simple_namespace,
        required: attr(node, "use").as_deref() == Some("required"),
        prohibited: attr(node, "use").as_deref() == Some("prohibited"),
        fixed: ctx
            .value_constraint(node, "fixed")
            .or_else(|| ctx.value_constraint(target, "fixed")),
        default: ctx
            .value_constraint(node, "default")
            .or_else(|| ctx.value_constraint(target, "default")),
        inheritable: xsd_bool_true(
            attr(node, "inheritable")
                .or_else(|| attr(target, "inheritable"))
                .as_deref(),
        ),
    })
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_push_string,
        clippy::needless_raw_string_hashes,
        clippy::semicolon_if_nothing_returned,
        clippy::too_many_lines,
        clippy::unwrap_used,
        clippy::match_wildcard_for_single_variants,
        clippy::panic,
        clippy::cast_possible_truncation,
        reason = "exhaustive mutation regression fixtures"
    )]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::sync::Arc;
    use std::panic;

    const XSD: &str = "http://www.w3.org/2001/XMLSchema";

    #[test]
    fn zero_dec11_unresolved_complex_types_reject_character_content_during_recovery() {
        let mut schema = super::super::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        schema
            .elements
            .get_mut(&expanded_key(None, "r"))
            .expect("root declaration")
            .type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(
            unresolved_complex_type(),
        ))));
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r>text</r>"),
        )
        .expect("document");
        let mut checker = crate::xsd::validate::check::Checker::new(&schema, &document);
        checker.check_root(document.document_element().expect("root").as_node());
        assert!(
            checker
                .messages()
                .iter()
                .any(|message| message.contains("character content"))
        );
    }

    #[test]
    fn campaign_boundary_ambiguity_keeps_import_and_finite_namespace_guards() {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='C'><xs:sequence><xs:any namespace='urn:a'/><xs:any namespace='urn:a'/><xs:element name='a'/></xs:sequence></xs:complexType></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&xml, None)]);
        let particles: Vec<_> = ctx
            .doc(0)
            .root()
            .descendants()
            .filter(|&node| is_xsd(node, "any") || is_xsd(node, "element"))
            .map(NodeRef::handle)
            .collect();
        ctx.imports_present = true;
        assert!(!sequence_boundary_ambiguous(
            NodeRef::new(ctx.doc(0), particles[0]),
            NodeRef::new(ctx.doc(0), particles[1]),
            &ctx,
            true
        ));
        ctx.imports_present = false;
        assert!(sequence_boundary_ambiguous(
            NodeRef::new(ctx.doc(0), particles[0]),
            NodeRef::new(ctx.doc(0), particles[1]),
            &ctx,
            true
        ));
        assert!(!sequence_boundary_ambiguous(
            NodeRef::new(ctx.doc(0), particles[1]),
            NodeRef::new(ctx.doc(0), particles[2]),
            &ctx,
            true
        ));
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:group name='G'><xs:all/></xs:group><xs:complexType name='C'><xs:sequence ref='G'/></xs:complexType></xs:schema>"
        );
        let ctx = campaign_complex_context(&[(&xml, None)]);
        assert!(!model_group_is_all(
            NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1),
            &ctx
        ));
    }

    std::thread_local! {
        pub(super) static PARTICLE_VISITS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_plain_and_complex_content_exits_trim_attributes_and_preserve_unmixed_content() {
        for complex in [false, true] {
            let attributes =
                "<xs:attribute name='a'/><xs:attribute name='b'/><xs:attribute name='c'/>";
            let body = if complex {
                format!(
                    "<xs:complexContent><xs:extension base='f:Missing'>{attributes}</xs:extension></xs:complexContent>"
                )
            } else {
                attributes.into()
            };
            let xml = format!(
                "<xs:schema xmlns:xs='{XSD}' xmlns:f='urn:foreign'><xs:import namespace='urn:foreign'/><xs:complexType name='C'>{body}</xs:complexType></xs:schema>"
            );
            let mut ctx = campaign_complex_context(&[(&xml, None)]);
            ctx.imports_present = true;
            let handle = ctx.complex_types["C"].1;
            let result =
                parse_complex_type(NodeRef::new(ctx.doc(0), handle), &ctx, &mut Vec::new());
            assert!(!result.mixed);
            assert_eq!(result.attributes.len(), 3);
            assert_eq!(result.attributes.capacity(), 3);
        }
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='C'><xs:attribute name='a' use='prohibited' default='v'/></xs:complexType></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&xml, None)]);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1),
            &ctx,
            &mut Vec::new(),
        );
        assert!(!result.attributes[0].prohibited);
    }

    #[test]
    fn campaign_particle_and_attribute_collection_keep_diagnostics_and_stop_only_after_resource_failure()
     {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='C'><xs:sequence><xs:element ref='missing'/><xs:element name='kept'/></xs:sequence><xs:attributeGroup ref='missing'/><xs:attribute name='kept'/></xs:complexType></xs:schema>"
        );
        let ctx = campaign_complex_context(&[(&xml, None)]);
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1),
            &ctx,
            &mut Vec::new(),
        );
        assert_eq!(ctx.errors.borrow().len(), 2);
        assert!(ctx.errors.borrow()[0].contains("element reference"));
        assert!(ctx.errors.borrow()[1].contains("attribute group reference"));
        assert_eq!(result.attributes[0].name, "kept");
        let Content::Elements(group) = result.content else {
            panic!("element content")
        };
        assert_eq!(group.particles.len(), 1);
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='C'><xs:sequence><xs:element name='a'/><xs:element name='b'/><xs:element name='c'/></xs:sequence></xs:complexType></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&xml, None)]);
        ctx.options = ctx.options.with_max_component_expansions(1);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "sequence"))
            .unwrap();
        PARTICLE_VISITS.with(|count| count.set(0));
        assert!(
            parse_group(node, &ctx, &mut Vec::new(), 0)
                .particles
                .is_empty()
        );
        assert_eq!(PARTICLE_VISITS.with(Cell::get), 1);
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn campaign_particle_references_keep_imported_absent_namespaces_outside_chameleon_documents() {
        let first = format!(
            "<xs:schema xmlns:xs='{XSD}' targetNamespace='urn:main'><xs:import/><xs:complexType name='C'><xs:sequence><xs:element ref='e'/></xs:sequence></xs:complexType></xs:schema>"
        );
        let second = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:element name='e' type='xs:string'/></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&first, Some("urn:main")), (&second, None)]);
        ctx.imports_present = true;
        ctx.namespaceless_import = true;
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1),
            &ctx,
            &mut Vec::new(),
        );
        let Content::Elements(group) = result.content else {
            panic!("element content")
        };
        let Term::Element(element) = &group.particles[0].term else {
            panic!("element particle")
        };
        assert_eq!(element.namespace, None);
        assert_eq!(element.name, "e");
    }

    #[test]
    fn campaign_default_attribute_expansion_restores_the_callers_existing_guard() {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}' defaultAttributes='G'><xs:attributeGroup name='G'><xs:attribute name='mode'/></xs:attributeGroup><xs:complexType name='C'/></xs:schema>"
        );
        let ctx = campaign_complex_context(&[(&xml, None)]);
        let mut value = unresolved_complex_type();
        let mut guard = vec!["outer".into()];
        apply_default_attributes(
            &mut value,
            NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1),
            &ctx,
            &mut guard,
        );
        assert_eq!(guard, ["outer"]);
        assert_eq!(value.attributes[0].name, "mode");
    }

    #[test]
    fn campaign_simple_content_does_not_infer_restriction_constraints_for_an_unknown_namespace() {
        let main = format!(
            "<xs:schema xmlns:xs='{XSD}' xmlns:f='urn:unknown'><xs:import namespace='urn:unknown'/><xs:redefine schemaLocation='base'><xs:complexType name='T'><xs:simpleContent><xs:restriction base='f:T'><xs:attribute name='a'/></xs:restriction></xs:simpleContent></xs:complexType></xs:redefine></xs:schema>"
        );
        let base = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='T'><xs:simpleContent><xs:extension base='xs:string'><xs:attribute name='a' use='required'/></xs:extension></xs:simpleContent></xs:complexType></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&main, None), (&base, None)]);
        ctx.imports_present = true;
        ctx.loaded_schemas
            .insert("base".into(), LoadedSchema::Document(1));
        register_redefinitions(&mut ctx, 0);
        let _ = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["T"].1),
            &ctx,
            &mut Vec::new(),
        );
        assert_eq!(ctx.errors.borrow().as_slice(), &[] as &[String]);
    }

    #[test]
    fn campaign_all_group_references_allow_top_level_use_and_final_checks_reject_ambiguous_locals()
    {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:group name='G'><xs:all/></xs:group><xs:complexType name='C'><xs:group ref='G'/></xs:complexType></xs:schema>"
        );
        let mut ctx = campaign_complex_context(&[(&xml, None)]);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd10);
        let reference = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "group") && attr(node, "ref").is_some())
            .unwrap();
        check_all_group_reference(reference, &ctx);
        assert_eq!(ctx.errors.borrow().as_slice(), &[] as &[String]);
        let first = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='T' final='extension'/></xs:schema>"
        );
        let second = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='T' final='restriction'/></xs:schema>"
        );
        let ctx = campaign_complex_context(&[(&first, Some("urn:a")), (&second, Some("urn:b"))]);
        assert!(!complex_type_final_blocks(&ctx, "T", "restriction"));
        assert!(complex_type_final_blocks(
            &ctx,
            &expanded_key(Some("urn:b"), "T"),
            "restriction"
        ));
    }

    fn campaign_complex_context(sources: &[(&str, Option<&str>)]) -> Ctx {
        let documents = sources
            .iter()
            .map(|(source, _)| {
                Document::parse(StringEventReader::from_str(source)).expect("schema document")
            })
            .collect();
        let mut ctx = super::super::test_support::empty_ctx(documents);
        ctx.doc_effective_ns = sources.iter().map(|(_, ns)| ns.map(Into::into)).collect();
        for index in 0..sources.len() {
            register_top_level(&mut ctx, index);
        }
        ctx
    }

    #[test]
    fn dec10_assertion_parsing_charges_each_statement_and_stops_at_missing_builtin_bases() {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}'><xs:complexType name='C'><xs:complexContent><xs:extension base='xs:anyType'><xs:assert test='true()'/><xs:assert test='false()'/></xs:extension></xs:complexContent></xs:complexType></xs:schema>"
        );
        for (limit, expected, exhausted) in [(1, 1, true), (2, 2, false)] {
            let mut ctx = campaign_complex_context(&[(&xml, None)]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let owner = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "extension"))
                .unwrap();
            let assertions = parse_asserts(owner, &ctx);
            assert_eq!(assertions.len(), expected, "limit={limit}");
            assert_eq!(assertions[0].test.as_ref(), "true()");
            assert_eq!(ctx.resource_exhausted(), exhausted, "limit={limit}");
        }
        let mut ctx = campaign_complex_context(&[(&xml, None)]);
        ctx.options = ctx.options.with_max_component_expansions(3);
        let owner = NodeRef::new(ctx.doc(0), ctx.complex_types["C"].1);
        let assertions = collect_ct_assertions(&ctx, owner, &[]);
        assert_eq!(
            assertions
                .iter()
                .map(|a| a.test.as_ref())
                .collect::<Vec<_>>(),
            ["true()", "false()"]
        );
        assert!(!ctx.resource_exhausted());
    }

    #[test]
    fn dec10_foreign_unresolved_simple_bases_do_not_acquire_builtin_value_or_id_semantics() {
        let xml = format!(
            "<xs:schema xmlns:xs='{XSD}' xmlns:u='urn:unknown'><xs:complexType name='C'><xs:simpleContent><xs:extension base='u:ID'/></xs:simpleContent></xs:complexType></xs:schema>"
        );
        let ctx = campaign_complex_context(&[(&xml, None)]);
        let der = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "extension"))
            .unwrap();
        for base in ["u:string", "u:ID"] {
            let content = simple_content_from_base(der, &ctx, base, false);
            assert!(
                matches!(content, Content::Simple(SimpleRef::Inline(st)) if matches!(st.variety, SimpleVariety::Atomic(BuiltIn::Unsupported)) && st.id_kind == IdKind::None),
                "{base}"
            );
        }
        assert!(
            matches!(simple_content_from_base(der, &ctx, "xs:ID", true), Content::Simple(SimpleRef::Inline(st)) if matches!(st.variety, SimpleVariety::Atomic(BuiltIn::NcName)) && st.id_kind == IdKind::Id)
        );
    }

    #[test]
    fn dec10_chameleon_complex_type_keys_resolve_only_registered_effective_namespaces() {
        for (root_attribute, expected_ns) in [
            ("", Some("urn:owner")),
            (" targetNamespace='urn:owner'", None),
        ] {
            let xml = format!(
                "<xs:schema xmlns:xs='{XSD}'{root_attribute}><xs:complexType name='C'/><xs:complexType name='Owner'><xs:complexContent><xs:extension base='C'/></xs:complexContent></xs:complexType></xs:schema>"
            );
            let ctx = campaign_complex_context(&[(&xml, Some("urn:owner"))]);
            let der = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "extension"))
                .unwrap();
            assert_eq!(
                type_reference_key(&ctx, der, "C"),
                expanded_key(expected_ns, "C"),
                "{root_attribute}"
            );
        }
    }

    #[test]
    fn dec10_default_open_content_distinguishes_empty_mixed_and_element_only_types() {
        for mixed in [false, true] {
            let xml = format!(
                "<xs:schema xmlns:xs='{XSD}'><xs:defaultOpenContent appliesToEmpty='false'><xs:any processContents='skip'/></xs:defaultOpenContent><xs:complexType name='C' mixed='{mixed}'/><xs:element name='r' type='C'/></xs:schema>"
            );
            let schema_document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let schema = crate::xsd::Schema::compile(schema_document)
                .unwrap()
                .into_result()
                .unwrap();
            let document =
                Document::parse(StringEventReader::from_str("<r><untyped/></r>")).unwrap();
            assert_eq!(
                schema.validate(&document).unwrap().is_valid(),
                mixed,
                "mixed={mixed}"
            );
        }
    }

    #[test]
    fn campaign_global_component_search_skips_other_namespaces_and_component_kinds() {
        let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"><xs:complexType name="T"/></xs:schema>"#;
        let wanted = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:wanted"><xs:element name="T" type="xs:string"/><xs:complexType name="T"/></xs:schema>"#;
        let ctx =
            campaign_complex_context(&[(other, Some("urn:other")), (wanted, Some("urn:wanted"))]);
        let (index, handle) =
            find_complex_type_in_ns(&ctx, Some("urn:wanted"), "T").expect("wanted type");
        assert_eq!(index, 1);
        assert_eq!(
            NodeRef::new(ctx.doc(index), handle).local_name(),
            Some("complexType")
        );
    }

    #[test]
    fn campaign_open_content_extension_and_group_wrappers_keep_both_sides_of_their_conditions() {
        let ctx = super::super::test_support::empty_ctx(Vec::new());
        let wildcard = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        for (base, derived, errors) in [
            (OpenContentMode::Interleave, OpenContentMode::Suffix, 1),
            (OpenContentMode::Suffix, OpenContentMode::Suffix, 0),
            (OpenContentMode::Suffix, OpenContentMode::Interleave, 0),
        ] {
            ctx.errors.borrow_mut().clear();
            check_extension_open_content(
                Some(&OpenContent {
                    mode: base,
                    wildcard: wildcard.clone(),
                }),
                Some(&OpenContent {
                    mode: derived,
                    wildcard: wildcard.clone(),
                }),
                &ctx,
            );
            assert_eq!(ctx.errors.borrow().len(), errors);
        }
        let inner = Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(wildcard),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        };
        let Content::Elements(wrapped) = wrap_group_occurrence(inner, 1, MaxOccurs::Bounded(2))
        else {
            panic!("element content")
        };
        assert_eq!(wrapped.particles.len(), 1);
        assert!(matches!(
            wrapped.particles[0].max_occurs,
            MaxOccurs::Bounded(2)
        ));
        assert!(matches!(wrapped.particles[0].term, Term::Group(_)));
    }

    #[test]
    fn campaign_default_open_content_distinguishes_mixed_empty_from_empty_content() {
        for (mixed, applies, expected) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:defaultOpenContent appliesToEmpty="{applies}"><xs:any processContents="skip"/></xs:defaultOpenContent><xs:complexType name="T" mixed="{mixed}"/></xs:schema>"#,
            );
            let ctx = campaign_complex_context(&[(&source, None)]);
            let (_, handle) = ctx.complex_types["T"];
            let open = open_content_with_default(
                NodeRef::new(ctx.doc(0), handle),
                &Content::Empty,
                mixed,
                &ctx,
            );
            assert_eq!(open.is_some(), expected, "mixed={mixed}, applies={applies}");
            if let Some(open) = open {
                assert!(matches!(open.mode, OpenContentMode::Interleave));
                assert_eq!(open.wildcard.process, ProcessContents::Skip);
            }
        }
    }

    #[test]
    fn campaign_simple_content_extension_base_is_permitted_only_under_xsd10() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType></xs:schema>"#;
        for (version, errors) in [
            (crate::xsd::SchemaVersion::Xsd10, 0),
            (crate::xsd::SchemaVersion::Xsd11, 1),
        ] {
            let mut ctx = campaign_complex_context(&[(source, None)]);
            ctx.options = ctx.options.with_version(version);
            let (_, handle) = ctx.complex_types["Base"];
            let base = parse_complex_type(NodeRef::new(ctx.doc(0), handle), &ctx, &mut Vec::new());
            assert_eq!(ctx.errors.borrow().len(), 0);
            check_complex_extension_base_kind(&base, &ctx);
            assert_eq!(ctx.errors.borrow().len(), errors, "{version:?}");
        }
    }

    #[test]
    fn campaign_simple_content_keeps_builtin_and_legacy_type_spaces_separate() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:user"><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:enumeration value="user"/></xs:restriction></xs:simpleType><xs:simpleType name="int"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="D"><xs:simpleContent><xs:restriction base="xs:int"><xs:pattern value="[0-9]+"/></xs:restriction></xs:simpleContent></xs:complexType></xs:schema>"#;
        for (simple_map, complex_map, reference, resolves) in [
            (false, false, "S", true),
            (true, false, "S", false),
            (false, true, "S", false),
            (false, false, "p:S", false),
        ] {
            let mut ctx = campaign_complex_context(&[(source, None)]);
            let original = ctx.simple_types["S"];
            ctx.simple_types_ns
                .retain(|key, _| simple_map && key_local(key) == "int");
            ctx.complex_types_ns.retain(|_, _| complex_map);
            let derivation = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| {
                    is_xsd(node, "restriction") && attr(node, "base").as_deref() == Some("xs:int")
                })
                .expect("simple-content derivation");
            assert_eq!(
                simple_type_loc(&ctx, derivation, reference),
                resolves.then_some(original)
            );
        }
        let shadow = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="int"><xs:restriction base="xs:string"><xs:enumeration value="shadow"/></xs:restriction></xs:simpleType></xs:schema>"#;
        let ctx = campaign_complex_context(&[(source, None), (shadow, Some(XSD_NS))]);
        let derivation = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| {
                is_xsd(node, "restriction") && attr(node, "base").as_deref() == Some("xs:int")
            })
            .expect("simple-content derivation");
        let Content::Simple(SimpleRef::Inline(simple)) =
            simple_content_from_base(derivation, &ctx, "xs:int", true)
        else {
            panic!("inline simple content");
        };
        assert!(matches!(
            simple.variety,
            SimpleVariety::Atomic(BuiltIn::Int)
        ));
        assert_eq!(simple.facets.enumeration.len(), 0);
        assert_eq!(simple.facets.patterns.len(), 1);
        let parsed = parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["D"].1),
            &ctx,
            &mut Vec::new(),
        );
        let Content::Simple(SimpleRef::Inline(parsed)) = parsed.content else {
            panic!("simple content")
        };
        assert_eq!(parsed.atomic_base(), Some(BuiltIn::Int));
    }

    #[test]
    fn campaign_complex_base_legacy_fallback_requires_both_empty_maps_and_no_namespace() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:user"><xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="Base"/><xs:complexType name="Other"/><xs:complexType name="D"><xs:complexContent><xs:extension base="Base"/></xs:complexContent></xs:complexType></xs:schema>"#;
        for (simple_map, complex_map, reference, resolves) in [
            (false, false, "Base", true),
            (true, false, "Base", false),
            (false, true, "Base", false),
            (false, false, "p:Base", false),
        ] {
            let mut ctx = campaign_complex_context(&[(source, None)]);
            let original = ctx.complex_types["Base"];
            ctx.simple_types_ns.retain(|_, _| simple_map);
            ctx.complex_types_ns
                .retain(|key, _| complex_map && key_local(key) == "Other");
            let der = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "extension"))
                .expect("derivation");
            assert_eq!(
                resolve_base_complex_type(&ctx, der, reference),
                resolves.then_some(original)
            );
        }
    }

    #[test]
    fn campaign_builtin_complex_base_cannot_resolve_to_user_metadata() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/2001/XMLSchema"><xs:complexType name="anyType"/><xs:complexType name="D"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType></xs:schema>"#;
        let ctx = campaign_complex_context(&[(source, Some(XSD_NS))]);
        let der = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "extension"))
            .expect("derivation");
        assert!(resolve_base_complex_type(&ctx, der, "xs:anyType").is_none());
    }

    #[test]
    fn campaign_redefined_bases_resolve_originals_without_inheriting_builtin_metadata() {
        for (namespace, name, reference, inherited) in [
            (None, "Base", "Base", 1),
            (Some(XSD_NS), "anyType", "xs:anyType", 0),
        ] {
            let ns = namespace.map_or_else(String::new, |ns| format!(" targetNamespace='{ns}'"));
            let original = format!(
                "<xs:schema xmlns:xs='{XSD_NS}'{ns}><xs:complexType name='{name}'><xs:attribute name='sentinel' type='xs:string'/></xs:complexType></xs:schema>"
            );
            let replacement = format!(
                "<xs:schema xmlns:xs='{XSD_NS}'{ns}><xs:redefine schemaLocation='base.xsd'><xs:complexType name='{name}'><xs:complexContent><xs:extension base='{reference}'/></xs:complexContent></xs:complexType></xs:redefine></xs:schema>"
            );
            let mut ctx =
                campaign_complex_context(&[(&original, namespace), (&replacement, namespace)]);
            ctx.loaded_schemas
                .insert("base.xsd".into(), LoadedSchema::Document(0));
            let original_node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexType"))
                .expect("original type")
                .handle();
            register_redefinitions(&mut ctx, 1);
            let cc = ctx
                .doc(1)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexContent"))
                .expect("complex content");
            let der = xsd_children(cc).next().expect("derivation");
            assert_eq!(
                resolve_base_complex_type(&ctx, der, reference),
                Some((0, original_node))
            );
            let model = parse_complex_content(
                cc,
                &ctx,
                &mut Vec::new(),
                false,
                false,
                DerivationSet::default(),
            );
            assert_eq!(
                model.attributes.len(),
                inherited,
                "builtin metadata must not become inherited attributes"
            );
        }
    }

    #[test]
    fn campaign_restriction_attribute_merges_charge_both_input_models() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="B"><xs:attribute name="a" type="xs:string"/><xs:attribute name="b" type="xs:string"/><xs:attribute name="c" type="xs:string"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:attribute name="a" type="xs:string"/></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#;
        // After three registration units: two derived-attribute visits, five base visits,
        // two four-unit base copies, the three-plus-one merge, and one assertion-chain visit.
        for (limit, accepted) in [(22, false), (23, true)] {
            let mut ctx = campaign_complex_context(&[(source, None)]);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let cc = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexContent"))
                .expect("restriction");
            let model = parse_complex_content(
                cc,
                &ctx,
                &mut Vec::new(),
                false,
                false,
                DerivationSet::default(),
            );
            assert_eq!(
                !ctx.resource_exhausted(),
                accepted,
                "limit {limit}, used {}",
                ctx.component_expansions.get()
            );
            if accepted {
                assert_eq!(ctx.component_expansions.get(), 23);
                assert_eq!(model.attributes.len(), 3);
            }
        }
    }

    #[test]
    fn campaign_assertion_collection_filters_kind_and_supported_version() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"><xs:complexType name="T"><xs:assert vc:minVersion="0.5" test="true()"/><xs:assert vc:minVersion="1.1" test="false()"/><xs:alternative test="position() = 1"/><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.options = ctx
            .options
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd10);
        let model = NodeRef::new(ctx.doc(0), ctx.complex_types["T"].1);
        assert_eq!(
            parse_asserts(model, &ctx)
                .iter()
                .map(|assertion| assertion.test.as_ref())
                .collect::<Vec<&str>>(),
            ["true()"],
        );
    }

    #[test]
    fn campaign_particle_annotations_do_not_consume_a_particle_expansion() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:sequence><xs:annotation/><xs:any/></xs:sequence><xs:attribute name="raw"/></xs:complexType></xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(xml);
        ctx.options = ctx.options.with_max_component_expansions(1);
        for node in ctx.doc(0).root().descendants() {
            if is_xsd(node, "annotation") {
                assert!(parse_particle(node, &ctx, &mut Vec::new(), 0).is_none());
                assert_eq!(ctx.component_expansions.get(), 0);
            } else if is_xsd(node, "any") {
                assert!(parse_particle(node, &ctx, &mut Vec::new(), 0).is_some());
                assert_eq!(ctx.component_expansions.get(), 1);
            }
        }
        assert!(!ctx.resource_exhausted());
        let (mut ctx, _) = raw_attribute_ctx(xml);
        ctx.options = ctx.options.with_max_component_expansions(2);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "sequence"))
            .unwrap();
        let group = parse_group(node, &ctx, &mut Vec::new(), 0);
        assert_eq!(group.particles.len(), 1);
        assert_eq!(ctx.component_expansions.get(), 2);
        assert!(!ctx.resource_exhausted());
    }

    #[test]
    fn campaign_occurrence_diagnostics_distinguish_empty_and_oversized_numerals() {
        for value in ["", " ", "+", "-1", "1a"] {
            assert!(!is_overflowing_count(value), "{value:?}");
        }
        assert!(is_overflowing_count(" 4294967296 "));
        assert!(is_overflowing_count(" +5000000000 "));
    }

    #[test]
    fn campaign_user_ur_type_names_do_not_become_builtin_restriction_bases() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="anyType"><xs:restriction base="xs:integer"/></xs:simpleType><xs:simpleType name="anySimpleType"><xs:restriction base="xs:integer"/></xs:simpleType><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        for name in ["anyType", "anySimpleType"] {
            assert!(!element_restriction_type_ok(
                &ctx,
                "xs:string",
                &expanded_key(None, name),
                0,
            ));
            assert!(element_restriction_type_ok(
                &ctx,
                "xs:string",
                &expanded_key(Some(XSD_NS), name),
                0,
            ));
        }
    }

    #[test]
    fn gamma_complex_type_restriction_ur_types_choice_wildcards_and_simple_bases() {
        // element_restriction_type_ok: expanded/legacy ur-type checks and cyclic union visited guard.
        let ctx = campaign_complex_context(&[(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:u="urn:u" targetNamespace="urn:u">
                 <xs:simpleType name="Base"><xs:restriction base="xs:string"/></xs:simpleType>
                 <xs:simpleType name="anyType"><xs:restriction base="u:Base"/></xs:simpleType>
                 <xs:simpleType name="Cycle"><xs:union memberTypes="u:Cycle"/></xs:simpleType>
                 <xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType>
               </xs:schema>"#,
            Some("urn:u"),
        )]);
        // User-defined urn:u:anyType derives from urn:u:Base (must not be treated as CTA ur-type).
        assert!(element_restriction_type_ok(
            &ctx,
            &expanded_key(Some("urn:u"), "anyType"),
            &expanded_key(Some("urn:u"), "Base"),
            0,
        ));
        // Unexpanded ur-types (including containing 'x' or '\0') must not derive from xs:string.
        assert!(!element_restriction_type_ok(
            &ctx,
            "xs:anyType",
            "xs:string",
            0
        ));
        assert!(!element_restriction_type_ok(
            &ctx,
            "\0:anyType",
            "xs:string",
            0
        ));
        // Expanded non-XSD key whose colon-tail is "anyType" is not a legacy ur-type base,
        // while an unexpanded "\0:anyType" IS a legacy ur-type base.
        assert!(!element_restriction_type_ok(
            &ctx,
            "xs:string",
            "urn:u\u{1f}p:anyType",
            0,
        ));
        assert!(element_restriction_type_ok(
            &ctx,
            "xs:string",
            "\0:anyType",
            0
        ));
        // Self-cyclic union at MAX_COMPILE_DEPTH must not re-enqueue visited member and overflow depth.
        assert!(!element_restriction_type_ok(
            &ctx,
            "xs:int",
            &expanded_key(Some("urn:u"), "Cycle"),
            MAX_COMPILE_DEPTH as u32,
        ));
        assert!(!ctx.depth_exhausted.get());
        assert!(ctx.errors.borrow().is_empty());

        // xs:choice overlapping wildcard checks (valid vs UPA errors, deduplicated per choice).
        let compile_choice = |branches: &str| {
            let xml = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t">
                     <xs:complexType name="C"><xs:choice>{branches}</xs:choice></xs:complexType>
                   </xs:schema>"#
            );
            let mut ctx = campaign_complex_context(&[(&xml, Some("urn:t"))]);
            ctx.target_ns = Some("urn:t".into());
            let choice = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "choice"))
                .unwrap();
            check_compositor(choice, &ctx, "choice");
            ctx.errors.borrow().clone()
        };
        for valid in [
            "<xs:any namespace='##any'/>",
            "<xs:any namespace='urn:a urn:a'/>",
            "<xs:any namespace='##other'/><xs:any namespace='##local'/>",
            "<xs:any namespace='##other'/><xs:any namespace='##targetNamespace'/>",
        ] {
            assert!(compile_choice(valid).is_empty(), "expected valid: {valid}");
        }
        for invalid in [
            "<xs:any namespace='##any'/><xs:any namespace='##local'/>",
            "<xs:any namespace='##other'/><xs:any namespace='##other'/>",
            "<xs:any namespace='##other'/><xs:any namespace='urn:other'/>",
            "<xs:any namespace='urn:a'/><xs:any namespace='urn:a'/>",
            "<xs:any namespace='urn:a urn:a urn:b'/><xs:any namespace='urn:b'/>",
            "<xs:any namespace='##any'/><xs:any namespace='##any'/><xs:any namespace='##any'/>",
        ] {
            let errs = compile_choice(invalid);
            assert_eq!(
                errs.len(),
                1,
                "expected 1 UPA error for {invalid}: {errs:?}"
            );
            assert!(errs[0].contains("overlapping wildcard"), "{errs:?}");
        }

        // simpleContent restriction with inline simpleType overrides base variety, and
        // simpleContent extension records expanded base keys for both user and builtin bases.
        let sc = super::super::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:simpleType name="MyStr"><xs:restriction base="xs:string"/></xs:simpleType>
                 <xs:complexType name="Base">
                   <xs:simpleContent><xs:extension base="MyStr"/></xs:simpleContent>
                 </xs:complexType>
                 <xs:complexType name="BuiltinBase">
                   <xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent>
                 </xs:complexType>
                 <xs:complexType name="Narrow">
                   <xs:simpleContent>
                     <xs:restriction base="Base">
                       <xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType>
                     </xs:restriction>
                   </xs:simpleContent>
                 </xs:complexType>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let Content::Simple(SimpleRef::Inline(base_st)) = &sc.complex_types["Base"].content else {
            panic!("expected inline simple content on Base");
        };
        assert_eq!(
            base_st.base.as_deref(),
            Some(expanded_key(None, "MyStr").as_str())
        );
        let Content::Simple(SimpleRef::Inline(bi_st)) = &sc.complex_types["BuiltinBase"].content
        else {
            panic!("expected inline simple content on BuiltinBase");
        };
        assert_eq!(
            bi_st.base.as_deref(),
            Some(expanded_key(Some(XSD_NS), "int").as_str())
        );
        let Content::Simple(SimpleRef::Inline(narrow_st)) = &sc.complex_types["Narrow"].content
        else {
            panic!("expected inline simple content on Narrow");
        };
        assert!(matches!(
            narrow_st.variety,
            SimpleVariety::Atomic(BuiltIn::Int)
        ));
    }

    #[test]
    fn campaign_unbound_prefixed_references_do_not_adopt_chameleon_namespaces() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="Missing"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.doc_effective_ns[0] = Some("urn:adopted".into());
        let location = ctx
            .simple_types_ns
            .remove(&expanded_key(None, "Missing"))
            .unwrap();
        ctx.simple_types_ns
            .insert(expanded_key(Some("urn:adopted"), "Missing"), location);
        let at = NodeRef::new(ctx.doc(0), ctx.complex_types["T"].1);
        assert_eq!(
            component_reference_key(&ctx, at, "q:Missing"),
            expanded_key(None, "Missing")
        );
        assert_eq!(
            type_reference_key(&ctx, at, "q:Missing"),
            expanded_key(None, "Missing")
        );
        assert_eq!(
            component_reference_key(&ctx, at, "Missing"),
            expanded_key(Some("urn:adopted"), "Missing")
        );
        assert_eq!(
            type_reference_key(&ctx, at, "Missing"),
            expanded_key(Some("urn:adopted"), "Missing")
        );
    }

    #[test]
    fn campaign_imported_absent_namespace_types_win_over_chameleon_local_names() {
        for simple in [true, false] {
            let declaration = if simple {
                r#"<xs:simpleType name="string"><xs:restriction base="xs:integer"/></xs:simpleType>"#
            } else {
                r#"<xs:complexType name="string"/>"#
            };
            let xml = format!(
                r#"<xs:schema xmlns:xs="{XSD}">{declaration}<xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
            );
            let (mut ctx, _) = raw_attribute_ctx(&xml);
            ctx.doc_effective_ns[0] = Some("urn:adopted".into());
            let imported = Document::parse(StringEventReader::from_str(&format!(
                r#"<xs:schema xmlns:xs="{XSD}">{declaration}</xs:schema>"#
            )))
            .unwrap();
            let handle = imported
                .root()
                .as_node()
                .descendants()
                .find(|&node| {
                    node.local_name() == Some(if simple { "simpleType" } else { "complexType" })
                })
                .unwrap()
                .handle();
            ctx.docs.push(Box::new(imported));
            ctx.doc_effective_ns.push(None);
            let table = if simple {
                &mut ctx.simple_types_ns
            } else {
                &mut ctx.complex_types_ns
            };
            let absent_key = expanded_key(None, "string");
            let adopted = table.remove(&absent_key).unwrap();
            table.insert(expanded_key(Some("urn:adopted"), "string"), adopted);
            table.insert(absent_key.clone(), (1, handle));
            let at = NodeRef::new(ctx.doc(0), ctx.complex_types["T"].1);
            assert_eq!(type_reference_key(&ctx, at, "string"), absent_key);
        }
    }

    #[test]
    fn latest_partial_namespace_checks_do_not_treat_local_projections_as_complete() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="AllBase" mixed="true"><xs:all><xs:element name="a"/></xs:all></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:extension base="AllBase"><xs:sequence><xs:element name="b"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType><xs:complexType name="SimpleBase"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a" use="required"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="S"><xs:simpleContent><xs:restriction base="SimpleBase"/></xs:simpleContent></xs:complexType><xs:simpleType name="Atomic"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="U"><xs:simpleContent><xs:restriction base="Atomic"/></xs:simpleContent></xs:complexType><xs:element name="e"><xs:alternative test="'x' castable as SimpleBase" type="xs:string"/></xs:element><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.imports_present = true;
        ctx.namespaceless_import = true;
        ctx.options = ctx
            .options
            .with_version(crate::xsd::schema_options::SchemaVersion::Xsd11);
        for node in ctx.doc(0).root().descendants() {
            if is_xsd(node, "extension") && attr(node, "base").as_deref() == Some("AllBase") {
                check_extension_all_limited(node, &ctx);
                check_extension_mixed_consistency(node, &ctx);
            }
            if is_xsd(node, "restriction") && attr(node, "base").as_deref() == Some("Atomic") {
                check_restriction(node, &ctx, Some("simpleContent"));
            }
            if is_xsd(node, "element") {
                check_element_child_order(node, &ctx);
            }
        }
        parse_complex_type(
            NodeRef::new(ctx.doc(0), ctx.complex_types["S"].1),
            &ctx,
            &mut Vec::new(),
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_restriction_ur_base_and_atomic_depth_keep_their_distinct_diagnostics() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="D"><xs:simpleContent><xs:restriction base="xs:anyType"/></xs:simpleContent></xs:complexType><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "restriction"))
            .unwrap();
        check_restriction(node, &ctx, Some("simpleContent"));
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            &["simpleContent derivation base must have simple content".to_string()]
        );
        let mut xml = format!(
            r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType>"#
        );
        for i in 0..=MAX_COMPILE_DEPTH {
            let base = if i == MAX_COMPILE_DEPTH {
                "xs:string".into()
            } else {
                format!("C{}", i + 1)
            };
            xml.push_str(&format!(r#"<xs:complexType name="C{i}"><xs:simpleContent><xs:extension base="{base}"/></xs:simpleContent></xs:complexType>"#));
        }
        xml.push_str(r#"<xs:complexType name="D"><xs:simpleContent><xs:restriction base="C0"><xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType></xs:restriction></xs:simpleContent></xs:complexType></xs:schema>"#);
        let (ctx, _) = raw_attribute_ctx(&xml);
        let last = ctx.complex_types[format!("C{MAX_COMPILE_DEPTH}").as_str()];
        let mut cached =
            parse_complex_type(NodeRef::new(ctx.doc(last.0), last.1), &ctx, &mut Vec::new());
        cached.derivation = Some(Derivation {
            method: DerivationMethod::Extension,
            base: expanded_key(None, "C2").into(),
        });
        ctx.cache_complex_type(ctx.complex_types["C1"], &cached);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "restriction"))
            .unwrap();
        check_restriction(node, &ctx, Some("simpleContent"));
        assert!(!ctx.depth_exhausted.get());
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|e| e
                    == "a simpleContent list is not a valid restriction of an atomic base type")
        );
    }

    #[test]
    fn latest_particle_admission_still_requires_its_initial_expansion_unit() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:sequence><xs:any/></xs:sequence><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.options = ctx.options.with_max_component_expansions(0);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "any"))
            .unwrap();
        assert!(parse_particle(node, &ctx, &mut Vec::new(), 0).is_none());
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn latest_attribute_collection_stops_resource_failure_but_not_a_guarded_reference() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="a"/><xs:anyAttribute/></xs:complexType><xs:attributeGroup name="G"><xs:attributeGroup ref="G"/><xs:attribute name="b"/></xs:attributeGroup></xs:schema>"#,
        );
        ctx.options = ctx.options.with_max_component_expansions(1);
        let mut out = Vec::new();
        let mut wildcard = None;
        let node = NodeRef::new(ctx.doc(0), ctx.complex_types["T"].1);
        collect_attributes(node, &ctx, &mut Vec::new(), &mut out, &mut wildcard);
        assert!(ctx.resource_exhausted());
        assert!(wildcard.is_none());
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType><xs:attributeGroup name="G"><xs:attributeGroup ref="G"/><xs:attribute name="b"/></xs:attributeGroup></xs:schema>"#,
        );
        let node = NodeRef::new(ctx.doc(0), ctx.attribute_groups[&expanded_key(None, "G")].1);
        let mut out = Vec::new();
        collect_attributes_inner(
            node,
            &ctx,
            &mut vec![attribute_group_guard_key(&expanded_key(None, "G"))],
            &mut out,
            &mut None,
            true,
        );
        assert_eq!(
            out.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn latest_bare_simple_content_walk_keeps_exact_work_and_seen_path() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="A"><xs:simpleContent><xs:extension base="B"/></xs:simpleContent></xs:complexType><xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#;
        for (limit, expected, seen) in [(2, true, vec!["A", "B"]), (1, false, vec!["A"])] {
            let (mut ctx, _) = raw_attribute_ctx(xml);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let mut visited = Vec::new();
            assert_eq!(
                simple_content_base_is_bare_anysimpletype(&ctx, "A", &mut visited),
                expected
            );
            assert_eq!(visited, seen);
            assert_eq!(ctx.component_expansions.get(), limit);
        }
    }

    #[test]
    fn latest_model_group_parent_namespaces_and_mixed_holder_are_not_interchangeable() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:foreign"><xs:group name="G"><xs:all/></xs:group><f:sequence><xs:group ref="G"/><xs:all/></f:sequence><xs:complexType name="T"><xs:group ref="G"/><xs:attribute name="raw"/></xs:complexType><xs:complexType name="Base" mixed="true"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType><xs:complexType name="D"><xs:complexContent mixed="true"><xs:extension base="Base"><xs:sequence><xs:element name="b"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType><xs:complexType name="E"><xs:complexContent><xs:extension base="Base"><xs:assert test="true()"><xs:annotation/></xs:assert></xs:extension></xs:complexContent></xs:complexType></xs:schema>"#,
        );
        for node in ctx.doc(0).root().descendants() {
            if is_xsd(node, "group") && attr(node, "ref").is_some() {
                check_all_group_reference(node, &ctx);
            }
            if is_xsd(node, "all") {
                check_all_group_occurrence(node, &ctx);
            }
            if is_xsd(node, "extension") {
                check_extension_mixed_consistency(node, &ctx);
            }
        }
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_builtin_base_kind_and_bad_not_qname_keep_exact_diagnostics() {
        for (base, expected) in [
            ("xs:int", "a complexContent base must be a complex type"),
            ("xs:string", "a complexContent base must be a complex type"),
        ] {
            let xml = format!(
                r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="D"><xs:complexContent><xs:extension base="{base}"/></xs:complexContent></xs:complexType><xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
            );
            let (ctx, _) = raw_attribute_ctx(&xml);
            parse_complex_type(
                NodeRef::new(ctx.doc(0), ctx.complex_types["D"].1),
                &ctx,
                &mut Vec::new(),
            );
            assert_eq!(ctx.errors.borrow().as_slice(), &[expected.to_string()]);
        }
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="raw"/><xs:anyAttribute notQName="bad$prefix:name"/></xs:complexType></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "anyAttribute"))
            .unwrap();
        check_wildcard_not_qname(node, &ctx);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            &["notQName \"bad$prefix:name\" is not a valid QName".to_string()]
        );
    }

    #[test]
    fn latest_open_content_scan_reaches_documents_after_an_empty_document() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:defaultOpenContent/></xs:schema>"#)).unwrap();
        let ctx = super::super::test_support::empty_ctx(vec![Document::new().unwrap(), doc]);
        assert!(ctx.default_open_content_node(ctx.doc(0)).is_none());
        check_open_content_schema(&ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("must have an xs:any child"));
    }

    #[test]
    fn latest_restriction_attribute_copy_budget_is_fail_closed_at_the_last_unit() {
        let xml = format!(
            r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="Base"><xs:attribute name="a"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="Base"><xs:attribute name="b"/><xs:attribute name="c"/></xs:restriction></xs:complexContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&xml);
        let handle = ctx.complex_types["D"].1;
        parse_complex_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
            &ctx,
            &mut Vec::new(),
        );
        assert!(!ctx.resource_exhausted());
        let required = ctx.component_expansions.get();
        let (mut ctx, _) = raw_attribute_ctx(&xml);
        ctx.options = ctx.options.with_max_component_expansions(required - 1);
        let handle = ctx.complex_types["D"].1;
        parse_complex_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
            &ctx,
            &mut Vec::new(),
        );
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn latest_user_int_base_inherits_mixed_and_is_not_a_builtin_datatype() {
        let xml = format!(
            r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="int" mixed="true"/><xs:complexType name="D"><xs:complexContent><xs:extension base="int"/></xs:complexContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&xml);
        let handle = ctx.complex_types["D"].1;
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
            &ctx,
            &mut Vec::new(),
        );
        assert!(result.mixed);
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_simple_content_extension_keeps_duplicate_declarations_for_diagnosis() {
        let xml = format!(
            r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a" type="xs:string"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="D"><xs:simpleContent><xs:extension base="Base"><xs:attribute name="a" type="xs:int"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&xml);
        let handle = ctx.complex_types["D"].1;
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
            &ctx,
            &mut Vec::new(),
        );
        assert_eq!(result.attributes.len(), 2);
    }

    #[test]
    fn latest_assertion_collection_never_admits_a_holder_without_its_work_charge() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="S"><xs:assert test="true()"/></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.options = ctx.options.with_max_component_expansions(0);
        let handle = ctx.complex_types["S"].1;
        assert!(
            collect_ct_assertions(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
                &[]
            )
            .is_empty()
        );
        assert!(ctx.resource_exhausted());
    }

    #[test]
    fn latest_lexical_and_expanded_ur_types_and_builtin_ancestry_stay_distinct() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="Small"><xs:restriction base="xs:int"/></xs:simpleType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        for name in ["anyType", "anySimpleType", "xs:anyType", "xs:anySimpleType"] {
            assert!(element_restriction_type_ok(&ctx, "Unknown", name, 0));
        }
        for local in ["anyType", "anySimpleType"] {
            assert!(element_restriction_type_ok(
                &ctx,
                "Unknown",
                &expanded_key(Some(XSD), local),
                0
            ));
            assert!(!element_restriction_type_ok(
                &ctx,
                "Unknown",
                &expanded_key(Some("urn:user"), local),
                0
            ));
        }
        assert!(alt_type_derives_from(&ctx, "Small", "decimal"));
        assert!(!alt_type_derives_from(&ctx, "Small", "string"));
    }

    #[test]
    fn latest_inline_alternatives_do_not_confuse_user_and_xsd_ur_type_names() {
        for (declared, invalid) in [
            ("xs:anyType", false),
            ("xs:anySimpleType", false),
            ("u:anyType", true),
            ("u:anySimpleType", true),
        ] {
            let xml = format!(
                r#"<xs:schema xmlns:xs="{XSD}" xmlns:u="urn:user" targetNamespace="urn:user"><xs:complexType name="anyType"/><xs:complexType name="anySimpleType"/><xs:element name="e" type="{declared}"><xs:alternative><xs:complexType/></xs:alternative></xs:element><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
            );
            let (mut ctx, _) = raw_attribute_ctx(&xml);
            ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd11);
            let node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "element"))
                .unwrap();
            let alternatives: Vec<_> = xsd_children(node)
                .filter(|&child| is_xsd(child, "alternative"))
                .collect();
            check_type_alternative_derivation(node, &alternatives, &ctx);
            assert_eq!(
                ctx.errors.borrow().len(),
                usize::from(invalid),
                "{declared}"
            );
            if invalid {
                assert!(
                    ctx.errors.borrow()[0]
                        .starts_with("xs:alternative inline type is not validly derived")
                );
            }
        }
    }

    #[test]
    fn latest_simple_content_flags_and_final_vectors_survive_the_parser_exit() {
        let xml = format!(
            r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="S" mixed="true" abstract="true"><xs:simpleContent><xs:extension base="xs:int"><xs:attribute name="a"/><xs:attribute name="b"/><xs:attribute name="c"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&xml);
        let handle = ctx.complex_types["S"].1;
        let result = parse_complex_type(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
            &ctx,
            &mut Vec::new(),
        );
        assert!(result.mixed);
        assert!(result.is_abstract);
        assert_eq!(result.attributes.len(), 3);
        assert_eq!(result.attributes.capacity(), 3);
        let Content::Simple(SimpleRef::Inline(value)) = result.content else {
            panic!("expected simple content")
        };
        assert_eq!(value.atomic_base(), Some(BuiltIn::Int));
    }

    #[test]
    fn latest_atomic_simple_content_walk_crosses_the_exact_depth_edge() {
        for (depth, admitted) in [(MAX_COMPILE_DEPTH - 1, true), (MAX_COMPILE_DEPTH, false)] {
            let (ctx, _) = raw_attribute_ctx(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="C0"><xs:simpleContent><xs:extension base="C1"/></xs:simpleContent></xs:complexType><xs:complexType name="C1"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
            );
            assert_eq!(
                simple_content_base_is_atomic(&ctx, "C0", depth as u32),
                admitted
            );
            assert_eq!(ctx.depth_exhausted.get(), !admitted);
            assert_eq!(ctx.component_expansions.get(), if admitted { 2 } else { 1 });
        }
    }

    #[test]
    fn latest_all_extension_pair_matrix_has_no_extra_diagnostics() {
        let content = [
            "",
            r#"<xs:sequence><xs:element name="a"/></xs:sequence>"#,
            r#"<xs:all><xs:element name="a"/></xs:all>"#,
        ];
        for (base, extra, invalid10, invalid11) in [
            (0, 0, false, false),
            (0, 1, false, false),
            (0, 2, false, false),
            (1, 0, false, false),
            (1, 1, false, false),
            (1, 2, true, true),
            (2, 0, false, false),
            (2, 1, true, true),
            (2, 2, true, false),
        ] {
            for (version, invalid) in [
                (crate::xsd::SchemaVersion::Xsd10, invalid10),
                (crate::xsd::SchemaVersion::Xsd11, invalid11),
            ] {
                let xml = format!(
                    r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="Base">{}</xs:complexType><xs:complexType name="D"><xs:complexContent><xs:extension base="Base">{}</xs:extension></xs:complexContent></xs:complexType><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
                    content[base], content[extra]
                );
                let (mut ctx, _) = raw_attribute_ctx(&xml);
                ctx.options = ctx.options.with_version(version);
                let handle = ctx
                    .doc(0)
                    .root()
                    .descendants()
                    .find(|&node| is_xsd(node, "extension"))
                    .unwrap()
                    .handle();
                check_extension_all_limited(
                    NodeRef::new(ctx.doc(0) as &dyn Navigator, handle),
                    &ctx,
                );
                let expected = if invalid {
                    vec!["an extension may not combine an xs:all group with other content (cos-all-limited)".to_string()]
                } else {
                    vec![]
                };
                assert_eq!(*ctx.errors.borrow(), expected, "{base}/{extra}/{version:?}");
            }
        }
    }

    #[test]
    fn mutation_same_namespace_restriction_attributes_match_by_name() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        let base = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(WildcardNs::Any, ProcessContents::Skip)),
            vec![
                named_attribute_decl("a", None, "xs:int"),
                named_attribute_decl("b", None, "xs:string"),
            ],
            DerivationSet::default(),
        );
        for (ty, invalid) in [("xs:string", false), ("xs:int", true)] {
            ctx.errors.borrow_mut().clear();
            check_complex_restriction(
                &base,
                "missing",
                &Content::Empty,
                false,
                &[named_attribute_decl("b", None, ty)],
                None,
                &ctx,
            );
            let errors = ctx.errors.borrow();
            assert_eq!(errors.len(), usize::from(invalid), "{ty}: {errors:?}");
            if invalid {
                assert!(errors[0].contains(r#"changes attribute "b" to a type not derived"#));
            }
        }
    }

    #[test]
    fn mutation_local_group_content_checks_require_an_actual_reference() {
        for local in ["group", "attributeGroup"] {
            for reference in ["", r#" ref="G""#] {
                let child = if local == "group" {
                    "sequence"
                } else {
                    "attribute"
                };
                let source = format!(
                    r#"<xs:schema xmlns:xs="{XSD}"><xs:complexType name="Holder"><xs:attribute name="raw"/><xs:{local}{reference}><xs:{child}/></xs:{local}></xs:complexType></xs:schema>"#
                );
                let (ctx, _) = raw_attribute_ctx(&source);
                let root = ctx.doc(0).document_element_handle().unwrap();
                let handle = ctx
                    .doc(0)
                    .cursor_descendants(root)
                    .find(|&handle| is_xsd(NodeRef::new(ctx.doc(0), handle), local))
                    .unwrap();
                check_group_or_attribute_group(
                    NodeRef::new(ctx.doc(0), handle),
                    &ctx,
                    local,
                    false,
                );
                let errors = ctx.errors.borrow();
                assert_eq!(
                    errors.len(),
                    usize::from(!reference.is_empty()),
                    "{local}{reference}: {errors:?}"
                );
                if !reference.is_empty() {
                    assert_eq!(
                        errors[0],
                        format!("an xs:{local} reference may only contain an annotation")
                    );
                }
            }
        }
    }

    #[test]
    fn mutation_attribute_restrictions_preserve_exclusions_and_all_type_checks() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        let mut excluded = attribute_wildcard(WildcardNs::Any, ProcessContents::Skip);
        excluded.not_qnames.push(NotQName::DefinedSibling);
        let base = restriction_type(
            Content::Empty,
            Some(excluded.clone()),
            Vec::new(),
            DerivationSet::default(),
        );
        check_complex_restriction(
            &base,
            "missing",
            &Content::Empty,
            false,
            &[],
            Some(&excluded),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        let allowed = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(WildcardNs::Any, ProcessContents::Skip)),
            vec![raw_attribute_decl("a", None)],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &allowed,
            "missing",
            &Content::Empty,
            false,
            &[raw_attribute_decl("b", None)],
            None,
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        let denied = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(
                WildcardNs::List(vec![Some("urn:allowed".into())]),
                ProcessContents::Skip,
            )),
            vec![raw_attribute_decl("a", None)],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &denied,
            "missing",
            &Content::Empty,
            false,
            &[raw_attribute_decl("b", None)],
            None,
            &ctx,
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains(r#"adds attribute "b" not permitted"#)),
            "{:?}",
            ctx.errors.borrow()
        );
        ctx.errors.borrow_mut().clear();
        let typed = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(WildcardNs::Any, ProcessContents::Skip)),
            vec![named_attribute_decl("a", None, "xs:string")],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &typed,
            "missing",
            &Content::Empty,
            false,
            &[
                raw_attribute_decl("first", None),
                named_attribute_decl("a", None, "xs:int"),
            ],
            None,
            &ctx,
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains(r#"changes attribute "a" to a type not derived"#)),
            "{:?}",
            ctx.errors.borrow()
        );
    }

    #[test]
    fn mutation_named_group_content_and_all_references_respect_schema_versions() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        <xs:group name="G"><xs:all><xs:element name="a"/></xs:all></xs:group>
        <xs:complexType name="T"><xs:all><xs:group ref="G"/></xs:all></xs:complexType></xs:schema>"#;
        for version in [
            crate::xsd::SchemaVersion::Xsd10,
            crate::xsd::SchemaVersion::Xsd11,
        ] {
            let (mut ctx, _) = raw_attribute_ctx(source);
            ctx.options = ctx.options.with_version(version);
            let root = ctx.doc(0).document_element_handle().unwrap();
            let named = xsd_children(NodeRef::new(ctx.doc(0), root))
                .find(|&node| is_xsd(node, "group"))
                .unwrap();
            check_group_or_attribute_group(named, &ctx, "group", true);
            assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
            let all = ctx
                .doc(0)
                .cursor_descendants(root)
                .find(|&handle| {
                    let node = NodeRef::new(ctx.doc(0), handle);
                    is_xsd(node, "all") && xsd_children(node).any(|child| is_xsd(child, "group"))
                })
                .unwrap();
            check_compositor(NodeRef::new(ctx.doc(0), all), &ctx, "all");
            assert_eq!(
                ctx.errors
                    .borrow()
                    .iter()
                    .any(|error| error.contains("xs:all may only contain element particles")),
                version == crate::xsd::SchemaVersion::Xsd10,
                "{:?}",
                ctx.errors.borrow()
            );
        }
    }

    #[test]
    fn mutation_attribute_admission_counts_collection_and_each_declaration() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="a"/></xs:complexType></xs:schema>"#;
        for limit in [0, 1, 2] {
            let (mut ctx, handle) = raw_attribute_ctx(source);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            ctx.component_expansions.set(0);
            let attribute = parse_attribute(NodeRef::new(ctx.doc(0), handle), &ctx);
            assert_eq!(attribute.is_some(), limit >= 1);
            assert_eq!(ctx.resource_exhausted(), limit == 0);
            assert_eq!(ctx.component_expansions.get(), usize::from(limit >= 1));

            let (mut ctx, handle) = raw_attribute_ctx(source);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            ctx.component_expansions.set(0);
            let holder = NodeRef::new(ctx.doc(0), handle).parent().unwrap();
            let mut attributes = Vec::new();
            let mut wildcard = None;
            collect_attributes_inner(
                holder,
                &ctx,
                &mut Vec::new(),
                &mut attributes,
                &mut wildcard,
                false,
            );
            assert_eq!(attributes.len(), usize::from(limit >= 2));
            assert_eq!(ctx.resource_exhausted(), limit < 2);
            assert!(wildcard.is_none());
            if let Some(attribute) = attributes.first() {
                assert_eq!(attribute.name, "a");
            }
        }
    }

    #[test]
    fn mutation_extension_empty_content_and_simple_mixed_exemptions_are_distinct() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="a"/></xs:complexType></xs:schema>"#,
        );
        let simple = Content::Simple(SimpleRef::Inline(Rc::new(SimpleType::atomic(
            BuiltIn::String,
        ))));
        let all = Content::Elements(Group {
            compositor: Compositor::All,
            particles: vec![Particle {
                term: Term::Any(attribute_wildcard(WildcardNs::Any, ProcessContents::Skip)),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        for (base_content, derived, mixed) in [
            (simple.clone(), Content::Empty, false),
            (simple, Content::Empty, true),
            (Content::Empty, all.clone(), false),
            (Content::Empty, all, true),
        ] {
            ctx.errors.borrow_mut().clear();
            let base = restriction_type(base_content, None, Vec::new(), DerivationSet::default());
            check_extension_content(&ctx, "missing", &base, &derived, mixed);
            assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        }
    }

    #[test]
    fn mutation_content_parsers_preserve_the_enclosing_mixed_flag() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:complexType name="Holder"><xs:attribute name="a"/></xs:complexType>
            <xs:complexType name="C" mixed="true"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType>
            <xs:complexType name="S" mixed="true"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
            </xs:schema>"#,
        );
        let root = ctx.doc(0).document_element_handle().unwrap();
        let cc = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| ctx.doc(0).local_name(node) == Some("complexContent"))
            .unwrap();
        let complex = parse_complex_content(
            NodeRef::new(ctx.doc(0), cc),
            &ctx,
            &mut Vec::new(),
            true,
            false,
            DerivationSet::default(),
        );
        assert!(complex.mixed);
        let simple = parse_simple_content(
            raw_simple_content(&ctx, "S"),
            &ctx,
            &mut Vec::new(),
            true,
            false,
            DerivationSet::default(),
        );
        assert!(simple.mixed);
        assert!(matches!(simple.content, Content::Simple(_)));
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn mutation_alternative_derivation_keeps_expanded_names_and_ur_types_distinct() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="a"/></xs:complexType></xs:schema>"#,
        );
        let xsd_key = |local| expanded_key(Some(XSD), local);
        let user_key = |local| expanded_key(Some("urn:user"), local);
        assert!(alt_type_derives_from(&ctx, &xsd_key("error"), "Unknown"));
        assert!(alt_type_derives_from(&ctx, "Unknown", &xsd_key("anyType")));
        assert!(alt_type_derives_from(
            &ctx,
            "Unknown",
            &xsd_key("anySimpleType")
        ));
        assert!(alt_type_derives_from(
            &ctx,
            &xsd_key("int"),
            &xsd_key("decimal")
        ));
        assert!(!alt_type_derives_from(
            &ctx,
            &xsd_key("string"),
            &xsd_key("int")
        ));
        for local in ["error", "anyType", "anySimpleType"] {
            assert!(!alt_type_derives_from(
                &ctx,
                &user_key(local),
                &xsd_key("string")
            ));
            assert!(!alt_type_derives_from(
                &ctx,
                &xsd_key("int"),
                &user_key(local)
            ));
        }
    }

    fn compile_schema(body: &str) -> Result<Schema, String> {
        compile(
            &format!(r#"<xs:schema xmlns:xs="{XSD}">{body}</xs:schema>"#),
            &|_| None,
        )
    }

    #[test]
    fn complex_type_content_constraints_report_each_invalid_shape() {
        let cases = [
            (
                r#"<xs:complexType name="T"><xs:simpleContent/><xs:sequence/></xs:complexType>"#,
                "simpleContent/complexContent must have no other content",
            ),
            (
                r#"<xs:complexType name="T"><xs:sequence/><xs:choice/></xs:complexType>"#,
                "at most one model group",
            ),
            (
                r#"<xs:complexType name="T"><xs:anyAttribute/><xs:attribute name="a"/></xs:complexType>"#,
                "anyAttribute must follow all attributes",
            ),
            (
                r#"<xs:complexType name="T"><xs:attribute name="a"/><xs:sequence/></xs:complexType>"#,
                "model group must precede its attributes",
            ),
        ];

        for (body, expected) in cases {
            let error = compile_schema(body).expect_err(body);
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn complex_type_content_reports_duplicate_derived_and_any_attribute_children() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T">
            <xs:simpleContent/><xs:complexContent/>
            <xs:anyAttribute/><xs:anyAttribute/>
          </xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let ty = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_complex_type_content(ty, &ctx);
        let errors = ctx.errors.borrow().join("\n");
        assert!(
            errors.contains("xs:complexType may have at most one simpleContent/complexContent")
        );
        assert!(errors.contains("xs:complexType may have at most one anyAttribute"));
    }

    #[test]
    fn simple_content_restriction_rejects_simple_bases_and_atomic_list_restrictions() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="T"><xs:simpleContent>
            <xs:restriction base="Base"><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:restriction>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let restriction = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("restriction"))
            .unwrap();
        check_restriction(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, restriction),
            &ctx,
            Some("simpleContent"),
        );
        let errors = ctx.errors.borrow().join("\n");
        assert!(simple_content_base_is_atomic(&ctx, "Base", 0));
        assert!(
            errors.contains("simpleContent list is not a valid restriction of an atomic base type")
        );

        let builtin_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:simpleContent><xs:restriction base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(builtin_base);
        let restriction = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("restriction"))
            .unwrap();
        check_restriction(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, restriction),
            &ctx,
            Some("simpleContent"),
        );
        assert!(
            ctx.errors.borrow().iter().any(
                |error| error.contains("simpleContent restriction base must be a complex type")
            )
        );

        let mut chain = String::new();
        for index in 0..32 {
            chain.push_str(&format!(
                r#"<xs:complexType name="C{index}"><xs:simpleContent><xs:extension base="C{}"/></xs:simpleContent></xs:complexType>"#,
                index + 1
            ));
        }
        chain.push_str(r#"<xs:complexType name="C32"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#);
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{chain}
              <xs:complexType name="Restricted"><xs:simpleContent><xs:restriction base="C0"><xs:simpleType><xs:list itemType="xs:string"/></xs:simpleType></xs:restriction></xs:simpleContent></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&schema);
        assert!(simple_content_base_is_atomic(&ctx, "C0", 0));
        assert!(simple_content_base_is_atomic(&ctx, "C0", 1));
        assert!(!ctx.depth_exhausted.get());
        let restriction = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("restriction"))
            .unwrap();
        check_restriction(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, restriction),
            &ctx,
            Some("simpleContent"),
        );
        assert!(ctx.errors.borrow().iter().any(|error| {
            error.contains("simpleContent list is not a valid restriction of an atomic base type")
        }));
    }

    #[test]
    fn complex_type_content_treats_each_attribute_form_as_derived_content() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Any"><xs:simpleContent/><xs:anyAttribute/></xs:complexType>
          <xs:complexType name="Attribute"><xs:complexContent/><xs:attribute name="a"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let types: Vec<_> = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .collect();
        for ty in &types[..2] {
            check_complex_type_content(*ty, &ctx);
        }
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error.contains("must have no other content"))
                .count(),
            2
        );
    }

    #[test]
    fn content_container_selects_complex_content_derivations_in_order() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Plain"><xs:sequence/></xs:complexType>
              <xs:complexType name="Restricted"><xs:complexContent><xs:restriction base="xs:anyType"/></xs:complexContent></xs:complexType>
              <xs:complexType name="Extended"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType>
              <xs:complexType name="Malformed"><xs:complexContent/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let types: Vec<_> = xsd_children(NodeRef::new(&doc as &dyn Navigator, root)).collect();
        assert_eq!(content_container(types[0]), types[0]);
        assert_eq!(
            content_container(types[1]),
            xsd_children(xsd_children(types[1]).next().unwrap())
                .next()
                .unwrap()
        );
        assert_eq!(
            content_container(types[2]),
            xsd_children(xsd_children(types[2]).next().unwrap())
                .next()
                .unwrap()
        );
        assert_eq!(content_container(types[3]), types[3]);
    }

    #[test]
    fn extension_all_limited_checks_content_pairs_versions_and_known_bases() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:all><xs:element name="a"/></xs:all></xs:complexType>
          <xs:complexType name="BaseSequence"><xs:sequence><xs:element name="s"/></xs:sequence></xs:complexType>
          <xs:complexType name="AllThenSequence"><xs:complexContent><xs:extension base="Base"><xs:sequence><xs:element name="d1"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="SequenceThenAll"><xs:complexContent><xs:extension base="BaseSequence"><xs:all><xs:element name="d2"/></xs:all></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="AllThenAll"><xs:complexContent><xs:extension base="Base"><xs:all><xs:element name="d3"/></xs:all></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="UnknownBase"><xs:complexContent><xs:extension base="missing:Base"><xs:all><xs:element name="d4"/></xs:all></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let extensions: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("extension"))
            .collect();
        check_extension_all_limited(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extensions[0]),
            &ctx,
        );
        check_extension_all_limited(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extensions[1]),
            &ctx,
        );
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error.contains("cos-all-limited"))
                .count(),
            2
        );
        ctx.errors.borrow_mut().clear();
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        check_extension_all_limited(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extensions[2]),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty());
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        check_extension_all_limited(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extensions[3]),
            &ctx,
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("cos-all-limited"))
        );
    }

    #[test]
    fn model_group_nonempty_treats_references_and_particles_distinctly() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Reference"><xs:group ref="g"/></xs:complexType>
              <xs:complexType name="Empty"><xs:sequence/></xs:complexType>
              <xs:complexType name="Particle"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let types: Vec<_> = xsd_children(NodeRef::new(&doc as &dyn Navigator, root)).collect();
        assert!(model_group_nonempty(types[0]));
        assert!(!model_group_nonempty(types[1]));
        assert!(model_group_nonempty(types[2]));
    }

    #[test]
    fn model_group_is_all_handles_direct_and_referenced_groups() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="AllGroup"><xs:annotation/><xs:all><xs:element name="a"/></xs:all></xs:group>
          <xs:group name="SequenceGroup"><xs:sequence><xs:element name="s"/></xs:sequence></xs:group>
          <xs:complexType name="Direct"><xs:all><xs:element name="d"/></xs:all></xs:complexType>
          <xs:complexType name="RefAll"><xs:group ref="AllGroup"/></xs:complexType>
          <xs:complexType name="RefSequence"><xs:group ref="SequenceGroup"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        for (name, expected) in [("Direct", true), ("RefAll", true), ("RefSequence", false)] {
            let &(idx, node) = ctx.complex_types.get(name).unwrap();
            assert_eq!(
                model_group_is_all(NodeRef::new(ctx.doc(idx) as &dyn Navigator, node), &ctx),
                expected
            );
        }
    }

    #[test]
    fn extension_mixed_consistency_requires_mixed_only_for_nonempty_extensions() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base" mixed="true"/>
          <xs:complexType name="Empty"><xs:complexContent><xs:extension base="Base"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Filled"><xs:complexContent><xs:extension base="Base"><xs:sequence><xs:element name="e"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Mixed" mixed="true"><xs:complexContent><xs:extension base="Base"><xs:sequence><xs:element name="m"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        for extension in ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("extension"))
        {
            check_extension_mixed_consistency(
                NodeRef::new(ctx.doc(0) as &dyn Navigator, extension),
                &ctx,
            );
        }
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error
                    .contains("an extension of a mixed base type must itself be mixed"))
                .count(),
            1
        );
    }

    #[test]
    fn complex_type_is_mixed_uses_only_type_or_complex_content_attributes() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Own" mixed="true"/>
              <xs:complexType name="Content"><xs:complexContent mixed="true"/></xs:complexType>
              <xs:complexType name="Plain"><xs:complexContent/></xs:complexType>
              <xs:complexType name="Unrelated"><xs:sequence mixed="true"/></xs:complexType>
              <xs:complexType name="Annotated"><xs:annotation/><xs:complexContent mixed="true"/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let types: Vec<_> = xsd_children(NodeRef::new(&doc as &dyn Navigator, root)).collect();
        assert!(complex_type_is_mixed(types[0]));
        assert!(complex_type_is_mixed(types[1]));
        assert!(!complex_type_is_mixed(types[2]));
        assert!(!complex_type_is_mixed(types[3]));
        assert!(complex_type_is_mixed(types[4]));
    }

    #[test]
    fn wildcard_other_allows_only_non_target_present_namespaces() {
        assert!(wildcard_ns_allows(
            Some("##other"),
            None,
            Some("urn:other"),
            Some("urn:target"),
        ));
        assert!(!wildcard_ns_allows(
            Some("##other"),
            None,
            Some("urn:target"),
            Some("urn:target"),
        ));
        assert!(!wildcard_ns_allows(
            Some("##other"),
            None,
            None,
            Some("urn:target"),
        ));
        assert!(!wildcard_ns_allows(
            None,
            Some("urn:blocked urn:also-blocked"),
            Some("urn:blocked"),
            Some("urn:target"),
        ));
    }

    #[test]
    fn wildcard_namespace_reports_xsd10_additions_and_mutually_exclusive_attributes() {
        let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence>
            <xs:any namespace="##any" notNamespace="urn:blocked" notQName="a"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_namespace(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "'notQName' on a wildcard requires XSD 1.1",
            "'notNamespace' on a wildcard requires XSD 1.1",
            "a wildcard may not have both 'namespace' and 'notNamespace'",
        ] {
            assert!(errors.contains(expected), "{errors}");
        }

        let invalid_tokens = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence><xs:any namespace="##targetNamespace ##bogus"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (ctx, _) = raw_attribute_ctx(invalid_tokens);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_namespace(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("invalid wildcard namespace"))
        );
    }

    #[test]
    fn wildcard_not_qname_reports_each_invalid_token_independently() {
        let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
          <xs:complexType name="T"><xs:sequence>
            <xs:any namespace="##local" notQName="bad:name:extra missing:name p:name"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (ctx, _) = raw_attribute_ctx(schema);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_not_qname(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "notQName \"bad:name:extra\" is not a valid QName",
            "notQName \"missing:name\" uses an undeclared prefix",
            "notQName \"p:name\" is not in a namespace the wildcard permits",
        ] {
            assert!(errors.contains(expected), "{errors}");
        }
        assert_eq!(errors.lines().count(), 3);

        let not_namespace = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence><xs:any notNamespace="##local" notQName="missing:name"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (ctx, _) = raw_attribute_ctx(not_namespace);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_not_qname(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);

        let defined_then_invalid = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence><xs:any notQName="##defined bad:name:extra"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (ctx, _) = raw_attribute_ctx(defined_then_invalid);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_not_qname(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("not a valid QName"))
        );

        let excluded_namespace = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
          <xs:complexType name="T"><xs:sequence><xs:any notNamespace="urn:p" notQName="p:name"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(excluded_namespace);
        let wildcard = ctx
            .doc(0)
            .cursor_descendants(ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        check_wildcard_not_qname(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("not in a namespace the wildcard permits"))
        );
    }

    #[test]
    fn open_content_schema_reports_order_child_and_occurrence_violations() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"/>
          <xs:defaultOpenContent><xs:any/></xs:defaultOpenContent>
          <xs:openContent mode="suffix"/>
          <xs:openContent mode="none"><xs:any/></xs:openContent>
          <xs:openContent><xs:any minOccurs="0"/></xs:openContent>
          <xs:openContent><xs:any maxOccurs="2"/></xs:openContent>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        check_open_content_schema(&ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "xs:defaultOpenContent must appear before any component declaration",
            "xs:openContent whose mode is not 'none' must have an xs:any child",
            "xs:openContent with mode='none' must not have an xs:any child",
            "the xs:any of an xs:openContent may not have minOccurs/maxOccurs",
        ] {
            assert!(errors.contains(expected), "{errors}");
        }
        assert_eq!(
            errors
                .matches("the xs:any of an xs:openContent may not have minOccurs/maxOccurs")
                .count(),
            2
        );
    }

    #[test]
    fn parse_open_content_inner_preserves_none_and_suffix_modes() {
        let none = Document::parse(StringEventReader::from_str(r#"<xs:openContent xmlns:xs="http://www.w3.org/2001/XMLSchema" mode="none"><xs:any/></xs:openContent>"#))
        .unwrap();
        assert!(
            parse_open_content_inner(
                NodeRef::new(
                    &none as &dyn Navigator,
                    none.document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap()
                ),
                Some("urn:target"),
            )
            .is_none()
        );

        let suffix = Document::parse(StringEventReader::from_str(r###"<xs:openContent xmlns:xs="http://www.w3.org/2001/XMLSchema" mode="suffix"><xs:any namespace="##other"/></xs:openContent>"###))
        .unwrap();
        assert!(matches!(
            parse_open_content_inner(
                NodeRef::new(
                    &suffix as &dyn Navigator,
                    suffix
                        .document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap()
                ),
                Some("urn:target"),
            ),
            Some(OpenContent {
                mode: OpenContentMode::Suffix,
                ..
            })
        ));
    }

    #[test]
    fn all_group_constraints_keep_element_and_occurrence_checks_distinct() {
        let cases = [
            (
                r#"<xs:complexType name="T"><xs:all><xs:element name="a"/><xs:element name="a"/></xs:all></xs:complexType>"#,
                "duplicate element",
            ),
            (
                r#"<xs:complexType name="T"><xs:all minOccurs="2"><xs:element name="a"/></xs:all></xs:complexType>"#,
                "minOccurs 0 or 1",
            ),
            (
                r#"<xs:complexType name="T"><xs:all maxOccurs="2"><xs:element name="a"/></xs:all></xs:complexType>"#,
                "maxOccurs 1",
            ),
            (
                r#"<xs:complexType name="T"><xs:all><xs:sequence/></xs:all></xs:complexType>"#,
                "may only contain element particles",
            ),
        ];

        for (body, expected) in cases {
            let error = compile_schema(body).expect_err(body);
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn default_attributes_apply_unless_a_complex_type_opts_out() {
        let schema = compile(
            &format!(
                r#"<xs:schema xmlns:xs="{XSD}" defaultAttributes="shared">
               <xs:attributeGroup name="shared"><xs:attribute name="flag"/></xs:attributeGroup>
               <xs:complexType name="Keeps"/>
               <xs:complexType name="Skips" defaultAttributesApply="false"/>
               <xs:element name="root" type="Keeps"/>
               </xs:schema>"#
            ),
            &|_| None,
        )
        .expect("schema compiles");

        let keeps = schema.complex_types.get("Keeps").expect("Keeps exists");
        let skips = schema.complex_types.get("Skips").expect("Skips exists");
        assert!(
            keeps
                .attributes
                .iter()
                .any(|attribute| attribute.name == "flag")
        );
        assert!(
            !skips
                .attributes
                .iter()
                .any(|attribute| attribute.name == "flag")
        );
    }

    #[test]
    fn parsed_attribute_uses_preserve_required_prohibited_and_value_constraints() {
        let schema = compile_schema(
            r#"<xs:complexType name="T">
                 <xs:attribute name="required" use="required"/>
                 <xs:attribute name="blocked" use="prohibited"/>
                 <xs:attribute name="fixed" fixed="locked"/>
                 <xs:attribute name="defaulted" default="fallback"/>
                 <xs:attribute name="inherited" inheritable="true"/>
               </xs:complexType>"#,
        )
        .expect("schema compiles");
        let attributes = &schema.complex_types.get("T").expect("T exists").attributes;
        let attribute = |name: &str| {
            attributes
                .iter()
                .find(|attribute| attribute.name == name)
                .unwrap()
        };

        assert!(attribute("required").required);
        assert!(attribute("blocked").prohibited);
        assert_eq!(attribute("fixed").fixed.as_deref(), Some("locked"));
        assert_eq!(attribute("defaulted").default.as_deref(), Some("fallback"));
        assert!(attribute("inherited").inheritable);
    }

    #[test]
    fn group_references_and_wildcard_choices_preserve_their_distinct_model_rules() {
        let schema = compile_schema(
            r#"<xs:group name="pair"><xs:sequence><xs:element name="a"/><xs:element name="b"/></xs:sequence></xs:group>
               <xs:complexType name="UsesGroup"><xs:group ref="pair"/></xs:complexType>"#,
        )
        .expect("group reference compiles");
        let content = &schema
            .complex_types
            .get("UsesGroup")
            .expect("UsesGroup exists")
            .content;
        assert!(matches!(content, Content::Elements(group) if group.particles.len() == 2));

        let error = compile_schema(
            r###"<xs:complexType name="Ambiguous"><xs:choice>
                 <xs:any namespace="##any"/><xs:any namespace="##any"/>
               </xs:choice></xs:complexType>"###,
        )
        .expect_err("overlapping wildcard choice must be rejected");
        assert!(error.contains("overlapping wildcard branches"), "{error}");
    }

    #[test]
    fn allowed_attribute_tables_cover_every_supported_schema_component() {
        let components = [
            "schema",
            "element",
            "attribute",
            "complexType",
            "simpleType",
            "complexContent",
            "simpleContent",
            "annotation",
            "restriction",
            "extension",
            "sequence",
            "choice",
            "all",
            "group",
            "attributeGroup",
            "key",
            "unique",
            "any",
            "anyAttribute",
            "enumeration",
            "pattern",
            "length",
            "minLength",
            "maxLength",
            "minInclusive",
            "maxInclusive",
            "minExclusive",
            "maxExclusive",
            "totalDigits",
            "fractionDigits",
            "whiteSpace",
            "explicitTimezone",
            "list",
            "union",
            "keyref",
            "selector",
            "field",
            "notation",
            "include",
            "redefine",
            "override",
            "import",
            "documentation",
            "appinfo",
            "assert",
            "assertion",
            "alternative",
            "openContent",
            "defaultOpenContent",
        ];

        for component in components {
            assert!(
                allowed_attributes(component).is_some(),
                "missing table for {component}"
            );
        }
        assert_eq!(
            allowed_attributes("attribute"),
            Some(
                &[
                    "id",
                    "name",
                    "ref",
                    "type",
                    "use",
                    "default",
                    "fixed",
                    "form",
                    "targetNamespace",
                    "inheritable"
                ][..]
            )
        );
        assert_eq!(allowed_attributes("unknown"), None);
    }

    #[test]
    fn sequence_boundary_upa_rejects_only_flexible_overlapping_particles() {
        let flexible_overlap = r###"<xs:complexType name="T"><xs:sequence>
                   <xs:any namespace="##any" minOccurs="0" maxOccurs="unbounded"/>
                   <xs:element name="tail"/>
                 </xs:sequence></xs:complexType>"###;
        compile_schema(flexible_overlap)
            .expect("XSD 1.1 resolves an any/element overlap in favor of the element");
        let ambiguous = compile_with_options(
            &format!(r#"<xs:schema xmlns:xs="{XSD}">{flexible_overlap}</xs:schema>"#),
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10),
        )
        .expect_err("XSD 1.0 must reject a repeatable wildcard before an element");
        assert!(
            ambiguous.contains("repeatable particle is ambiguous"),
            "{ambiguous}"
        );

        compile_schema(
            r###"<xs:complexType name="T"><xs:sequence>
                   <xs:any namespace="##any"/>
                   <xs:element name="tail"/>
                 </xs:sequence></xs:complexType>"###,
        )
        .expect("a fixed wildcard count leaves no allocation choice");
    }

    #[test]
    fn sequence_boundary_ambiguity_handles_wildcards_and_element_form_defaults() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:target" elementFormDefault="qualified">
          <xs:sequence><xs:any/><xs:any/></xs:sequence>
          <xs:sequence><xs:element name="e"/><xs:element name="e" form="unqualified"/></xs:sequence>
          <xs:sequence><xs:element name="f" form="unqualified"/><xs:element name="f"/></xs:sequence>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let sequences: Vec<_> = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .filter(|&node| node.local_name() == Some("sequence"))
            .collect();
        let wildcards: Vec<_> = xsd_children(sequences[0]).collect();
        assert!(sequence_boundary_ambiguous(
            wildcards[0],
            wildcards[1],
            &ctx,
            false,
        ));
        let elements: Vec<_> = xsd_children(sequences[1]).collect();
        assert!(!sequence_boundary_ambiguous(
            elements[0],
            elements[1],
            &ctx,
            false,
        ));
        let reversed: Vec<_> = xsd_children(sequences[2]).collect();
        assert!(!sequence_boundary_ambiguous(
            reversed[0],
            reversed[1],
            &ctx,
            false,
        ));
    }

    #[test]
    fn sequence_boundary_upa_checks_bounded_repetition_and_each_boundary() {
        let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:sequence>
            <xs:element name="first" minOccurs="0" maxOccurs="2"/><xs:element name="first"/>
            <xs:any namespace="##any" minOccurs="0" maxOccurs="unbounded"/><xs:element name="second"/>
          </xs:sequence>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let sequence = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_sequence_boundary_upa(sequence, &ctx);
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error.contains("repeatable particle is ambiguous"))
                .count(),
            2
        );
    }

    #[test]
    fn sequence_boundary_upa_skips_fixed_and_nullable_particles_without_stopping() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:sequence>
            <xs:choice/>
            <xs:element name="fixed"/>
            <xs:element name="late" minOccurs="0" maxOccurs="2"/>
            <xs:element name="gap" minOccurs="0"/>
            <xs:element name="late"/>
          </xs:sequence>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let sequence = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_sequence_boundary_upa(sequence, &ctx);
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error.contains("repeatable particle is ambiguous"))
                .count(),
            1
        );
    }

    #[test]
    fn sequence_boundary_upa_reports_only_the_first_ambiguity_per_particle() {
        let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:sequence>
            <xs:any minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="first" minOccurs="0"/>
            <xs:element name="second"/>
          </xs:sequence>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let sequence = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_sequence_boundary_upa(sequence, &ctx);
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error.contains("repeatable particle is ambiguous"))
                .count(),
            1
        );
    }

    #[test]
    fn compositor_helpers_preserve_local_kind_name_and_default_compositor() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:sequence name="forbidden"><xs:element name="a"/></xs:sequence>
          <xs:choice><xs:element name="a" maxOccurs="unbounded"/><xs:element name="a"/></xs:choice>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let mut children = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root));
        let named_sequence = children.next().unwrap();
        let choice = children.next().unwrap();
        check_compositor(named_sequence, &ctx, "sequence");
        check_compositor(choice, &ctx, "choice");
        let errors = ctx.errors.borrow().join("\n");
        assert!(errors.contains("xs:sequence must not have a 'name'"));
        assert!(
            !errors.contains("repeatable particle is ambiguous"),
            "a choice must not use sequence-boundary UPA checks: {errors}"
        );

        let plain = Document::parse(StringEventReader::from_str("<plain/>")).unwrap();
        let mut guard = Vec::new();
        assert_eq!(
            parse_group(
                NodeRef::new(
                    &plain as &dyn Navigator,
                    plain
                        .document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap()
                ),
                &ctx,
                &mut guard,
                0,
            )
            .compositor,
            Compositor::Sequence,
        );
    }

    #[test]
    fn choice_compositor_reports_overlapping_wildcards_and_duplicate_leads() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:choice>
            <xs:any/><xs:any/>
            <xs:sequence><xs:element name="same"/></xs:sequence>
            <xs:sequence><xs:element name="same"/></xs:sequence>
          </xs:choice>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let choice = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_compositor(choice, &ctx, "choice");
        let errors = ctx.errors.borrow().join("\n");
        assert!(errors.contains("overlapping wildcard branches"), "{errors}");
        assert!(
            errors.contains("branches share the leading element"),
            "{errors}"
        );
    }

    #[test]
    fn base_is_builtin_requires_the_xsd_namespace() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:other="urn:other"/>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert!(base_is_builtin(
            NodeRef::new(&doc as &dyn Navigator, root),
            "xs:string"
        ));
        assert!(!base_is_builtin(
            NodeRef::new(&doc as &dyn Navigator, root),
            "other:string"
        ));
    }

    #[test]
    fn parse_base_complex_type_bypasses_cache_when_attribute_group_guard_changes_result() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="g"><xs:attribute name="from-group"/></xs:attributeGroup>
          <xs:complexType name="Base"><xs:attributeGroup ref="g"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let &(idx, base) = ctx.complex_types.get("Base").unwrap();
        let cached =
            parse_base_complex_type(idx, NodeRef::new(ctx.doc(idx), base), &ctx, &mut Vec::new());
        assert!(
            cached
                .attributes
                .iter()
                .any(|attribute| attribute.name == "from-group")
        );

        let mut guarded = vec![attribute_group_guard_key(&expanded_key(None, "g"))];
        let fallback =
            parse_base_complex_type(idx, NodeRef::new(ctx.doc(idx), base), &ctx, &mut guarded);
        assert!(
            !fallback
                .attributes
                .iter()
                .any(|attribute| attribute.name == "from-group"),
            "a guarded parse must not reuse the unguarded cache entry"
        );
    }

    #[test]
    fn collect_attributes_inner_drops_group_prohibitions_and_restores_guard() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="G">
            <xs:attribute name="blocked" use="prohibited"/>
            <xs:attribute name="kept"/>
          </xs:attributeGroup>
          <xs:complexType name="T"><xs:attributeGroup ref="G"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let &(idx, node) = ctx.complex_types.get("T").unwrap();
        let mut guard = Vec::new();
        let parsed = parse_complex_type(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            &ctx,
            &mut guard,
        );
        assert_eq!(guard.len(), 0);
        assert!(
            parsed
                .attributes
                .iter()
                .any(|attribute| attribute.name == "kept")
        );
        assert!(
            !parsed
                .attributes
                .iter()
                .any(|attribute| attribute.name == "blocked")
        );
    }

    #[test]
    fn collect_attributes_inner_expands_redefine_original_with_group_mode() {
        let redef = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:redefine schemaLocation="base"><xs:attributeGroup name="G">
                <xs:attribute name="redefined"/>
                <xs:attributeGroup ref="G"/>
                <xs:element ref="G"/>
              </xs:attributeGroup><xs:attributeGroup name="H">
                <xs:attributeGroup ref="Other"/>
              </xs:attributeGroup></xs:redefine>
              <xs:attributeGroup name="Other"><xs:attribute name="other"/></xs:attributeGroup>
              <xs:complexType name="T"><xs:attributeGroup ref="G"/></xs:complexType>
              <xs:complexType name="U"><xs:attributeGroup ref="H"/></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#,
        ))
        .unwrap();
        let original = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:attributeGroup name="G">
                <xs:attribute name="original"/>
                <xs:attribute name="blocked" use="prohibited"/>
              </xs:attributeGroup>
              <xs:attributeGroup name="H"><xs:attribute name="h-original"/></xs:attributeGroup>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        ctx.docs = vec![redef, original]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.loaded_schemas
            .insert(CompactString::from("base"), LoadedSchema::Document(1));
        ctx.doc_effective_ns = vec![None, None];
        register_top_level(&mut ctx, 1);
        register_top_level(&mut ctx, 0);
        register_redefinitions(&mut ctx, 0);
        let &(idx, node) = ctx.complex_types.get("T").unwrap();
        let parsed = parse_complex_type(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            &ctx,
            &mut Vec::new(),
        );
        let names: Vec<_> = parsed
            .attributes
            .iter()
            .map(|attribute| attribute.name.as_str())
            .collect();
        assert!(names.contains(&"redefined"));
        assert!(names.contains(&"original"));
        assert_eq!(names.iter().filter(|&&name| name == "original").count(), 1);
        assert!(!names.contains(&"blocked"));
        let &(idx, node) = ctx.complex_types.get("U").unwrap();
        let parsed = parse_complex_type(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            &ctx,
            &mut Vec::new(),
        );
        assert!(
            parsed
                .attributes
                .iter()
                .any(|attribute| attribute.name == "other")
        );
        assert!(
            !parsed
                .attributes
                .iter()
                .any(|attribute| attribute.name == "h-original")
        );
    }

    #[test]
    fn recursive_element_placeholder_preserves_identity_and_fails_closed_without_a_link() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="Recursive" nillable="true"/>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let element = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .next()
            .unwrap();
        let placeholder = recursive_element_placeholder(element, &ctx);
        assert_eq!(placeholder.name, "Recursive");
        assert!(placeholder.nillable);
        assert!(!placeholder.implicit_any_type);
        assert!(!placeholder.is_abstract);
        assert!(placeholder.fixed.is_none());
        assert!(placeholder.default.is_none());
        assert_eq!(placeholder.substitution_group.len(), 0);
        assert!(placeholder.reference);
        assert!(placeholder.recursive);
        assert!(matches!(
            placeholder.type_ref,
            TypeRef::Inline(ref ty)
                if matches!(
                    ty.as_ref(),
                    TypeDef::Simple(simple)
                        if matches!(simple.variety, SimpleVariety::Atomic(BuiltIn::Error))
                )
        ));
    }

    #[test]
    fn parse_particle_preserves_imported_chameleon_and_recursive_reference_state() {
        let main = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:imp="urn:import" targetNamespace="urn:main">
              <xs:complexType name="T"><xs:sequence><xs:element ref="imp:E"/></xs:sequence></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let imported = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:import">
              <xs:element name="E"/>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        ctx.docs = vec![main, imported]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.loaded_schemas
            .insert(CompactString::from("import"), LoadedSchema::Document(1));
        ctx.doc_effective_ns = vec![Some("urn:main".into()), Some("urn:import".into())];
        ctx.target_ns = Some("urn:main".into());
        register_top_level(&mut ctx, 1);
        let main_root = ctx.doc(0).document_element_handle().unwrap();
        let reference = ctx
            .doc(0)
            .cursor_descendants(main_root)
            .find(|&node| {
                attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                    == Some("imp:E")
            })
            .unwrap();
        let mut guard = Vec::new();
        let normal = parse_particle(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, reference),
            &ctx,
            &mut guard,
            0,
        )
        .unwrap();
        assert_eq!(guard.len(), 0);
        assert!(matches!(
            normal.term,
            Term::Element(ref element)
                if element.name == "E"
                    && element.namespace.as_deref() == Some("urn:import")
                    && element.reference
                    && !element.recursive
        ));

        let mut recursive_guard = vec![format!(
            "\u{0}e\u{0}{}",
            expanded_key(Some("urn:import"), "E")
        )];
        let recursive = parse_particle(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, reference),
            &ctx,
            &mut recursive_guard,
            0,
        )
        .unwrap();
        assert_eq!(
            recursive_guard,
            vec![format!(
                "\u{0}e\u{0}{}",
                expanded_key(Some("urn:import"), "E")
            )]
        );
        assert!(matches!(
            recursive.term,
            Term::Element(ref element)
                if element.namespace.as_deref() == Some("urn:import")
                    && element.reference
                    && element.recursive
        ));

        let chameleon = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="C"/>
              <xs:complexType name="T"><xs:sequence><xs:element ref="C"/></xs:sequence></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut chameleon_ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        chameleon_ctx.docs = vec![chameleon]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        chameleon_ctx.doc_effective_ns = vec![Some("urn:adopted".into())];
        chameleon_ctx.target_ns = Some("urn:main".into());
        register_top_level(&mut chameleon_ctx, 0);
        let root = chameleon_ctx.doc(0).document_element_handle().unwrap();
        let reference = chameleon_ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| {
                attr(
                    NodeRef::new(chameleon_ctx.doc(0) as &dyn Navigator, node),
                    "ref",
                )
                .as_deref()
                    == Some("C")
            })
            .unwrap();
        let particle = parse_particle(
            NodeRef::new(chameleon_ctx.doc(0) as &dyn Navigator, reference),
            &chameleon_ctx,
            &mut Vec::new(),
            0,
        )
        .unwrap();
        assert!(matches!(
            particle.term,
            Term::Element(ref element) if element.namespace.as_deref() == Some("urn:adopted")
        ));

        let local = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:local">
              <xs:complexType name="T"><xs:sequence><xs:element name="local"/></xs:sequence></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#))
        .unwrap();
        let mut local_ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        local_ctx.docs = vec![local]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        local_ctx.doc_effective_ns = vec![Some("urn:local".into())];
        let node = local_ctx
            .doc(0)
            .cursor_descendants(local_ctx.doc(0).document_element_handle().unwrap())
            .find(|&node| {
                attr(
                    NodeRef::new(local_ctx.doc(0) as &dyn Navigator, node),
                    "name",
                )
                .as_deref()
                    == Some("local")
            })
            .unwrap();
        let particle = parse_particle(
            NodeRef::new(local_ctx.doc(0) as &dyn Navigator, node),
            &local_ctx,
            &mut Vec::new(),
            0,
        )
        .unwrap();
        assert!(matches!(
            particle.term,
            Term::Element(ref element)
                if element.namespace.is_none() && !element.reference && !element.recursive
        ));
    }

    #[test]
    fn parse_particle_increments_compositor_depth_at_each_nested_sequence() {
        fn has_terminal(group: &Group) -> bool {
            group.particles.iter().any(|particle| match &particle.term {
                Term::Element(element) => element.name == "terminal",
                Term::Group(group) => has_terminal(group),
                _ => false,
            })
        }
        let mut nested = "<xs:any/><xs:element name=\"terminal\"/>".to_string();
        for _ in 0..99 {
            nested = format!("<xs:sequence>{nested}</xs:sequence>");
        }
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:sequence>{nested}</xs:sequence>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#
        )))
        .unwrap();
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        );
        ctx.docs = vec![doc]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.doc_effective_ns = vec![None];
        let sequence = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        let particle = parse_particle(sequence, &ctx, &mut Vec::new(), 0).unwrap();
        assert!(matches!(particle.term, Term::Group(ref group) if has_terminal(group)));

        let mut beyond_limit = "<xs:element name=\"terminal\"/>".to_string();
        for _ in 0..100 {
            beyond_limit = format!("<xs:sequence>{beyond_limit}</xs:sequence>");
        }
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:sequence>{beyond_limit}</xs:sequence>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#
        )))
        .unwrap();
        ctx.docs = vec![doc]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.doc_effective_ns = vec![None];
        let sequence = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        let particle = parse_particle(sequence, &ctx, &mut Vec::new(), 0).unwrap();
        assert!(matches!(particle.term, Term::Group(ref group) if !has_terminal(group)));
    }

    #[test]
    fn parse_complex_type_keeps_plain_assertions_and_xsd10_fixed_prohibitions() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Asserted"><xs:assert test="true()"/></xs:complexType>
          <xs:complexType name="Legacy"><xs:attribute name="a" use="prohibited" fixed="x"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let types: Vec<_> =
            xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root)).collect();
        let mut guard = Vec::new();
        let asserted = parse_complex_type(types[0], &ctx, &mut guard);
        assert_eq!(asserted.assertions.len(), 1);
        let legacy = parse_complex_type(types[1], &ctx, &mut guard);
        assert!(!legacy.attributes[0].prohibited);

        let (mut xsd11, _) = raw_attribute_ctx(schema);
        xsd11.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let xsd11_root = xsd11.doc(0).document_element_handle().unwrap();
        let xsd11_types: Vec<_> =
            xsd_children(NodeRef::new(xsd11.doc(0) as &dyn Navigator, xsd11_root)).collect();
        let legacy = parse_complex_type(xsd11_types[1], &xsd11, &mut Vec::new());
        assert!(legacy.attributes[0].prohibited);
    }

    #[test]
    fn parse_complex_type_preserves_outer_state_for_simple_and_complex_content() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" defaultAttributes="DA">
          <xs:attributeGroup name="DA"><xs:attribute name="defaulted"/></xs:attributeGroup>
          <xs:complexType name="Simple" block="extension"><xs:simpleContent>
            <xs:extension base="xs:string"/>
          </xs:simpleContent><xs:assert test="true()"/>
          <xs:openContent mode="suffix"><xs:any/></xs:openContent></xs:complexType>
          <xs:complexType name="Complex" block="restriction"><xs:complexContent>
            <xs:extension base="xs:anyType"/>
          </xs:complexContent><xs:assert test="true()"/>
          <xs:openContent mode="suffix"><xs:any/></xs:openContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        for (name, extension, restriction) in [("Simple", true, false), ("Complex", false, true)] {
            let &(idx, node) = ctx.complex_types.get(name).unwrap();
            let parsed = parse_complex_type(
                NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
                &ctx,
                &mut Vec::new(),
            );
            assert_eq!(parsed.block.extension, extension);
            assert_eq!(parsed.block.restriction, restriction);
            assert_eq!(parsed.assertions.len(), 1);
            assert!(matches!(
                parsed.open_content,
                Some(OpenContent {
                    mode: OpenContentMode::Suffix,
                    ..
                })
            ));
            assert!(
                parsed
                    .attributes
                    .iter()
                    .any(|attribute| attribute.name == "defaulted")
            );
        }
    }

    #[test]
    fn parse_content_group_starts_group_references_at_the_root_depth() {
        fn has_terminal(group: &Group) -> bool {
            group.particles.iter().any(|particle| match &particle.term {
                Term::Element(element) => element.name == "terminal",
                Term::Group(group) => has_terminal(group),
                _ => false,
            })
        }

        let mut nested = "<xs:any/><xs:element name=\"terminal\"/>".to_string();
        for _ in 0..100 {
            nested = format!("<xs:sequence>{nested}</xs:sequence>");
        }
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:group name="g"><xs:sequence>{nested}</xs:sequence></xs:group>
              <xs:complexType name="T"><xs:group ref="g"/></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&schema);
        let &(idx, node) = ctx.complex_types.get("T").unwrap();
        let content = parse_content_group(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            &ctx,
            &mut Vec::new(),
        );
        assert!(matches!(content, Content::Elements(ref group) if has_terminal(group)));
    }

    #[test]
    fn complex_content_assertions_and_type_alternatives_are_checked_in_xsd11() {
        let assertion_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"/>
          <xs:complexType name="Derived"><xs:complexContent><xs:extension base="Base">
            <xs:assert test="true()"/>
          </xs:extension></xs:complexContent><xs:assert test="false()"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(assertion_schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let derived = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .nth(1)
            .unwrap();
        assert_eq!(
            parse_complex_type(derived, &ctx, &mut Vec::new())
                .assertions
                .len(),
            2
        );

        let alternatives_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"/><xs:complexType name="Wrong"/>
          <xs:element name="e" type="Base"><xs:alternative type="Wrong"/></xs:element>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let error = compile_with_options(
            alternatives_schema,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .expect_err("an unrelated type alternative must be rejected");
        assert!(error.contains("alternative type"));

        let (mut ctx, _) = raw_attribute_ctx(alternatives_schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let element = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .nth(2)
            .unwrap();
        let alternatives: Vec<_> = xsd_children(element)
            .filter(|&node| node.local_name() == Some("alternative"))
            .collect();
        check_type_alternative_derivation(element, &alternatives, &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("not validly derived"))
        );

        let (mut xsd10, _) = raw_attribute_ctx(alternatives_schema);
        xsd10.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let root = xsd10.doc(0).document_element_handle().unwrap();
        let element = xsd_children(NodeRef::new(xsd10.doc(0) as &dyn Navigator, root))
            .nth(2)
            .unwrap();
        let alternatives: Vec<_> = xsd_children(element)
            .filter(|&node| node.local_name() == Some("alternative"))
            .collect();
        check_type_alternative_derivation(element, &alternatives, &xsd10);
        assert!(xsd10.errors.borrow().is_empty());

        let (mut ambiguous, _) = raw_attribute_ctx(alternatives_schema);
        ambiguous.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        ambiguous.type_locals_unambiguous.set(false).unwrap();
        let root = ambiguous.doc(0).document_element_handle().unwrap();
        let element = xsd_children(NodeRef::new(ambiguous.doc(0) as &dyn Navigator, root))
            .nth(2)
            .unwrap();
        let alternatives: Vec<_> = xsd_children(element)
            .filter(|&node| node.local_name() == Some("alternative"))
            .collect();
        check_type_alternative_derivation(element, &alternatives, &ambiguous);
        assert!(
            ambiguous
                .errors
                .borrow()
                .iter()
                .any(|error| error.contains("not validly derived")),
            "ambiguous local-name projections must not bypass expanded-name derivation checks"
        );
        let valid_schema = alternatives_schema.replace(r#"type="Wrong""#, r#"type="Base""#);
        let (mut valid, _) = raw_attribute_ctx(&valid_schema);
        valid.type_locals_unambiguous.set(false).unwrap();
        valid.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = valid.doc(0).document_element_handle().unwrap();
        let element = xsd_children(NodeRef::new(valid.doc(0), root))
            .nth(2)
            .unwrap();
        let alternatives: Vec<_> = xsd_children(element)
            .filter(|&node| is_xsd(node, "alternative"))
            .collect();
        check_type_alternative_derivation(element, &alternatives, &valid);
        assert!(valid.errors.borrow().is_empty());
    }

    #[test]
    fn element_child_order_stops_after_first_inline_type_following_constraint() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="E">
            <xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:unique>
            <xs:complexType/><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
          </xs:element>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let element = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_element_child_order(element, &ctx);
        assert_eq!(
            ctx.errors
                .borrow()
                .iter()
                .filter(|error| error
                    .contains("xs:element inline type must precede its identity constraints"))
                .count(),
            1
        );
    }

    #[test]
    fn parse_complex_content_accepts_any_type_and_or_inherits_mixedness() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"/>
          <xs:complexType name="MixedDerived"><xs:complexContent mixed="true"><xs:extension base="Base"/></xs:complexContent></xs:complexType>
          <xs:complexType name="AnyTypeDerived"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType>
          <xs:complexType name="Bad"><xs:complexContent><xs:extension base="xs:string"/></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let complex_contents: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("complexContent"))
            .collect();
        let mixed = parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, complex_contents[0]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        assert!(mixed.mixed);
        parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, complex_contents[1]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        assert!(ctx.errors.borrow().is_empty());
        parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, complex_contents[2]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("a complexContent base must be a complex type"))
        );

        let edge_cases = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="anyType"/>
          <xs:complexType name="AnyAlias"><xs:complexContent><xs:extension base="anyType"/></xs:complexContent></xs:complexType>
          <xs:complexType name="SimpleBase"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="FromSimple"><xs:complexContent><xs:extension base="SimpleBase"/></xs:complexContent></xs:complexType>
          <xs:complexType name="Conflict" mixed="true"><xs:complexContent mixed="false"><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(edge_cases);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let contents: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("complexContent"))
            .collect();
        parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, contents[0]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        assert!(ctx.errors.borrow().is_empty());
        parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, contents[1]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        parse_complex_content(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, contents[2]),
            &ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        );
        let errors = ctx.errors.borrow().join("\n");
        assert!(
            errors.contains("may not derive from a simple-content base"),
            "{errors}"
        );
        assert!(
            errors.contains("mixed' conflicts with complexContent"),
            "{errors}"
        );
    }

    #[test]
    fn element_restriction_type_ok_respects_union_recursion_depth() {
        let mut chain = String::new();
        for index in 0..17 {
            chain.push_str(&format!(
                r#"<xs:simpleType name="U{index}"><xs:union memberTypes="U{}"/></xs:simpleType>"#,
                index + 1
            ));
        }
        chain.push_str(
            r#"<xs:simpleType name="U17"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{chain}<xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&schema);
        assert!(
            !element_restriction_type_ok(&ctx, "not-a-member", "U0", 0),
            "a non-member must not be accepted after the former 16-level cutoff"
        );

        let short_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="U0"><xs:union memberTypes="U1"/></xs:simpleType>
          <xs:simpleType name="U1"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (short_ctx, _) = raw_attribute_ctx(short_schema);
        assert!(
            !element_restriction_type_ok(&short_ctx, "not-a-member", "U0", 15),
            "the final finite step must not hit the recursion cap early"
        );
    }

    #[test]
    fn alt_type_derives_from_follows_builtin_and_user_derivation_boundaries() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="User"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        assert!(alt_type_derives_from(&ctx, "User", "User"));
        assert!(alt_type_derives_from(&ctx, "error", "User"));
        assert!(alt_type_derives_from(&ctx, "anyType", "User"));
        assert!(!alt_type_derives_from(&ctx, "User", "xs:int"));
        assert!(alt_type_derives_from(&ctx, "xs:int", "xs:decimal"));

        let mut chain = String::new();
        for index in 0..65 {
            chain.push_str(&format!(
                r#"<xs:simpleType name="T{index}"><xs:restriction base="T{}"/></xs:simpleType>"#,
                index + 1
            ));
        }
        chain.push_str(
            r#"<xs:simpleType name="T65"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        );
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{chain}<xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&schema);
        assert!(alt_type_derives_from(&ctx, "T0", "T2"));
        assert!(alt_type_derives_from(&ctx, "T0", "T64"));
        assert!(
            alt_type_derives_from(&ctx, "T0", "T65"),
            "the derivation walk follows every admitted base"
        );
    }

    #[test]
    fn simple_content_base_is_atomic_distinguishes_varieties_and_depth_boundaries() {
        let varieties = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Atomic"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="List"><xs:annotation/><xs:list itemType="xs:string"/></xs:simpleType>
          <xs:simpleType name="Union"><xs:union memberTypes="xs:string"/></xs:simpleType>
          <xs:complexType name="Builtin"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(varieties);
        assert!(simple_content_base_is_atomic(&ctx, "Atomic", 0));
        assert!(!simple_content_base_is_atomic(&ctx, "List", 0));
        assert!(!simple_content_base_is_atomic(&ctx, "Union", 0));
        assert!(simple_content_base_is_atomic(&ctx, "Builtin", 0));

        let mut types = String::new();
        for index in 0..32 {
            types.push_str(&format!(
                r#"<xs:complexType name="C{index}"><xs:simpleContent><xs:extension base="C{}"/></xs:simpleContent></xs:complexType>"#,
                index + 1
            ));
        }
        types.push_str(r#"<xs:complexType name="C32"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#);
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{types}<xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#
        );
        let (ctx, _) = raw_attribute_ctx(&schema);
        assert!(simple_content_base_is_atomic(&ctx, "C0", 0));

        let short = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="C0"><xs:simpleContent><xs:extension base="C1"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="C1"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(short);
        assert!(simple_content_base_is_atomic(&ctx, "C0", 32));
        assert!(!simple_content_base_is_atomic(
            &ctx,
            "C0",
            u32::try_from(MAX_COMPILE_DEPTH).unwrap()
        ));
        assert!(ctx.depth_exhausted.get());
    }

    // coverage:off -- absence of a diagnostic leaves the negative assertion's predicate uncalled.
    #[test]
    fn simple_content_and_derivation_checks_distinguish_their_exact_cases() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base" final="extension"><xs:annotation/><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Restricted"><xs:simpleContent><xs:restriction base="Base"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Extended"><xs:simpleContent><xs:extension base="Base"/></xs:simpleContent></xs:complexType>
          <xs:element name="e" type="Base"><xs:alternative><xs:complexType/></xs:alternative></xs:element>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        assert!(complex_type_has_simple_content(&ctx, "Base"));

        let root = ctx.doc(0).document_element_handle().unwrap();
        let restriction = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| ctx.doc(0).local_name(node) == Some("restriction"))
            .unwrap();
        check_restriction(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, restriction),
            &ctx,
            Some("simpleContent"),
        );
        let errors = ctx.errors.borrow();
        assert!(
            !errors.iter().any(
                |error| error.contains("simpleContent restriction base must be a complex type")
            ),
            "{errors:?}"
        );
        drop(errors);

        let extension = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| {
                ctx.doc(0).local_name(node) == Some("extension")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "base").as_deref()
                        == Some("Base")
            })
            .unwrap();
        check_extension(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extension),
            &ctx,
            Some("simpleContent"),
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error == "the base type is 'final' for extension")
        );

        let element = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| ctx.doc(0).local_name(node) == Some("element"))
            .unwrap();
        let alternatives: Vec<_> =
            xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, element))
                .filter(|&node| node.local_name() == Some("alternative"))
                .collect();
        check_type_alternative_derivation(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, element),
            &alternatives,
            &ctx,
        );
        let expected = format!(
            "xs:alternative inline type is not validly derived from the element's declared type {:?}",
            expanded_key(None, "Base")
        );
        assert!(ctx.errors.borrow().iter().any(|error| error == &expected));
    }
    // coverage:on

    #[test]
    fn group_references_wildcards_and_final_controls_remain_kind_and_token_sensitive() {
        let schema = r##"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" finalDefault="extension">
          <xs:group name="All"><xs:all/></xs:group>
          <xs:group name="Sequence"><xs:annotation/><xs:sequence/></xs:group>
          <xs:attributeGroup name="Attrs"/>
          <xs:complexType name="T"><xs:sequence>
            <xs:group ref="All"/><xs:group ref="Sequence"/>
            <xs:attributeGroup ref="All" minOccurs="2"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Direct"><xs:group ref="All"/></xs:complexType>
          <xs:complexType name="Defaulted"/>
          <xs:complexType name="AllFinal" final="#all"/>
          <xs:complexType name="TokenFinal" final="extension restriction"/>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"##;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let refs: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("group"))
            .filter(|&node| attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").is_some())
            .collect();
        assert!(!group_ref_is_non_all(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[0]),
            &ctx
        ));
        assert!(group_ref_is_non_all(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[1]),
            &ctx
        ));

        let attribute_group = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| {
                ctx.doc(0).local_name(node) == Some("attributeGroup")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                        == Some("All")
            })
            .unwrap();
        check_group_or_attribute_group(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, attribute_group),
            &ctx,
            "attributeGroup",
            false,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        let direct_group =
            ctx.doc(0)
                .cursor_descendants(root)
                .find(|&node| {
                    ctx.doc(0).local_name(node) == Some("group")
                        && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                            == Some("All")
                        && ctx.doc(0).cursor_parent(node).is_some_and(|parent| {
                            ctx.doc(0).local_name(parent) == Some("complexType")
                        })
                })
                .unwrap();
        check_all_group_reference(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, direct_group),
            &ctx,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());

        assert!(complex_type_final_blocks(&ctx, "Defaulted", "extension"));
        assert!(complex_type_final_blocks(&ctx, "AllFinal", "extension"));
        assert!(complex_type_final_blocks(&ctx, "TokenFinal", "extension"));
        assert!(!complex_type_final_blocks(
            &ctx,
            "TokenFinal",
            "substitution"
        ));

        assert!(wildcard_ns_allows(
            Some("##targetNamespace urn:other"),
            None,
            Some("urn:target"),
            Some("urn:target"),
        ));
        assert!(wildcard_ns_allows(
            Some("##targetNamespace urn:other"),
            None,
            Some("urn:other"),
            Some("urn:target"),
        ));
        assert!(!wildcard_ns_allows(
            Some("##targetNamespace urn:other"),
            None,
            Some("urn:neither"),
            Some("urn:target"),
        ));
    }

    #[test]
    fn content_wildcard_detection_descends_without_treating_elements_as_wildcards() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Elements"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>
          <xs:complexType name="Wildcard"><xs:sequence><xs:any/></xs:sequence></xs:complexType>
          <xs:complexType name="Mixed"><xs:sequence><xs:any/><xs:element name="e"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        for (name, expected) in [("Elements", false), ("Wildcard", true), ("Mixed", true)] {
            let &(idx, node) = ctx.complex_types.get(name).unwrap();
            let parsed = parse_complex_type(
                NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
                &ctx,
                &mut Vec::new(),
            );
            assert_eq!(content_has_wildcard(&parsed.content), expected, "{name}");
        }
    }

    #[test]
    fn inline_alternatives_and_ur_type_restrictions_keep_their_base_semantics() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Base"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:element name="e" type="Base"><xs:alternative><xs:simpleType><xs:restriction base="Base"/></xs:simpleType></xs:alternative></xs:element>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let inline = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| {
                ctx.doc(0).local_name(node) == Some("simpleType")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "name").is_none()
            })
            .unwrap();
        assert!(inline_alt_derives_from(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, inline),
            &ctx,
            &expanded_key(None, "Base")
        ));
        assert!(!inline_alt_derives_from(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, inline),
            &ctx,
            &expanded_key(None, "Unrelated")
        ));
        assert!(element_restriction_type_ok(
            &ctx,
            &expanded_key(None, "Base"),
            &expanded_key(Some(XSD_NS), "anyType"),
            0
        ));
    }

    #[test]
    fn open_content_and_all_group_combination_preserve_both_operands_and_default_occurs() {
        let open = |namespace: &str| OpenContent {
            mode: OpenContentMode::Suffix,
            wildcard: Wildcard {
                namespace: WildcardNs::List(vec![Some(namespace.into())]),
                process: ProcessContents::Skip,
                not_qnames: Vec::new(),
            },
        };
        let combined =
            combine_extension_open_content(Some(open("urn:base")), Some(open("urn:derived")), None)
                .unwrap();
        assert!(matches!(
            combined.wildcard.namespace,
            WildcardNs::List(ref namespaces)
                if namespaces.contains(&Some("urn:base".into()))
                    && namespaces.contains(&Some("urn:derived".into()))
        ));

        let all = || Group {
            compositor: Compositor::All,
            particles: Vec::new(),
        };
        let combined = combine_content(Content::Elements(all()), Content::Elements(all()));
        assert!(matches!(
            combined,
            Content::Elements(Group {
                compositor: Compositor::All,
                ..
            })
        ));

        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Elements"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let &(idx, node) = ctx.complex_types.get("Elements").unwrap();
        let parsed = parse_complex_type(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, node),
            &ctx,
            &mut Vec::new(),
        );
        assert!(!content_effectively_empty(&parsed.content));
    }

    #[test]
    fn simplecontent_and_document_defaults_keep_their_restriction_and_namespace_inputs() {
        let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:document">
          <xs:defaultOpenContent appliesToEmpty="true"><xs:any namespace="##targetNamespace"/></xs:defaultOpenContent>
          <xs:complexType name="Base"><xs:simpleContent><xs:restriction base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Derived"><xs:simpleContent><xs:restriction base="Base"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"###;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let restriction = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("restriction"))
            .nth(1)
            .unwrap();
        check_simplecontent_anysimpletype_restriction(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, restriction),
            DerivationMethod::Restriction,
            "Base",
            &ctx,
        );
        assert!(ctx.errors.borrow().iter().any(|error| error
            == "a simpleContent restriction may not leave the content type as xs:anySimpleType (XSD 1.1)"));

        let default = document_default_open_content(ctx.doc(0), &ctx).unwrap();
        assert!(matches!(
            default.wildcard.namespace,
            WildcardNs::List(ref namespaces) if namespaces == &vec![Some("urn:document".into())]
        ));
    }

    #[test]
    fn namespace_lookup_wildcards_and_default_flags_preserve_their_negative_cases() {
        let first = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:first"><xs:complexType name="T"/></xs:schema>"#))
        .unwrap();
        let second = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:second">
              <xs:complexType name="T"/><xs:any namespace="##other"/>
            </xs:schema>"###))
        .unwrap();
        let mut ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="anyType"/><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        ctx.docs = vec![first, second]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.doc_effective_ns = vec![Some("urn:first".into()), Some("urn:second".into())];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        let second_root = ctx.doc(1).document_element_handle().unwrap();
        let wildcard = xsd_children(NodeRef::new(ctx.doc(1) as &dyn Navigator, second_root))
            .find(|&node| node.local_name() == Some("any"))
            .unwrap();
        assert!(matches!(
            parse_wildcard(wildcard, &ctx).namespace,
            WildcardNs::NotList(ref blocked)
                if blocked == &vec![None, Some("urn:second".into())]
        ));
        let found = find_global_in_ns(&ctx, "complexType", Some("urn:second"), "T").unwrap();
        assert_eq!(found.0, 1);
        assert!(resolve_base_complex_type(&ctx, wildcard, "xs:anyType").is_none());

        let simple = Content::Simple(SimpleRef::Inline(Rc::new(SimpleType::atomic(
            BuiltIn::String,
        ))));
        assert!(!content_effectively_empty(&simple));
        assert!(unresolved_complex_type().is_abstract);

        let no_applies = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:defaultOpenContent><xs:any/></xs:defaultOpenContent>
              <xs:complexType name="T"/>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut default_ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        default_ctx.docs = vec![no_applies]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        default_ctx.doc_effective_ns = vec![None];
        register_top_level(&mut default_ctx, 0);
        let root = default_ctx.doc(0).document_element_handle().unwrap();
        let ty = xsd_children(NodeRef::new(default_ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("T"))
            .unwrap();
        assert!(open_content_with_default(ty, &Content::Empty, false, &default_ctx).is_none());
        let nonempty = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                term: Term::Any(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Strict,
                    not_qnames: Vec::new(),
                }),
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
            }],
        });
        assert!(open_content_with_default(ty, &nonempty, false, &default_ctx).is_some());

        let imported = Document::parse(StringEventReader::from_str(r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:import">
              <xs:defaultOpenContent><xs:any namespace="##other"/></xs:defaultOpenContent>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"###))
        .unwrap();
        let mut imported_ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        imported_ctx.docs = vec![imported]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        imported_ctx.doc_effective_ns = vec![Some("urn:import".into())];
        imported_ctx.target_ns = Some("urn:main".into());
        assert!(matches!(
            document_default_open_content(imported_ctx.doc(0), &imported_ctx)
                .unwrap()
                .wildcard
                .namespace,
            WildcardNs::Other
        ));
    }

    #[test]
    fn simple_content_children_wildcard_references_and_attributes_keep_their_distinctions() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:imp="urn:import" targetNamespace="urn:main">
          <xs:element name="e"/>
          <xs:attribute name="a"/>
          <xs:group name="G"><xs:annotation minOccurs="2"/><xs:sequence/></xs:group>
          <xs:complexType name="T"><xs:simpleContent><xs:extension base="xs:string"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:extension></xs:simpleContent></xs:complexType>
          <xs:complexType name="W"><xs:sequence><xs:any notQName="e"/><xs:element ref="e"/></xs:sequence></xs:complexType>
          <xs:complexType name="A"><xs:attribute ref="imp:a"/><xs:attribute ref="xsi:type" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.target_ns = Some("urn:main".into());
        let root = ctx.doc(0).document_element_handle().unwrap();
        let extension = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| ctx.doc(0).local_name(node) == Some("extension"))
            .unwrap();
        check_extension(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, extension),
            &ctx,
            Some("simpleContent"),
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error == "invalid child inside a simpleContent derivation")
        );

        let group = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| node.local_name() == Some("group"))
            .unwrap();
        let before = ctx.errors.borrow().len();
        check_group_or_attribute_group(group, &ctx, "group", true);
        assert_eq!(ctx.errors.borrow().len(), before);

        let wildcard = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| ctx.doc(0).local_name(node) == Some("any"))
            .unwrap();
        let reference = ctx
            .doc(0)
            .cursor_descendants(root)
            .find(|&node| {
                attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                    == Some("e")
            })
            .unwrap();
        assert!(wildcard_notqname_excludes_sibling(
            NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard),
            NodeRef::new(ctx.doc(0), reference),
            &ctx
        ));
        assert_eq!(
            expand_schema_qname(NodeRef::new(ctx.doc(0) as &dyn Navigator, wildcard), "e"),
            expanded_key(None, "e")
        );

        let attributes: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("attribute"))
            .filter(|&node| attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").is_some())
            .collect();
        assert_eq!(
            parse_attribute(
                NodeRef::new(ctx.doc(0) as &dyn Navigator, attributes[0]),
                &ctx
            )
            .unwrap()
            .namespace
            .as_deref(),
            Some("urn:import")
        );
        assert!(
            !parse_attribute(
                NodeRef::new(ctx.doc(0) as &dyn Navigator, attributes[1]),
                &ctx
            )
            .unwrap()
            .inheritable
        );
    }

    #[test]
    fn xsd10_wildcard_union_reports_unexpressible_negations() {
        let (mut ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#,
        );
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let wildcard = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("urn:blocked".into())]),
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        union_extension_wildcard(Some(wildcard), None, &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error == "the attribute wildcard union is not expressible in XSD 1.0")
        );
    }

    #[test]
    fn all_group_xsd10_reports_wildcards_and_repeatable_elements() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:all><xs:any/><xs:element name="e" maxOccurs="2"/></xs:all>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let all = xsd_children(NodeRef::new(
            ctx.doc(0) as &dyn Navigator,
            ctx.doc(0).document_element_handle().unwrap(),
        ))
        .next()
        .unwrap();
        check_all_group_xsd10(all, &ctx);
        let errors = ctx.errors.borrow().join("\n");
        assert!(errors.contains("xs:all may not contain a wildcard in XSD 1.0"));
        assert!(errors.contains("an xs:all element child must have maxOccurs 0 or 1 in XSD 1.0"));
    }

    #[test]
    fn occurs_treats_overflowing_well_formed_max_as_unbounded() {
        let doc = Document::parse(StringEventReader::from_str(r#"<xs:element xmlns:xs="http://www.w3.org/2001/XMLSchema" minOccurs="2" maxOccurs="999999999999999999999999"/>"#))
        .unwrap();
        let (min, max) = occurs(NodeRef::new(
            &doc as &dyn Navigator,
            doc.document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        ));
        assert_eq!(min, 2);
        assert!(matches!(max, MaxOccurs::Bounded(u32::MAX)));

        let malformed = Document::parse(StringEventReader::from_str(r#"<xs:element xmlns:xs="http://www.w3.org/2001/XMLSchema" minOccurs="oops" maxOccurs="12x"/>"#))
        .unwrap();
        let (min, max) = occurs(NodeRef::new(
            &malformed as &dyn Navigator,
            malformed
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        ));
        assert_eq!(min, 1);
        assert!(matches!(max, MaxOccurs::Bounded(1)));
    }

    #[test]
    fn wildcard_admits_qname_distinguishes_other_lists_and_block_lists() {
        let wildcard = |namespace| Wildcard {
            namespace,
            process: ProcessContents::Strict,
            not_qnames: Vec::new(),
        };
        assert!(!wildcard_admits_qname(
            &wildcard(WildcardNs::Other),
            "\u{1f}local",
            Some("urn:target"),
        ));
        assert!(!wildcard_admits_qname(
            &wildcard(WildcardNs::Other),
            "urn:target\u{1f}local",
            Some("urn:target"),
        ));
        assert!(wildcard_admits_qname(
            &wildcard(WildcardNs::List(vec![
                Some("urn:one".into()),
                Some("urn:two".into()),
            ])),
            "urn:one\u{1f}name",
            None,
        ));
        assert!(!wildcard_admits_qname(
            &wildcard(WildcardNs::NotList(vec![
                Some("urn:one".into()),
                Some("urn:two".into()),
            ])),
            "urn:one\u{1f}name",
            None,
        ));
        assert!(same_not_qname(
            &NotQName::QName("urn:one\u{1f}name".into()),
            &NotQName::QName("urn:one\u{1f}name".into()),
        ));
    }

    #[test]
    fn wildcard_ns_expressible_xsd10_limits_not_list_namespaces() {
        assert!(wildcard_ns_expressible_xsd10(&WildcardNs::NotList(
            Vec::new()
        )));
        assert!(wildcard_ns_expressible_xsd10(&WildcardNs::NotList(vec![
            None,
            Some("urn:one".into()),
        ])));
        assert!(!wildcard_ns_expressible_xsd10(&WildcardNs::NotList(vec![
            None,
            Some("urn:one".into()),
            Some("urn:two".into()),
        ])));
        assert!(!wildcard_ns_expressible_xsd10(&WildcardNs::NotList(vec![
            Some("urn:one".into()),
        ])));
    }

    #[test]
    fn intersect_ns_preserves_unique_not_namespace_order() {
        let lhs = WildcardNs::NotList(vec![None, Some("urn:one".into())]);
        let rhs = WildcardNs::NotList(vec![Some("urn:one".into()), Some("urn:two".into())]);
        assert!(matches!(
            intersect_ns(&lhs, &rhs, None),
            WildcardNs::NotList(values)
                if values == vec![None, Some("urn:one".into()), Some("urn:two".into())]
        ));
        assert_eq!(other_excluded(None), vec![None]);
        assert!(matches!(
            intersect_ns(
                &WildcardNs::List(vec![Some("urn:keep".into()), Some("urn:drop".into())]),
                &WildcardNs::NotList(vec![Some("urn:drop".into())]),
                None,
            ),
            WildcardNs::List(values) if values == vec![Some("urn:keep".into())]
        ));
        assert!(matches!(
            intersect_ns(
                &WildcardNs::Other,
                &WildcardNs::NotList(vec![Some("urn:blocked".into())]),
                Some("urn:target"),
            ),
            WildcardNs::NotList(values)
                if values == vec![None, Some("urn:target".into()), Some("urn:blocked".into())]
        ));
    }

    #[test]
    fn synthetic_group_particles_are_exactly_one_occurrence() {
        let particle = group_particle(Group {
            compositor: Compositor::Sequence,
            particles: Vec::new(),
        });
        assert_eq!(particle.min_occurs, 1);
        assert!(matches!(particle.max_occurs, MaxOccurs::Bounded(1)));
    }

    #[test]
    fn builtin_attribute_refs_preserve_namespace_type_and_required_use() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
              <xs:complexType name="T"><xs:attribute ref="xsi:nil" use="required"/></xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("built-in xsi:nil needs no declaration");
        let attribute = &schema.complex_types["T"].attributes[0];
        assert_eq!(attribute.name, "nil");
        assert_eq!(
            attribute.namespace.as_deref(),
            Some("http://www.w3.org/2001/XMLSchema-instance")
        );
        assert!(attribute.required);
        assert!(matches!(
            attribute.simple,
            SimpleRef::Inline(ref ty) if matches!(ty.variety, SimpleVariety::Atomic(BuiltIn::Boolean))
        ));
    }

    #[test]
    fn builtin_attribute_reference_variants_keep_their_atomic_types() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                xmlns:xml="http://www.w3.org/XML/1998/namespace">
              <xs:complexType name="T">
                <xs:attribute ref="xsi:type"/><xs:attribute ref="xsi:noNamespaceSchemaLocation"/>
                <xs:attribute ref="xml:id"/>
              </xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("standard attribute references compile");
        let attributes = &schema.complex_types["T"].attributes;
        for (name, builtin) in [
            ("type", BuiltIn::QName),
            ("noNamespaceSchemaLocation", BuiltIn::AnyUri),
            ("id", BuiltIn::NcName),
        ] {
            let attribute = attributes.iter().find(|a| a.name == name).unwrap();
            assert!(matches!(
                attribute.simple,
                SimpleRef::Inline(ref ty) if matches!(ty.variety, SimpleVariety::Atomic(actual) if actual == builtin)
            ));
        }
    }

    #[test]
    fn attribute_namespace_and_reference_value_sources_are_independent() {
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:m="urn:main" targetNamespace="urn:main" attributeFormDefault="qualified">
              <xs:attribute name="global" fixed="global-fixed" inheritable="true"/>
              <xs:complexType name="T">
                <xs:attribute ref="m:global" use="required"/>
                <xs:attribute name="qualified"/>
                <xs:attribute name="unqualified" form="unqualified"/>
                <xs:attribute name="explicit" targetNamespace="urn:main" default="explicit-default"/>
              </xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .expect("schema compiles");
        let attrs = &schema.complex_types["T"].attributes;
        let find = |name| attrs.iter().find(|a| a.name == name).unwrap();

        let global = find("global");
        assert!(global.required);
        assert_eq!(global.namespace.as_deref(), Some("urn:main"));
        assert_eq!(global.fixed.as_deref(), Some("global-fixed"));
        assert_eq!(global.default, None);
        assert!(global.inheritable);
        assert_eq!(find("qualified").namespace.as_deref(), Some("urn:main"));
        assert_eq!(find("unqualified").namespace, None);
        assert_eq!(find("explicit").namespace.as_deref(), Some("urn:main"));
        assert_eq!(
            find("explicit").default.as_deref(),
            Some("explicit-default")
        );
    }

    #[test]
    fn attribute_lookup_keys_do_not_fall_back_to_defaults() {
        for (attribute, prohibited, fixed, default, inheritable) in [
            (
                r#"<xs:attribute name="a" use="prohibited"/>"#,
                true,
                None,
                None,
                false,
            ),
            (
                r#"<xs:attribute name="a" fixed="fixed-value"/>"#,
                false,
                Some("fixed-value"),
                None,
                false,
            ),
            (
                r#"<xs:attribute name="a" default="default-value"/>"#,
                false,
                None,
                Some("default-value"),
                false,
            ),
            (
                r#"<xs:attribute name="a" inheritable="true"/>"#,
                false,
                None,
                None,
                true,
            ),
        ] {
            let schema = compile_schema(&format!(
                r#"<xs:complexType name="T">{attribute}</xs:complexType>"#
            ))
            .unwrap();
            let value = &schema.complex_types["T"].attributes[0];
            assert_eq!(value.prohibited, prohibited);
            assert_eq!(value.fixed.as_deref(), fixed);
            assert_eq!(value.default.as_deref(), default);
            assert_eq!(value.inheritable, inheritable);
        }
    }

    fn raw_attribute_ctx(schema: &str) -> (Ctx, NodeHandle) {
        let doc = Document::parse(StringEventReader::from_str(schema)).expect("test schema parses");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("schema root");
        let attribute = xsd_children(NodeRef::new(&doc as &dyn Navigator, root))
            .filter(|&node| node.local_name() == Some("complexType"))
            .flat_map(|complex| xsd_children(complex))
            .find(|&node| node.local_name() == Some("attribute"))
            .expect("local test attribute")
            .handle();
        let mut ctx = Ctx {
            docs: vec![Box::new(doc)],
            regex_scratch: RefCell::new(crate::xsd::validate::regex::MatchScratch::default()),
            value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
            enumeration_namespace_pool: RefCell::default(),
            loaded_schemas: SecureMap::new(),
            namespace_copies: BTreeMap::new(),
            doc_effective_ns: vec![None],
            target_ns: None,
            attribute_form_qualified: false,
            elements: BTreeMap::new(),
            elements_ns: BTreeMap::new(),
            attributes: BTreeMap::new(),
            attributes_ns: BTreeMap::new(),
            groups: BTreeMap::new(),
            attribute_groups: BTreeMap::new(),
            complex_types: BTreeMap::new(),
            simple_types: BTreeMap::new(),
            complex_types_ns: BTreeMap::new(),
            simple_types_ns: BTreeMap::new(),
            notations: BTreeSet::new(),
            notations_ns: BTreeSet::new(),
            imports_present: false,
            type_locals_unambiguous: OnceCell::new(),
            namespaceless_import: false,
            depth: Cell::new(0),
            depth_exhausted: Cell::new(false),
            group_depth_exhausted: Cell::new(false),
            parsing: RefCell::new(Vec::new()),
            options: crate::xsd::schema_options::SchemaOptions::default(),
            errors: RefCell::new(Vec::new()),
            error_context: RefCell::new(BTreeMap::new()),
            ic_index: RefCell::new(None),
            attribute_closures: RefCell::new(None),
            redefine_attribute_closures: RefCell::new(None),
            default_open_content: RefCell::new(BTreeMap::new()),
            top_level_definitions: RefCell::new(BTreeMap::new()),
            substitution_forest: OnceCell::new(),
            substitution_ancestry: RefCell::new(BTreeMap::new()),
            complex_type_cache: RefCell::new(BTreeMap::new()),
            simple_type_cache: RefCell::new(BTreeMap::new()),
            model_pool: ModelPool::default(),
            type_peak_depth: Cell::new(0),
            type_cycle_failures: Cell::new(0),
            component_expansions: Cell::new(0),
            regex_instructions: Cell::new(0),
            regex_table_work: Cell::new(0),
            regex_cache: RefCell::new(BTreeMap::new()),
            resource_failure: Cell::new(None),
        };
        register_top_level(&mut ctx, 0);
        (ctx, attribute)
    }

    #[test]
    fn campaign_named_bases_and_empty_content_helpers_handle_missing_children() {
        let (ctx, _) = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Holder"><xs:attribute name="a"/></xs:complexType>
          <xs:complexType name="Extended"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>
          <xs:simpleType name="Missing"><xs:restriction/></xs:simpleType>
          <xs:sequence/>
          <xs:openContent/>
        </xs:schema>"#,
        );
        let root = ctx.doc(0).document_element_handle().expect("root");
        let children: Vec<_> = xsd_children(NodeRef::new(ctx.doc(0), root)).collect();
        assert_eq!(
            named_derivation_base(&ctx, children[1]),
            Some(expanded_key(Some(XSD_NS), "string"))
        );
        assert_eq!(named_derivation_base(&ctx, children[2]), None);
        assert_eq!(leading_element_name(children[3]), None);
        assert!(parse_open_content_inner(children[4], None).is_none());
        let nested = Content::Elements(Group {
            compositor: Compositor::Sequence,
            particles: vec![Particle {
                min_occurs: 1,
                max_occurs: MaxOccurs::Bounded(1),
                term: Term::Group(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        min_occurs: 1,
                        max_occurs: MaxOccurs::Bounded(1),
                        term: Term::Any(Wildcard {
                            namespace: WildcardNs::Any,
                            process: ProcessContents::Skip,
                            not_qnames: Vec::new(),
                        }),
                    }],
                }),
            }],
        });
        assert!(content_has_wildcard(&nested));
        assert!(matches!(
            intersect_ns(
                &WildcardNs::Other,
                &WildcardNs::List(vec![Some("urn:target".into()), Some("urn:other".into())]),
                Some("urn:target")
            ),
            WildcardNs::List(list) if list == vec![Some("urn:other".into())]
        ));
    }

    fn restriction_type(
        content: Content,
        attribute_wildcard: Option<Wildcard>,
        attributes: Vec<AttributeDecl>,
        final_: DerivationSet,
    ) -> ComplexType {
        ComplexType {
            attributes,
            attribute_wildcard,
            content,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_,
            block: DerivationSet::default(),
            assertions: Vec::new(),
            open_content: None,
        }
    }

    fn raw_attribute_decl(name: &str, namespace: Option<&str>) -> AttributeDecl {
        AttributeDecl {
            name: name.into(),
            namespace: namespace.map(Into::into),
            simple_namespace: None,
            simple: SimpleRef::Inline(Rc::new(SimpleType::atomic(BuiltIn::String))),
            required: false,
            prohibited: false,
            fixed: None,
            default: None,
            inheritable: false,
        }
    }

    fn named_attribute_decl(name: &str, namespace: Option<&str>, ty: &str) -> AttributeDecl {
        AttributeDecl {
            simple_namespace: None,
            simple: SimpleRef::Named(ty.into()),
            ..raw_attribute_decl(name, namespace)
        }
    }

    fn attribute_wildcard(namespace: WildcardNs, process: ProcessContents) -> Wildcard {
        Wildcard {
            namespace,
            process,
            not_qnames: Vec::new(),
        }
    }

    fn raw_simple_content<'a>(ctx: &'a Ctx, type_name: &str) -> SchemaRef<'a> {
        let root = ctx.doc(0).document_element_handle().expect("schema root");
        let complex = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| {
                node.local_name() == Some("complexType")
                    && attr(node, "name").as_deref() == Some(type_name)
            })
            .expect("named complex type");
        xsd_children(complex)
            .find(|&node| node.local_name() == Some("simpleContent"))
            .expect("simple content")
    }

    fn parse_raw_simple_content(ctx: &Ctx, type_name: &str) -> ComplexType {
        let sc = raw_simple_content(ctx, type_name);
        parse_simple_content(
            sc,
            ctx,
            &mut Vec::new(),
            false,
            false,
            DerivationSet::default(),
        )
    }

    #[test]
    fn collect_ct_assertions_walks_complex_simple_and_malformed_holders() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:assert test="'base'"/></xs:complexType>
          <xs:complexType name="Complex"><xs:complexContent><xs:extension base="Base">
            <xs:assert test="'complex'"/>
          </xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Simple"><xs:simpleContent><xs:restriction base="Complex">
            <xs:assert test="'simple'"/>
          </xs:restriction></xs:simpleContent></xs:complexType>
          <xs:complexType name="Broken"><xs:simpleContent><xs:assert test="'broken'"/></xs:simpleContent></xs:complexType>
          <xs:complexType name="CycleA"><xs:complexContent><xs:extension base="CycleB"><xs:assert test="'a'"/></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="CycleB"><xs:complexContent><xs:extension base="CycleA"><xs:assert test="'b'"/></xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let assertions = |name: &str| {
            let &(idx, node) = ctx
                .complex_types
                .get(name)
                .expect("registered complex type");
            collect_ct_assertions(&ctx, NodeRef::new(ctx.doc(idx), node), &[])
                .into_iter()
                .map(|assertion| assertion.test.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(assertions("Complex"), vec!["'base'", "'complex'"]);
        assert_eq!(
            assertions("Simple"),
            vec!["'base'", "'complex'", "'simple'"]
        );
        assert_eq!(assertions("Broken"), vec!["'broken'"]);
        assert_eq!(assertions("CycleA"), vec!["'a'", "'b'", "'a'"]);

        let guard = Vec::new();
        let &(complex_idx, complex_node) = ctx.complex_types.get("Complex").unwrap();
        assert_eq!(
            collect_ct_assertions(
                &ctx,
                NodeRef::new(ctx.doc(complex_idx), complex_node),
                &guard
            )
            .len(),
            2
        );
        let &(simple_idx, simple_node) = ctx.complex_types.get("Simple").unwrap();
        assert_eq!(
            collect_ct_assertions(&ctx, NodeRef::new(ctx.doc(simple_idx), simple_node), &guard)
                .len(),
            3,
            "each completed derivation walk restores its caller's guard"
        );
        assert_eq!(guard.len(), 0);
    }

    #[test]
    fn check_complex_content_derivation_reports_each_raw_order_and_count_violation() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:complexContent><xs:extension base="xs:anyType">
            <xs:attribute name="before"/>
            <xs:sequence/><xs:choice/>
            <xs:anyAttribute/><xs:attribute name="after"/><xs:anyAttribute/>
            <xs:length value="1"/>
          </xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, _) = raw_attribute_ctx(schema);
        ctx.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);
        let root = ctx.doc(0).document_element_handle().expect("schema root");
        let extension = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| {
                node.local_name() == Some("complexType")
                    && attr(node, "name").as_deref() == Some("T")
            })
            .and_then(|complex| xsd_children(complex).next())
            .and_then(|content| xsd_children(content).next())
            .expect("complexContent extension");
        check_complex_content_derivation(extension, &ctx);

        let messages = ctx.errors.borrow().join("\n");
        for expected in [
            "a facet may not appear in a complexContent derivation",
            "a complexContent derivation may contain at most one model group",
            "a complexContent derivation may contain at most one anyAttribute",
            "a model group must precede attributes in a complexContent derivation",
            "xs:anyAttribute must be the last attribute in a complexContent derivation",
        ] {
            assert!(
                messages.contains(expected),
                "missing error: {expected}\n{messages}"
            );
        }
    }

    #[test]
    fn check_complex_content_derivation_treats_any_attribute_as_an_attribute_for_ordering() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:complexContent><xs:extension base="xs:anyType">
            <xs:anyAttribute/><xs:sequence/>
          </xs:extension></xs:complexContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().expect("schema root");
        let extension = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .find(|&node| {
                node.local_name() == Some("complexType")
                    && attr(node, "name").as_deref() == Some("T")
            })
            .and_then(|complex| xsd_children(complex).next())
            .and_then(|content| xsd_children(content).next())
            .expect("complexContent extension");
        check_complex_content_derivation(extension, &ctx);
        let errors = ctx.errors.borrow();
        assert!(
            errors.iter().any(|error| error
                == "a model group must precede attributes in a complexContent derivation"),
            "{errors:?}"
        );
    }

    #[test]
    fn check_all_group_reference_distinguishes_occurrences_and_parent_compositors() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="G"><xs:annotation/><xs:all/></xs:group>
          <xs:complexType name="Sequence"><xs:sequence>
            <xs:group ref="G" minOccurs="2" maxOccurs="2"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="NestedAll"><xs:all>
            <xs:group ref="G" minOccurs="0" maxOccurs="0"/>
          </xs:all></xs:complexType>
          <xs:complexType name="Xsd10All"><xs:all>
            <xs:group ref="G" minOccurs="1" maxOccurs="1"/>
          </xs:all></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().expect("schema root");
        let refs: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| {
                ctx.doc(0).local_name(node) == Some("group")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                        == Some("G")
            })
            .collect();
        assert_eq!(refs.len(), 3);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[0]), &ctx);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[1]), &ctx);
        let messages = ctx.errors.borrow().join("\n");
        for expected in [
            "a reference to an all-group must have minOccurs/maxOccurs 0 or 1",
            "a reference to an all-group nested in an all must have minOccurs = maxOccurs = 1",
            "a reference to an all-group may not be nested inside another model group",
        ] {
            assert!(
                messages.contains(expected),
                "missing error: {expected}\n{messages}"
            );
        }

        let (mut xsd10, _) = raw_attribute_ctx(schema);
        xsd10.options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let root = xsd10.doc(0).document_element_handle().expect("schema root");
        let xsd10_ref = xsd10
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| {
                xsd10.doc(0).local_name(node) == Some("group")
                    && attr(NodeRef::new(xsd10.doc(0) as &dyn Navigator, node), "ref").as_deref()
                        == Some("G")
            })
            .nth(2)
            .expect("XSD 1.0 all reference");
        check_all_group_reference(
            NodeRef::new(xsd10.doc(0) as &dyn Navigator, xsd10_ref),
            &xsd10,
        );
        assert!(xsd10.errors.borrow().iter().any(|error| error
            == "a reference to an all-group may not be nested inside another model group"));
    }

    #[test]
    fn element_restriction_rejects_expanded_key_with_colon_before_anytype_and_simple_content_inline_parses_facets_once()
     {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base">
            <xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent>
          </xs:complexType>
          <xs:complexType name="Derived">
            <xs:simpleContent>
              <xs:restriction base="Base">
                <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
                <xs:minLength value="bad"/>
              </xs:restriction>
            </xs:simpleContent>
          </xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        assert!(!element_restriction_type_ok(
            &ctx,
            &expanded_key(Some(XSD_NS), "int"),
            "\u{1f}p:anyType",
            0,
        ));

        let err = compile(schema, &|_| None).unwrap_err();
        let count = err.matches("invalid 'minLength' facet value").count();
        // simple_content_from_base + inline_simple_type parse facets once each (2); the
        // complex-base match arm must not parse them a third time when inline_simple_type is Some.
        assert_eq!(count, 2, "expected two facet parse errors, got: {err}");
    }

    #[test]
    fn check_all_group_reference_reads_each_occurrence_and_parent_condition() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="G"><xs:all/></xs:group>
          <xs:complexType name="MinOnly"><xs:sequence><xs:group ref="G" minOccurs="2"/></xs:sequence></xs:complexType>
          <xs:complexType name="NestedMax"><xs:all><xs:group ref="G" minOccurs="1" maxOccurs="0"/></xs:all></xs:complexType>
          <xs:complexType name="EmptyMin"><xs:all><xs:group ref="G" minOccurs="" maxOccurs=""/></xs:all></xs:complexType>
          <xs:complexType name="Xyzzy"><xs:all><xs:group ref="G" minOccurs="xyzzy" maxOccurs="xyzzy"/></xs:all></xs:complexType>
          <xs:group ref="G" minOccurs="0" maxOccurs="0"/>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().expect("schema root");
        let refs: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| {
                ctx.doc(0).local_name(node) == Some("group")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").as_deref()
                        == Some("G")
            })
            .collect();
        assert_eq!(refs.len(), 5);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[0]), &ctx);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[1]), &ctx);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[2]), &ctx);
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[3]), &ctx);
        let messages = ctx.errors.borrow().join("\n");
        assert!(
            messages.contains("minOccurs/maxOccurs 0 or 1"),
            "{messages}"
        );
        assert!(messages.contains("minOccurs = maxOccurs = 1"), "{messages}");
        assert_eq!(
            ctx.errors.borrow().len(),
            7,
            "each reference contributes its independently observable violations"
        );

        let before = ctx.errors.borrow().len();
        check_all_group_reference(NodeRef::new(ctx.doc(0) as &dyn Navigator, refs[4]), &ctx);
        assert_eq!(
            ctx.errors.borrow().len(),
            before,
            "a top-level reference is not nested in an xs:all"
        );
    }

    #[test]
    fn check_group_or_attribute_group_reports_global_and_local_raw_shapes() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group maxOccurs="2"><xs:sequence minOccurs="1" maxOccurs="2"/></xs:group>
          <xs:group name="NoModel"/>
          <xs:attributeGroup name="Attrs"><xs:attribute name="dup"/><xs:attribute name="dup"/><xs:element name="bad"/></xs:attributeGroup>
          <xs:complexType name="T"><xs:sequence>
            <xs:group name="local-name"/><xs:group ref="missing"><xs:element name="bad"/></xs:group>
            <xs:attributeGroup name="local-name"/><xs:attributeGroup ref="missing"><xs:element name="bad"/></xs:attributeGroup>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        for node in xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root)) {
            match node.local_name() {
                Some("group") => check_group_or_attribute_group(node, &ctx, "group", true),
                Some("attributeGroup") => {
                    check_group_or_attribute_group(node, &ctx, "attributeGroup", true)
                }
                Some("complexType") if attr(node, "name").as_deref() == Some("T") => {
                    for local in node.descendants().filter(|&child| {
                        matches!(child.local_name(), Some("group" | "attributeGroup"))
                    }) {
                        let name = local.local_name().unwrap();
                        check_group_or_attribute_group(local, &ctx, name, false);
                    }
                }
                _ => {}
            }
        }
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "global xs:group requires a 'name'",
            "a global xs:group definition must not have 'maxOccurs'",
            "named xs:group must contain exactly one all/sequence/choice",
            "the model group of a named xs:group must not have 'minOccurs'",
            "the model group of a named xs:group must not have 'maxOccurs'",
            "duplicate attribute",
            "an xs:attributeGroup may only contain attributes and attributeGroup references",
            "local xs:group must be a 'ref', not a named definition",
            "an xs:group reference may only contain an annotation",
            "local xs:attributeGroup must be a 'ref', not a named definition",
            "an xs:attributeGroup reference may only contain an annotation",
        ] {
            assert!(errors.contains(expected), "missing: {expected}\n{errors}");
        }
    }

    #[test]
    fn check_group_or_attribute_group_keeps_annotation_and_name_paths_isolated() {
        let global = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="Annotated"><xs:group ref="not-a-compositor"/></xs:group>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(global);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let group = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .next()
            .unwrap();
        let children: Vec<_> = xsd_children(group).collect();
        assert_eq!(children.len(), 1);
        let child = children[0];
        assert_eq!(child.namespace_uri(), Some(XSD_NS));
        assert_eq!(child.local_name(), Some("group"));
        assert_eq!(
            child,
            group
                .child_elements()
                .next()
                .expect("group child")
                .as_node()
        );
        assert_eq!(named_group_compositor_count(group), 0);
        check_group_or_attribute_group(group, &ctx, "group", true);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            ["named xs:group must contain exactly one all/sequence/choice"],
            "GROUP_ONE_NODE_FRESH_MARKER"
        );

        let valid_refs = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence>
            <xs:group ref="missing"><xs:annotation/></xs:group>
            <xs:attributeGroup ref="missing"><xs:annotation/></xs:attributeGroup>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(valid_refs);
        let root = ctx.doc(0).document_element_handle().unwrap();
        for node in ctx.doc(0).cursor_descendants(root).filter(|&node| {
            matches!(
                ctx.doc(0).local_name(node),
                Some("group" | "attributeGroup")
            ) && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").is_some()
        }) {
            let local = ctx.doc(0).local_name(node).unwrap();
            check_group_or_attribute_group(
                NodeRef::new(ctx.doc(0) as &dyn Navigator, node),
                &ctx,
                local,
                false,
            );
        }
        assert!(ctx.errors.borrow().is_empty());

        let names = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence>
            <xs:group name="local-group"/><xs:attributeGroup name="local-attributes"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(names);
        let root = ctx.doc(0).document_element_handle().unwrap();
        for node in ctx.doc(0).cursor_descendants(root).filter(|&node| {
            matches!(
                ctx.doc(0).local_name(node),
                Some("group" | "attributeGroup")
            ) && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "name").is_some()
        }) {
            let local = ctx.doc(0).local_name(node).unwrap();
            assert!(local_group_has_name(NodeRef::new(
                ctx.doc(0) as &dyn Navigator,
                node
            )));
            assert_eq!(is_model_group(local), local == "group");
            check_group_or_attribute_group(
                NodeRef::new(ctx.doc(0) as &dyn Navigator, node),
                &ctx,
                local,
                false,
            );
        }
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            [
                "local xs:group must be a 'ref', not a named definition",
                "local xs:attributeGroup must be a 'ref', not a named definition"
            ]
        );
    }

    #[test]
    fn leading_element_name_distinguishes_required_names_refs_and_sequences() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
          <xs:complexType name="T"><xs:sequence>
            <xs:element name="one" minOccurs="1"/><xs:element name="two" minOccurs="2"/>
            <xs:element name="optional" minOccurs="0"/><xs:element ref="p:referenced"/>
            <xs:sequence minOccurs="1"><xs:element name="nested"/></xs:sequence>
            <xs:sequence minOccurs="0"><xs:element name="hidden"/></xs:sequence>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let nodes: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| matches!(ctx.doc(0).local_name(node), Some("element" | "sequence")))
            .collect();
        let names: Vec<_> = nodes
            .iter()
            .map(|&node| leading_element_name(NodeRef::new(ctx.doc(0) as &dyn Navigator, node)))
            .collect();
        assert!(names.contains(&Some("one".into())));
        assert!(names.contains(&Some("two".into())));
        assert!(names.contains(&Some("referenced".into())));
        assert!(names.contains(&Some("nested".into())));
        assert!(names.contains(&None));
        let optional = nodes
            .iter()
            .copied()
            .find(|&node| {
                attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "name").as_deref()
                    == Some("optional")
            })
            .unwrap();
        assert_eq!(
            leading_element_name(NodeRef::new(ctx.doc(0) as &dyn Navigator, optional)),
            None
        );
        let nested_sequence = nodes
            .iter()
            .copied()
            .find(|&node| {
                ctx.doc(0).local_name(node) == Some("sequence")
                    && attr(
                        NodeRef::new(ctx.doc(0) as &dyn Navigator, node),
                        "minOccurs",
                    )
                    .as_deref()
                        == Some("1")
            })
            .unwrap();
        assert_eq!(
            leading_element_name(NodeRef::new(ctx.doc(0) as &dyn Navigator, nested_sequence))
                .as_deref(),
            Some("nested")
        );
        let hidden_sequence = nodes
            .iter()
            .copied()
            .find(|&node| {
                ctx.doc(0).local_name(node) == Some("sequence")
                    && attr(
                        NodeRef::new(ctx.doc(0) as &dyn Navigator, node),
                        "minOccurs",
                    )
                    .as_deref()
                        == Some("0")
            })
            .unwrap();
        assert_eq!(
            leading_element_name(NodeRef::new(ctx.doc(0) as &dyn Navigator, hidden_sequence)),
            None
        );
    }

    #[test]
    fn check_all_group_occurrence_distinguishes_bounds_duplicates_and_nesting() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence>
            <xs:all maxOccurs="0"><xs:any/><xs:element name="dup"/><xs:element ref="dup"/></xs:all>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Unbounded"><xs:all minOccurs="0" maxOccurs="unbounded"/></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let alls: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| ctx.doc(0).local_name(node) == Some("all"))
            .collect();
        assert_eq!(alls.len(), 2);
        check_all_group_occurrence(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[0]), &ctx);
        check_all_group_occurrence(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[1]), &ctx);
        let errors = ctx.errors.borrow().join("\n");
        for expected in [
            "xs:all minOccurs exceeds maxOccurs",
            "xs:all has a duplicate element \"dup\"",
            "xs:all may not be nested inside another model group",
            "xs:all must have maxOccurs 1",
        ] {
            assert!(errors.contains(expected), "missing: {expected}\n{errors}");
        }
    }

    #[test]
    fn check_all_group_occurrence_keeps_default_bounds_and_non_elements_independent() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="MissingMin"><xs:all maxOccurs="0"/></xs:complexType>
              <xs:complexType name="InvalidMin"><xs:all minOccurs="bad" maxOccurs="1"/></xs:complexType>
              <xs:complexType name="NonElement"><xs:all><xs:group ref="dup"/><xs:element name="dup"/></xs:all></xs:complexType>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let alls: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&n| ctx.doc(0).local_name(n) == Some("all"))
            .collect();
        assert_eq!(
            parsed_all_occurrence_bounds(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[0])),
            (1, Some(0))
        );
        assert_eq!(
            parsed_all_occurrence_bounds(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[1])),
            (1, Some(1))
        );
        assert_eq!(
            parsed_all_occurrence_bounds(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[2])),
            (1, None)
        );
        check_all_group_occurrence(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[0]), &ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|e| e == "xs:all minOccurs exceeds maxOccurs")
        );
        ctx.errors.borrow_mut().clear();
        check_all_group_occurrence(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[1]), &ctx);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            ["xs:all must have minOccurs 0 or 1"]
        );
        ctx.errors.borrow_mut().clear();
        check_all_group_occurrence(NodeRef::new(ctx.doc(0) as &dyn Navigator, alls[2]), &ctx);
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn check_extension_content_distinguishes_simple_mixed_and_all_models() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let content = |compositor| {
            Content::Elements(Group {
                compositor,
                particles: vec![Particle {
                    term: Term::Any(Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Strict,
                        not_qnames: Vec::new(),
                    }),
                    min_occurs: 1,
                    max_occurs: MaxOccurs::Bounded(1),
                }],
            })
        };
        let simple = restriction_type(
            Content::Simple(SimpleRef::Inline(Rc::new(SimpleType::atomic(
                BuiltIn::String,
            )))),
            None,
            Vec::new(),
            DerivationSet::default(),
        );
        check_extension_content(
            &ctx,
            "missing",
            &simple,
            &content(Compositor::Sequence),
            false,
        );

        let non_mixed = restriction_type(
            content(Compositor::Sequence),
            None,
            Vec::new(),
            DerivationSet::default(),
        );
        check_extension_content(&ctx, "missing", &non_mixed, &Content::Empty, true);

        let all = restriction_type(
            content(Compositor::All),
            None,
            Vec::new(),
            DerivationSet::default(),
        );
        check_extension_content(&ctx, "missing", &all, &content(Compositor::Sequence), false);
        check_extension_content(
            &ctx,
            "missing",
            &non_mixed,
            &content(Compositor::All),
            false,
        );
        let errors = ctx.errors.borrow().join("\n");
        assert_eq!(
            errors
                .matches("cannot extend a simple-content type with element content")
                .count(),
            1
        );
        assert_eq!(
            errors
                .matches("an extension may not turn a non-mixed base into a mixed type")
                .count(),
            1
        );
        assert_eq!(
            errors
                .matches("xs:all must be the entire content model of a type")
                .count(),
            2
        );
    }

    #[test]
    fn parse_group_ref_resolves_each_compositor_and_restores_its_guard() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="seq"><xs:sequence><xs:element name="s"/></xs:sequence></xs:group>
          <xs:group name="choice"><xs:choice><xs:element name="c"/></xs:choice></xs:group>
          <xs:group name="all"><xs:all><xs:element name="a"/></xs:all></xs:group>
          <xs:complexType name="T"><xs:sequence>
            <xs:group ref="seq"/><xs:group ref="choice"/><xs:group ref="all"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let refs: Vec<_> = ctx
            .doc(0)
            .cursor_descendants(root)
            .filter(|&node| {
                ctx.doc(0).local_name(node) == Some("group")
                    && attr(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), "ref").is_some()
            })
            .collect();
        let mut guard = Vec::new();
        let compositors: Vec<_> = refs
            .iter()
            .map(|&node| {
                let group = parse_group_ref(
                    NodeRef::new(ctx.doc(0) as &dyn Navigator, node),
                    &ctx,
                    &mut guard,
                    0,
                )
                .unwrap();
                assert_eq!(guard.len(), 0);
                group.compositor
            })
            .collect();
        assert_eq!(
            compositors,
            vec![Compositor::Sequence, Compositor::Choice, Compositor::All]
        );
    }

    #[test]
    fn parse_group_ref_uses_redefine_original_compositor_and_guard() {
        let redef = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:redefine schemaLocation="base">
                <xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
                <xs:group name="choice"><xs:sequence><xs:group ref="choice"/></xs:sequence></xs:group>
                <xs:group name="sequence"><xs:sequence><xs:group ref="sequence"/></xs:sequence></xs:group>
              </xs:redefine>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#)).unwrap();
        let original = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:group name="g"><xs:all><xs:element name="a"/></xs:all></xs:group>
              <xs:group name="choice"><xs:choice><xs:element name="c"/></xs:choice></xs:group>
              <xs:group name="sequence"><xs:sequence><xs:element name="s"/></xs:sequence></xs:group>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        ).0;
        ctx.docs = vec![redef, original]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.loaded_schemas
            .insert(CompactString::from("base"), LoadedSchema::Document(1));
        ctx.doc_effective_ns = vec![None, None];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        let original_root = ctx.doc(1).document_element_handle().unwrap();
        for (name, compositor) in [("g", "all"), ("choice", "choice"), ("sequence", "sequence")] {
            let original_group =
                xsd_children(NodeRef::new(ctx.doc(1) as &dyn Navigator, original_root))
                    .find(|&node| attr(node, "name").as_deref() == Some(name))
                    .unwrap();
            let child = group_compositor_child(original_group).unwrap();
            assert_eq!(child.local_name(), Some(compositor));
        }
        let root = ctx.doc(0).document_element_handle().unwrap();
        let redefine = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .next()
            .unwrap();
        let mut guard = Vec::new();
        let references: Vec<_> = redefine
            .descendants()
            .filter(|&node| node.local_name() == Some("group") && attr(node, "ref").is_some())
            .collect();
        let mut compositors = Vec::new();
        for reference in references {
            compositors.push(
                parse_group_ref(reference, &ctx, &mut guard, 0)
                    .unwrap()
                    .compositor,
            );
            assert_eq!(guard.len(), 0);
        }
        assert_eq!(
            compositors,
            vec![Compositor::All, Compositor::Choice, Compositor::Sequence]
        );
    }

    #[test]
    fn parse_group_ref_observes_guarded_normal_mutual_recursion_descent() {
        let _recording = GroupRefRecording::start();
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:group name="first"><xs:sequence><xs:group ref="second"/></xs:sequence></xs:group>
          <xs:group name="second"><xs:sequence><xs:group ref="first"/></xs:sequence></xs:group>
          <xs:complexType name="T"><xs:sequence><xs:group ref="first"/></xs:sequence></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let doc = ctx.doc(0);
        let root = doc.document_element_handle().unwrap();
        let ty = xsd_children(NodeRef::new(doc as &dyn Navigator, root))
            .find(|&node| attr(node, "name").as_deref() == Some("T"))
            .unwrap();
        let reference = xsd_children(xsd_children(ty).next().unwrap())
            .next()
            .unwrap();
        assert_eq!(take_group_ref_descents().len(), 0);
        let mut guard = Vec::new();
        parse_group_ref(reference, &ctx, &mut guard, 0).unwrap();
        assert_eq!(guard.len(), 0);
        assert_eq!(
            take_group_ref_descents(),
            vec![
                GroupRefDescent {
                    branch: "normal",
                    guard: vec!["\u{1f}first".into()],
                    depth: 0,
                },
                GroupRefDescent {
                    branch: "normal",
                    guard: vec!["\u{1f}first".into(), "\u{1f}second".into()],
                    depth: 1,
                },
            ]
        );
    }

    #[test]
    fn parse_group_ref_observes_guarded_redefine_original_self_recursion_descent() {
        let _recording = GroupRefRecording::start();
        let redef = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:redefine schemaLocation="base">
                <xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
              </xs:redefine>
              <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
            </xs:schema>"#,
        ))
        .unwrap();
        let original = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
            </xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = raw_attribute_ctx(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType></xs:schema>"#,
        )
        .0;
        ctx.docs = vec![redef, original]
            .into_iter()
            .map(|doc| Box::new(doc) as OwnedDocument)
            .collect();
        ctx.loaded_schemas
            .insert(CompactString::from("base"), LoadedSchema::Document(1));
        ctx.doc_effective_ns = vec![None, None];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        let root = ctx.doc(0).document_element_handle().unwrap();
        let redefine = xsd_children(NodeRef::new(ctx.doc(0) as &dyn Navigator, root))
            .next()
            .unwrap();
        let reference = redefine
            .descendants()
            .find(|&node| attr(node, "ref").is_some())
            .unwrap();
        assert_eq!(take_group_ref_descents().len(), 0);
        let mut guard = Vec::new();
        parse_group_ref(reference, &ctx, &mut guard, 0).unwrap();
        assert_eq!(guard.len(), 0);
        assert_eq!(
            take_group_ref_descents(),
            vec![GroupRefDescent {
                branch: "redefine-original",
                guard: vec!["\u{1f}g".into()],
                depth: 0,
            }]
        );
    }

    #[test]
    fn group_ref_recording_is_disabled_and_cleared_after_unwinding() {
        let result = panic::catch_unwind(|| {
            let _recording = GroupRefRecording::start();
            record_group_ref_descent("normal", &["first".into()], 0);
            assert_eq!(take_group_ref_descents().len(), 1);
            record_group_ref_descent("normal", &["stale".into()], 1);
            panic!("exercise recording cleanup");
        });
        assert!(result.is_err());
        record_group_ref_descent("normal", &[], 2);
        assert_eq!(take_group_ref_descents().len(), 0);
        let _recording = GroupRefRecording::start();
        assert_eq!(take_group_ref_descents().len(), 0);
    }

    #[test]
    fn parse_simple_content_preserves_raw_base_attributes_wildcards_and_open_content() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:simpleContent>
            <xs:extension base="xs:string">
              <xs:attribute name="base" use="required"/>
              <xs:anyAttribute namespace="urn:base"/>
              <xs:assert test="true()"/>
              <xs:openContent mode="interleave"><xs:any namespace="urn:base"/></xs:openContent>
            </xs:extension>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="Derived"><xs:simpleContent>
            <xs:extension base="Base">
              <xs:attribute name="derived"/>
              <xs:anyAttribute namespace="urn:derived"/>
              <xs:assert test="false()"/>
              <xs:openContent mode="suffix"><xs:any namespace="urn:derived"/></xs:openContent>
            </xs:extension>
            <xs:attribute name="outer"/>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="DefaultBase"><xs:simpleContent><xs:extension/></xs:simpleContent></xs:complexType>
          <xs:complexType name="Fallback"><xs:simpleContent>
            <xs:extension base="Base"/>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="Outer"><xs:simpleContent>
            <xs:openContent mode="suffix"><xs:any namespace="urn:outer"/></xs:openContent>
            <xs:extension base="Base"/>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="ExtensionChecks"><xs:simpleContent>
            <xs:extension base="Base"><xs:attribute name="base"/></xs:extension>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="Restricted"><xs:simpleContent>
            <xs:restriction base="Base">
              <xs:attribute name="base"/>
              <xs:anyAttribute namespace="urn:derived"/>
            </xs:restriction>
          </xs:simpleContent></xs:complexType>
          <xs:complexType name="Holder"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);

        let default_base = parse_raw_simple_content(&ctx, "DefaultBase");
        assert!(matches!(
            default_base.derivation,
            Some(Derivation { method: DerivationMethod::Extension, ref base }) if base == expanded_key(Some(XSD_NS), "string").as_str()
        ));

        let derived = parse_raw_simple_content(&ctx, "Derived");
        for name in ["base", "derived", "outer"] {
            assert!(
                derived
                    .attributes
                    .iter()
                    .any(|attribute| attribute.name == name),
                "missing inherited/own raw attribute {name}"
            );
        }
        assert_eq!(derived.assertions.len(), 2);
        assert!(matches!(
            derived.open_content,
            Some(OpenContent {
                mode: OpenContentMode::Suffix,
                ..
            })
        ));
        assert!(matches!(
            derived.attribute_wildcard,
            Some(Wildcard { namespace: WildcardNs::List(ref namespaces), .. })
                if namespaces.iter().any(|ns| ns.as_deref() == Some("urn:base"))
                    && namespaces.iter().any(|ns| ns.as_deref() == Some("urn:derived"))
        ));

        let fallback = parse_raw_simple_content(&ctx, "Fallback");
        assert!(matches!(
            fallback.open_content,
            Some(OpenContent {
                mode: OpenContentMode::Interleave,
                ..
            })
        ));
        let outer = parse_raw_simple_content(&ctx, "Outer");
        assert!(matches!(
            outer.open_content,
            Some(OpenContent {
                mode: OpenContentMode::Suffix,
                ..
            })
        ));

        parse_raw_simple_content(&ctx, "ExtensionChecks");
        assert!(
            ctx.errors.borrow().is_empty(),
            "extension attribute uses are not restriction constraints"
        );

        let restricted = parse_raw_simple_content(&ctx, "Restricted");
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("restriction relaxes or prohibits required attribute")),
        );
        assert!(matches!(
            restricted.attribute_wildcard,
            Some(Wildcard { namespace: WildcardNs::List(ref namespaces), .. })
                if namespaces == &vec![Some("urn:derived".into())]
        ));
    }

    #[test]
    fn check_complex_restriction_reports_each_raw_wildcard_violation() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base" final="restriction"/>
          <xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let empty = Content::Empty;

        let simple_base = restriction_type(
            Content::Simple(SimpleRef::Inline(Rc::new(SimpleType::atomic(
                BuiltIn::String,
            )))),
            None,
            Vec::new(),
            DerivationSet::default(),
        );
        check_complex_restriction(&simple_base, "Base", &empty, false, &[], None, &ctx);

        let no_wildcard_base =
            restriction_type(Content::Empty, None, Vec::new(), DerivationSet::default());
        check_complex_restriction(
            &no_wildcard_base,
            "Base",
            &empty,
            false,
            &[],
            Some(&attribute_wildcard(
                WildcardNs::Any,
                ProcessContents::Strict,
            )),
            &ctx,
        );

        let namespace_base = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(
                WildcardNs::List(vec![Some("urn:base".into())]),
                ProcessContents::Strict,
            )),
            Vec::new(),
            DerivationSet::default(),
        );
        let wider = attribute_wildcard(
            WildcardNs::List(vec![Some("urn:other".into())]),
            ProcessContents::Strict,
        );
        check_complex_restriction(
            &namespace_base,
            "Base",
            &empty,
            false,
            &[],
            Some(&wider),
            &ctx,
        );

        let weaker = attribute_wildcard(
            WildcardNs::List(vec![Some("urn:base".into())]),
            ProcessContents::Skip,
        );
        check_complex_restriction(
            &namespace_base,
            "Base",
            &empty,
            false,
            &[],
            Some(&weaker),
            &ctx,
        );

        let defined_base = restriction_type(
            Content::Empty,
            Some(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Strict,
                not_qnames: vec![NotQName::Defined, NotQName::DefinedSibling],
            }),
            Vec::new(),
            DerivationSet::default(),
        );
        let missing_defined = attribute_wildcard(WildcardNs::Any, ProcessContents::Strict);
        check_complex_restriction(
            &defined_base,
            "Base",
            &empty,
            false,
            &[],
            Some(&missing_defined),
            &ctx,
        );

        let permits_only_base = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(
                WildcardNs::List(vec![Some("urn:base".into())]),
                ProcessContents::Strict,
            )),
            Vec::new(),
            DerivationSet::default(),
        );
        check_complex_restriction(
            &permits_only_base,
            "Base",
            &empty,
            false,
            &[raw_attribute_decl("added", Some("urn:other"))],
            None,
            &ctx,
        );

        let messages = ctx.errors.borrow().join("\n");
        for expected in [
            "a complexContent restriction requires a base type with complex content",
            "a restriction may not add an attribute wildcard absent from the base",
            "a restriction's attribute wildcard must be a subset of the base's",
            "a restriction's attribute wildcard may not weaken processContents",
            "a restriction's attribute wildcard must preserve the base's notQName ##defined/##definedSibling exclusion",
            "restriction adds attribute \"added\" not permitted by the base's wildcard",
            "the base complex type is 'final' for restriction",
        ] {
            assert!(
                messages.contains(expected),
                "missing error: {expected}\n{messages}"
            );
        }
    }

    #[test]
    fn check_complex_restriction_keeps_defined_and_attribute_identity_independent() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, _) = raw_attribute_ctx(schema);
        let empty = Content::Empty;

        let defined_base = restriction_type(
            Content::Empty,
            Some(Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Strict,
                not_qnames: vec![
                    NotQName::DefinedSibling,
                    NotQName::QName("urn:other:attr".into()),
                ],
            }),
            Vec::new(),
            DerivationSet::default(),
        );
        check_complex_restriction(
            &defined_base,
            "missing",
            &empty,
            false,
            &[],
            Some(&Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Strict,
                not_qnames: vec![NotQName::QName("urn:derived:attr".into())],
            }),
            &ctx,
        );

        let denied = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(
                WildcardNs::List(vec![Some("urn:allowed".into())]),
                ProcessContents::Strict,
            )),
            vec![
                raw_attribute_decl("same-name", Some("urn:base")),
                raw_attribute_decl("base-name", Some("urn:same")),
            ],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &denied,
            "missing",
            &empty,
            false,
            &[
                raw_attribute_decl("same-name", Some("urn:derived")),
                raw_attribute_decl("derived-name", Some("urn:same")),
            ],
            None,
            &ctx,
        );
        let messages = ctx.errors.borrow().join("\n");
        assert!(messages.contains("notQName ##defined/##definedSibling exclusion"));
        assert_eq!(
            messages
                .matches("not permitted by the base's wildcard")
                .count(),
            2,
            "attribute identity requires both name and namespace"
        );

        let (matching_ctx, _) = raw_attribute_ctx(schema);
        let matching = restriction_type(
            Content::Empty,
            Some(attribute_wildcard(
                WildcardNs::List(vec![Some("urn:allowed".into())]),
                ProcessContents::Strict,
            )),
            vec![raw_attribute_decl("shared", Some("urn:outside"))],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &matching,
            "missing",
            &empty,
            false,
            &[raw_attribute_decl("shared", Some("urn:outside"))],
            None,
            &matching_ctx,
        );
        assert!(
            matching_ctx.errors.borrow().is_empty(),
            "a matching base attribute remains permitted even if its wildcard would not admit it"
        );

        let (identity_ctx, _) = raw_attribute_ctx(schema);
        let type_base = restriction_type(
            Content::Empty,
            None,
            vec![named_attribute_decl(
                "same-name",
                Some("urn:base"),
                "xs:int",
            )],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &type_base,
            "missing",
            &empty,
            false,
            &[named_attribute_decl(
                "same-name",
                Some("urn:derived"),
                "xs:string",
            )],
            None,
            &identity_ctx,
        );
        assert!(
            identity_ctx.errors.borrow().is_empty(),
            "the type check must not pair attributes with merely one matching identity component"
        );

        let (mut ambiguous_ctx, node) = raw_attribute_ctx(schema);
        ambiguous_ctx
            .simple_types_ns
            .insert("synthetic-collision".into(), (0, node));
        let matching_types = restriction_type(
            Content::Empty,
            None,
            vec![named_attribute_decl("shared", None, "xs:int")],
            DerivationSet::default(),
        );
        check_complex_restriction(
            &matching_types,
            "missing",
            &empty,
            false,
            &[named_attribute_decl("shared", None, "xs:string")],
            None,
            &ambiguous_ctx,
        );
        assert!(
            ambiguous_ctx.errors.borrow().is_empty(),
            "ambiguous local type tables must skip an unsound type derivation check"
        );
    }

    #[test]
    fn parse_attribute_reads_each_local_value_before_model_normalization() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:attribute name="raw"
            use="prohibited" fixed="raw-fixed" default="raw-default" inheritable="true"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, node) = raw_attribute_ctx(schema);
        let attribute = parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
            .expect("raw local declaration");

        assert!(!attribute.required);
        assert!(attribute.prohibited);
        assert_eq!(attribute.fixed.as_deref(), Some("raw-fixed"));
        assert_eq!(attribute.default.as_deref(), Some("raw-default"));
        assert!(attribute.inheritable);
    }

    #[test]
    fn parse_attribute_resolves_raw_ref_and_local_value_overrides() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:raw">
          <xs:attribute name="global" fixed="global-fixed" default="global-default"
            inheritable="true"/>
          <xs:complexType name="T"><xs:attribute ref="global" use="required"
            fixed="local-fixed" default="local-default" inheritable="false"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, node) = raw_attribute_ctx(schema);
        ctx.target_ns = Some("urn:raw".into());
        ctx.doc_effective_ns[0] = Some("urn:raw".into());
        let attribute = parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
            .expect("raw ref declaration");

        assert_eq!(attribute.name, "global");
        assert_eq!(attribute.namespace.as_deref(), Some("urn:raw"));
        assert!(attribute.required);
        assert_eq!(attribute.fixed.as_deref(), Some("local-fixed"));
        assert_eq!(attribute.default.as_deref(), Some("local-default"));
        assert!(!attribute.inheritable);
    }

    #[test]
    fn parse_attribute_reads_builtin_reference_values_before_returning_early() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
          <xs:complexType name="T"><xs:attribute ref="xsi:nil" use="prohibited"
            fixed="builtin-fixed" default="builtin-default"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, node) = raw_attribute_ctx(schema);
        let attribute = parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
            .expect("raw built-in reference");

        assert_eq!(attribute.name, "nil");
        assert!(!attribute.required);
        assert!(attribute.prohibited);
        assert_eq!(attribute.fixed.as_deref(), Some("builtin-fixed"));
        assert_eq!(attribute.default.as_deref(), Some("builtin-default"));
    }

    #[test]
    fn parse_attribute_reads_ref_target_value_fallbacks_before_normalization() {
        let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attribute name="global" fixed="target-fixed" default="target-default"/>
          <xs:complexType name="T"><xs:attribute ref="global"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, node) = raw_attribute_ctx(schema);
        let attribute = parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
            .expect("raw ref declaration");

        assert_eq!(attribute.name, "global");
        assert_eq!(attribute.fixed.as_deref(), Some("target-fixed"));
        assert_eq!(attribute.default.as_deref(), Some("target-default"));
    }

    #[test]
    fn parse_attribute_reads_target_namespace_and_form_from_raw_context() {
        let explicit = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:attribute name="raw" targetNamespace="urn:explicit"/></xs:complexType>
        </xs:schema>"#;
        let (ctx, node) = raw_attribute_ctx(explicit);
        assert_eq!(
            parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
                .expect("explicit target namespace")
                .namespace
                .as_deref(),
            Some("urn:explicit")
        );

        let unqualified = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:attribute name="raw"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, node) = raw_attribute_ctx(unqualified);
        ctx.target_ns = Some("urn:context".into());
        ctx.doc_effective_ns[0] = Some("urn:context".into());
        ctx.attribute_form_qualified = true;
        assert_eq!(
            parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
                .expect("unqualified raw declaration")
                .namespace,
            None,
            "a document root must prevent context-only form defaults from applying"
        );

        let qualified = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:attribute name="raw" form="qualified"/></xs:complexType>
        </xs:schema>"#;
        let (mut ctx, node) = raw_attribute_ctx(qualified);
        ctx.doc_effective_ns[0] = Some("urn:form".into());
        assert_eq!(
            parse_attribute(NodeRef::new(ctx.doc(0) as &dyn Navigator, node), &ctx)
                .expect("qualified raw declaration")
                .namespace
                .as_deref(),
            Some("urn:form")
        );
    }
}
