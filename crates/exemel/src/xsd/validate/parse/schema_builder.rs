//! Compiled schema construction and element/type finalization.

use super::super::model::ReferenceId;
use super::*;
use crate::U64Cell;
use crate::dom::NodeSource;
use alloc::sync::Arc;

pub(super) fn build_schema(ctx: &Ctx, target_ns: Option<CompactString>) -> Schema {
    let has_unresolved_types = check_bound_type_references(ctx);
    let mut schema = Schema::new();
    schema.has_unresolved_types = has_unresolved_types;
    schema.target_namespace = target_ns;
    schema.xsd11 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11;
    schema.notations.clone_from(&ctx.notations);
    schema.notations_ns.clone_from(&ctx.notations_ns);
    build_global_attributes(ctx, &mut schema);
    build_named_complex_types(ctx, &mut schema);
    build_named_simple_types(ctx, &mut schema);
    build_recursive_inline_types(ctx, &mut schema);
    build_global_elements(ctx, &mut schema);
    finish_schema(ctx, &mut schema);
    schema
}

fn check_bound_type_references(ctx: &Ctx) -> bool {
    let mut unresolved = false;
    for doc in &ctx.docs {
        let mut pending: Vec<_> = doc
            .root()
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        while let Some(node) = pending.pop() {
            if vc_excluded(node) || node.namespace_uri() != Some(XSD_NS) {
                // #[gamma::skip(loop.continue_to_break, tag = "equivalent", reason = "Only the validated schema root and xsd_children enter pending; xsd_children already excludes foreign namespaces and vc_excluded nodes, so this skip branch is unreachable.")]
                continue;
            }
            if !ctx.charge_expansions(1) {
                return unresolved;
            }
            if matches!(
                node.local_name(),
                Some("annotation" | "appinfo" | "documentation")
            ) {
                continue;
            }
            pending.extend(xsd_children(node));
            for name in ["type", "base", "itemType", "memberTypes"] {
                if let Some(value) = attr(node, name) {
                    for qname in value.split_whitespace() {
                        if let Some((prefix, local)) = qname.split_once(':')
                            && (node.namespace_for_prefix(Some(prefix)).is_none()
                                || BuiltIn::NcName.validate_lexical(prefix).is_err()
                                || BuiltIn::NcName.validate_lexical(local).is_err())
                        {
                            ctx.error_at(node, format!("invalid type reference {qname:?}"));
                            continue;
                        }
                        let key = type_reference_key(ctx, node, qname);
                        let builtin = key_ns(&key) == Some(XSD_NS)
                            && (!matches!(BuiltIn::resolve(key_local(&key)), BuiltIn::Unsupported)
                                || matches!(key_local(&key), "anyType" | "anyAtomicType"));
                        if !builtin
                            && !ctx.complex_types_ns.contains_key(&key)
                            && !ctx.simple_types_ns.contains_key(&key)
                        {
                            if ctx.ns_is_knowable(key_ns(&key)) {
                                ctx.error_at(
                                    node,
                                    format!("type reference {qname:?} could not be resolved"),
                                );
                            } else {
                                unresolved = true;
                            }
                        }
                    }
                }
            }
        }
    }
    unresolved
}

/// Lift anonymous types that can re-enter their enclosing type or named model group into the
/// existing reference arena. Element boundaries retain type identity instead of expanding cycles.
fn inline_reference(ctx: &Ctx, node: SchemaRef<'_>) -> Option<TypeRef> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Valid named complex types are top-level definitions; their ancestors still satisfy neither nested-type nor named-group admission after this guard is skipped.")]
    attr(
        node,
        // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "Named complex types are top-level definitions and still fail the later nested-type/named-group admission when the name lookup misses.")]
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Named complex types are top-level definitions and still fail the later nested-type/named-group admission when the name lookup misses.")]
        "name",
    )
    .is_some()
    {
        return None;
    }
    let derivation = xsd_children(node)
        .find(|&c| is_xsd(c, "complexContent"))
        .and_then(|content| {
            xsd_children(content).find(|&c| is_xsd(c, "extension") || is_xsd(c, "restriction"))
        });
    let base = derivation.and_then(|derivation| {
        attr(derivation, "base").and_then(|base| resolve_base_complex_type(ctx, derivation, &base))
    });
    let mut needs_reference = derivation.is_some_and(|derivation| is_xsd(derivation, "extension"));
    let mut parent = node.parent();
    let mut nested = false;
    let mut in_named_group = false;
    while let Some(at) = parent {
        if !ctx.charge_expansions(1) {
            return None;
        }
        if vc_excluded(at)
            || matches!(
                at.local_name(),
                Some("annotation" | "appinfo" | "documentation")
            )
        {
            return None;
        }
        if is_xsd(at, "complexType") {
            nested = true;
            needs_reference |= base.is_some_and(|(idx, handle)| {
                handle == at.handle() && ptr::addr_eq(ctx.doc(idx), at.document())
            });
        }
        in_named_group |= is_xsd(at, "group") && attr(at, "name").is_some();
        parent = at.parent();
    }
    if !in_named_group && (!nested || !needs_reference) {
        return None;
    }
    let idx =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Inline-reference scanning obtains this node from registered ctx.docs, so its owning document is necessarily indexed.")]
    ctx
        .docs
        .iter()
        .position(|doc| ptr::addr_eq(doc.as_ref(), node.document()))?;
    Some(TypeRef::Named {
        ns: Some(
            ctx.model_pool
                .string(super::super::schema::ANONYMOUS_TYPE_NS),
        ),
        local: format!("{idx}:{:?}", node.handle()).into(),
        linked: ReferenceId::default(),
    })
}

fn build_recursive_inline_types(ctx: &Ctx, schema: &mut Schema) {
    for doc in &ctx.docs {
        for node in doc
            .root()
            .descendants()
            .filter(|&node| is_xsd(node, "complexType"))
        {
            #[cfg(test)]
            tests::record_build_visit(0);
            if ctx.resource_exhausted() {
                return;
            }
            if let Some(TypeRef::Named { ns, local, .. }) = inline_reference(ctx, node) {
                let ct = parse_complex_type(node, ctx, &mut Vec::new());
                schema
                    .complex_types_ns
                    .insert(expanded_key(ns.as_deref(), &local), Rc::new(ct));
            }
        }
    }
}

#[inline(never)]
fn build_global_attributes(ctx: &Ctx, schema: &mut Schema) {
    for (key, (idx, node)) in &ctx.attributes_ns {
        #[cfg(test)]
        tests::record_build_visit(1);
        if ctx.resource_exhausted() {
            break;
        }
        // The key already carries the defining document's effective namespace, so same-local-name
        // global attributes across imported namespaces are all registered (XSTS suntest/xsd021).
        schema.global_attributes.insert(key.clone());
        // Keep the declaration too, so a strict/lax attribute wildcard can assess a matched
        // attribute against its type (XSTS DataTypes_w3c/dateTime013 and friends).
        if let Some(decl) =
            parse_attribute(NodeRef::new(ctx.doc(*idx) as &dyn Navigator, *node), ctx)
        {
            schema.global_attribute_decls.insert(key.clone(), decl);
        }
    }
}

#[inline(never)]
fn build_named_complex_types(ctx: &Ctx, schema: &mut Schema) {
    for (key, (idx, node)) in &ctx.complex_types_ns {
        #[cfg(test)]
        tests::record_build_visit(2);
        if ctx.resource_exhausted() {
            break;
        }
        let ct = Rc::new(parse_complex_type(
            NodeRef::new(ctx.doc(*idx) as &dyn Navigator, *node),
            ctx,
            &mut Vec::new(),
        ));
        let local = key_local(key).to_string();
        schema
            .type_namespaces
            .insert(local.clone(), key_ns(key).map(ToString::to_string));
        schema.complex_types_ns.insert(key.clone(), Rc::clone(&ct));
        // Retain the legacy projection; compiled references bind through the expanded index.
        schema.complex_types.insert(local, ct);
    }
}

#[inline(never)]
fn build_named_simple_types(ctx: &Ctx, schema: &mut Schema) {
    for (key, (idx, node)) in &ctx.simple_types_ns {
        #[cfg(test)]
        tests::record_build_visit(3);
        if ctx.resource_exhausted() {
            break;
        }
        let st =
            parse_shared_simple_type(NodeRef::new(ctx.doc(*idx) as &dyn Navigator, *node), ctx);
        let local = key_local(key).to_string();
        schema
            .type_namespaces
            .insert(local.clone(), key_ns(key).map(ToString::to_string));
        // Derivation edges have the same expanded identity as references used for validation,
        // descending through any nested inline `<xs:simpleType>` restrictions when `@base` is
        // omitted on the outer `<xs:restriction>`.
        let effective =
            unwrap_inline_simple_restriction(NodeRef::new(ctx.doc(*idx) as &dyn Navigator, *node));
        if let Some(restriction) = xsd_children(effective).find(|&c| is_xsd(c, "restriction"))
            && let Some(base) = attr(restriction, "base")
        {
            schema
                .simple_type_bases
                .insert(key.clone(), type_reference_key(ctx, restriction, &base));
        }
        schema.simple_types_ns.insert(key.clone(), Rc::clone(&st));
        schema.simple_types.insert(local, st);
    }
}

#[inline(never)]
fn build_global_elements(ctx: &Ctx, schema: &mut Schema) {
    for (idx, node) in ctx.elements_ns.values() {
        #[cfg(test)]
        tests::record_build_visit(4);
        if ctx.resource_exhausted() {
            break;
        }
        let node = NodeRef::new(ctx.doc(*idx), *node);
        let decl = parse_element(node, ctx, &mut Vec::new(), true);
        // XSD 1.1 allows a member to name several substitution-group heads (a whitespace-separated
        // list); register it under each resolved expanded head key so substitution-group-overlap
        // UPA and cross-namespace substitutions work accurately (XSTS All/all242, all303, addB132).
        for (head_ns, head_local) in &decl.substitution_group {
            schema
                .substitutions
                .entry(expanded_key(head_ns.as_deref(), head_local))
                .or_default()
                .insert(expanded_key(decl.namespace.as_deref(), &decl.name));
        }
        let key = expanded_key(decl.namespace.as_deref(), &decl.name);
        schema.elements.insert(key, decl);
    }
}

#[inline(never)]
fn finish_schema(ctx: &Ctx, schema: &mut Schema) {
    if ctx.resource_exhausted() {
        return;
    }
    // A substitution-group member with no type of its own inherits the head element's {type
    // definition} (XSD Element Declaration default). Resolve transitively so a chain of typeless
    // members all pick up the concrete head type (XSTS ElemDecl/typeDef00204m).
    let member_keys: Vec<String> = schema
        .elements
        .iter()
        .filter(|(_, d)| d.implicit_any_type && !d.substitution_group.is_empty())
        .map(|(k, _)| k.clone())
        .collect();
    for key in member_keys {
        if let Some(inherited) = resolve_substitution_head_type(schema, &key, ctx)
            && let Some(d) = schema.elements.get_mut(&key)
        {
            d.type_ref = inherited;
            d.implicit_any_type = false;
        }
    }
    resolve_restriction_attribute_inheritance(schema, ctx);
    let schema = &mut **schema;
    for (key, ct) in &schema.complex_types_ns {
        if schema
            .type_namespaces
            .get(key_local(key))
            .is_some_and(|ns| ns.as_deref() == key_ns(key))
        {
            #[cfg(test)]
            tests::LEGACY_COMPLEX_WRITES.with(|count| count.set(count.get() + 1));
            schema
                .complex_types
                .insert(key_local(key).to_string(), Rc::clone(ct));
        }
    }
}

/// Follow a typeless substitution-group member's head chain (over the raw parse nodes) to the first
/// head carrying an explicit `type`, returning that `type` `QName` string. `None` if every head up
/// the chain is itself typeless (the member has the ur-type `xs:anyType`).
pub(super) fn substitution_member_effective_type<'a>(
    ctx: &'a Ctx,
    mut at: SchemaRef<'a>,
    sg: &str,
) -> Option<CompactString> {
    let mut heads = sg.to_string();
    let mut depth = 0;
    loop {
        depth += 1;
        if !ctx.admit_derivation_depth(depth) {
            return None;
        }
        let head = heads.split_whitespace().next()?;
        let found = resolve_element_loc(ctx, at, head)?;
        let decl = NodeRef::new(ctx.doc(found.0), found.1);
        if let Some(t) = attr(decl, "type") {
            return Some(t);
        }
        heads = attr(decl, "substitutionGroup")?.to_string();
        at = decl;
    }
}

/// Resolve a global element reference in the referencing document's namespace context into an
/// interned `(Option<namespace>, local)` key.
fn resolve_element_key(
    ctx: &Ctx,
    at: SchemaRef<'_>,
    qname: &str,
) -> (Option<Rc<str>>, CompactString) {
    let ns = resolve_ref_namespace(at, qname).or_else(|| {
        let root =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The parsed element reference belongs to a registered schema document that necessarily has a document element.")]
        at.document().root().child_elements().next()?;
        (attr(root.as_node(), "targetNamespace").is_none() && !qname.contains(':'))
            .then(|| ctx.effective_ns_of_doc(at.document()))
            .flatten()
    });
    (
        ctx.model_pool.namespace(ns.as_deref()),
        CompactString::from(local_ref(qname)),
    )
}

/// Resolve a global element reference in the referencing document's namespace context.
pub(super) fn resolve_element_loc(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> Option<Loc> {
    let ns = resolve_ref_namespace(at, qname).or_else(|| {
        let root =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The parsed element reference belongs to a registered schema document that necessarily has a document element.")]
        at.document().root().child_elements().next()?;
        (attr(root.as_node(), "targetNamespace").is_none() && !qname.contains(':'))
            .then(|| ctx.effective_ns_of_doc(at.document()))
            .flatten()
    });
    let local = local_ref(qname);
    if let Some(&hit) = ctx.elements_ns.get(&expanded_key(ns.as_deref(), local)) {
        return Some(hit);
    }
    (ns.is_none() && ctx.elements_ns.is_empty())
        .then(|| ctx.elements.get(local).copied())
        .flatten()
}

/// Follow a typeless substitution-group member's head chain until a head with an explicit type is
/// found, returning that head's `type_ref`. Returns `None` if every head is itself typeless (the
/// member genuinely has the ur-type xs:anyType).
pub(super) fn resolve_substitution_head_type(
    schema: &Schema,
    member_key: &str,
    ctx: &Ctx,
) -> Option<TypeRef> {
    let mut current = member_key.to_string();
    let mut depth = 0;
    loop {
        depth += 1;
        if !ctx.admit_derivation_depth(depth) {
            return None;
        }
        let (head_ns, head_local) = (
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The sole production caller selects current from schema.elements keys; each later current is assigned only after successfully looking up that same head key in this immutable map")]
            schema.elements.get(&current)?
        )
        .substitution_group
        .first()?;
        let head_key = expanded_key(head_ns.as_deref(), head_local);
        let hdecl = schema.elements.get(&head_key)?;
        if !hdecl.implicit_any_type {
            return Some(hdecl.type_ref.clone());
        }
        current = head_key;
    }
}

pub(super) fn parse_derivation_set(value: Option<&str>) -> DerivationSet {
    let mut set = DerivationSet::default();
    let Some(value) = value else {
        return set;
    };
    for token in value.split_whitespace() {
        match token {
            "#all" => {
                set.extension = true;
                set.restriction = true;
                set.substitution = true;
                set.all = true;
            }
            "extension" => set.extension = true,
            "restriction" => set.restriction = true,
            "substitution" => set.substitution = true,
            _ => {}
        }
    }
    set
}

/// The effective `block` (prohibited substitutions) of an element or complexType: its own `block`
/// attribute if present (an empty value explicitly disables blocking), otherwise the defining
/// schema document's `blockDefault` (XSD; XSTS `ComplexType_w3c/ctI038,ctI042` — `blockDefault`
/// governs an `xsi:type` substitution when the declaration has no `block` of its own).
pub(super) fn effective_block(node: SchemaRef<'_>) -> DerivationSet {
    let doc = node.document();
    if let Some(b) = attr(node, "block") {
        return parse_derivation_set(Some(&b));
    }
    doc.root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .and_then(|r| attr(r, "blockDefault"))
        .map_or_else(DerivationSet::default, |v| parse_derivation_set(Some(&v)))
}

pub(super) fn parse_element(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
    global: bool,
) -> ElementDecl {
    if !ctx.charge_expansions(1) {
        return super::complex_type::recursive_element_placeholder(node, ctx);
    }
    let doc = node.document();
    let name = attr(node, "name").unwrap_or_default();
    // A *local* element's form/namespace derive from its own document (targetNamespace and
    // elementFormDefault), not the main `ctx` — an element declared inside an imported type lives in
    // that schema's namespace (XSTS Particles_w3c/particlesIc002/Ic004). A chameleon-included
    // document has no targetNamespace of its own and adopts the includer's, so fall back to
    // `ctx.target_ns`. Global elements keep `ctx.target_ns` (the flat by-local-name component table
    // cannot distinguish two same-named globals across namespaces; cross-namespace *references* are
    // resolved separately in `parse_particle`).
    let namespace = if global {
        // A *global* element lives in its defining document's effective targetNamespace (an
        // imported document keeps its own namespace, a chameleon include adopts the includer's),
        // not necessarily the main schema's (XSTS Schema_w3c/schG*, Wildcards_w3c/wildG*).
        ctx.effective_ns_of_doc(doc)
    } else if let Some(tns) = attr(node, "targetNamespace").filter(|t| !t.is_empty()) {
        // XSD 1.1: a *local* element may carry an explicit `targetNamespace` (permitted inside a
        // restriction whose base admits that namespace), which is its namespace regardless of `form`
        // — so it can restrict a base wildcard scoped to that namespace (XSTS
        // saxonData/TargetNS/target001).
        Some(tns)
    } else {
        let root = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node);
        let doc_form_qualified =
            root.is_some_and(|r| attr(r, "elementFormDefault").as_deref() == Some("qualified"));
        let doc_target_ns = ctx.effective_ns_of_doc(doc);
        let qualified = attr(node, "form").as_deref() == Some("qualified")
            || (attr(node, "form").is_none() && doc_form_qualified);
        qualified.then_some(doc_target_ns).flatten()
    };
    let nillable = xsd_bool_true(attr(node, "nillable").as_deref());
    let is_abstract = xsd_bool_true(attr(node, "abstract").as_deref());
    let mut implicit_any_type = false;
    let type_ref = if let Some(ty) = attr(node, "type") {
        // Resolve the type reference's namespace from the schema document where it appears (its
        // prefix binding, or the in-scope default namespace for an unprefixed reference), so a
        // same-local-name type in another namespace is not mis-resolved (W1; XSD Structures §3.15.2).
        TypeRef::Named {
            ns: shared_type_namespace(ctx, node, &ty),
            local: CompactString::from(local_ref(&ty)),
            linked: ReferenceId::default(),
        }
    } else if let Some(ct) = xsd_children(node).find(|&c| is_xsd(c, "complexType")) {
        inline_reference(ctx, ct).unwrap_or_else(|| {
            TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(parse_complex_type(
                ct, ctx, guard,
            )))))
        })
    } else if let Some(st) = xsd_children(node).find(|&c| is_xsd(c, "simpleType")) {
        TypeRef::Inline(Box::new(TypeDef::Simple(parse_shared_simple_type(st, ctx))))
    } else {
        implicit_any_type = true;
        TypeRef::Inline(Box::new(TypeDef::Simple(ctx.model_pool.default_string())))
    };
    let mut declaration = ElementDecl {
        name,
        namespace: ctx.model_pool.namespace(namespace.as_deref()),
        type_ref,
        implicit_any_type,
        nillable,
        is_abstract,
        fixed: ctx.value_constraint(node, "fixed"),
        default: ctx.value_constraint(node, "default"),
        substitution_group: attr(node, "substitutionGroup")
            .map(|heads| {
                heads
                    .split_whitespace()
                    .map(|head| resolve_element_key(ctx, node, head))
                    .collect()
            })
            .unwrap_or_default(),
        block: effective_block(node),
        constraints: parse_constraints(node, ctx),
        alternatives: parse_alternatives(node, ctx, guard),
        reference: false,
        recursive: false,
    };
    model_storage::element(&mut declaration);
    declaration
}

fn parse_alternatives(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) -> Vec<TypeAlternative> {
    xsd_children(node)
        .filter(|&c| is_xsd(c, "alternative"))
        .filter_map(|c| {
            Some(TypeAlternative {
                test: attr(c, "test").map(|s| s.as_str().into()),
                type_ref: parse_alternative_type_ref(c, ctx, guard)?,
                namespaces: namespaces_in_scope_of(c),
                default_ns: resolve_xpath_default_ns(c, ctx),
            })
        })
        .collect()
}

/// The type an `<xs:alternative>` selects: a named type (`type="…"`) or an inline
/// `<xs:complexType>`/`<xs:simpleType>` child, or `None` if it declares neither (XSTS CTA/cta0010).
pub(super) fn parse_alternative_type_ref(
    c: SchemaRef<'_>,
    ctx: &Ctx,
    guard: &mut Vec<String>,
) -> Option<TypeRef> {
    if let Some(ty) = attr(c, "type") {
        return Some(TypeRef::Named {
            ns: shared_type_namespace(ctx, c, &ty),
            local: CompactString::from(local_ref(&ty)),
            linked: ReferenceId::default(),
        });
    }
    if let Some(ct) = xsd_children(c).find(|&g| is_xsd(g, "complexType")) {
        if let Some(reference) = inline_reference(ctx, ct) {
            return Some(reference);
        }
        return Some(TypeRef::Inline(Box::new(TypeDef::Complex(Rc::new(
            parse_complex_type(ct, ctx, guard),
        )))));
    }
    if let Some(st) = xsd_children(c).find(|&g| is_xsd(g, "simpleType")) {
        return Some(TypeRef::Inline(Box::new(TypeDef::Simple(
            parse_shared_simple_type(st, ctx),
        ))));
    }
    None
}

/// A `xs:schema/@defaultAttributes` must name a declared attribute group (XSTS Open/open203,
/// open204). Gated to import-free schemas so an attribute group defined in an imported document is
/// not wrongly flagged.
/// Every `default`/`fixed` value constraint on an element or attribute declaration must be a valid
/// instance of its type (XSD a-props-correct / e-props-correct; XSTS `idIDREF/s3_3_4si*` — a value
/// that violates an enumeration facet of an ID/IDREF/ENTITY-derived type). Only declarations that
/// name their type (the common case, and the whole cluster) are checked; inline anonymous types
/// are left alone. Complex types are skipped by the checker. Validation is FN-safe: a valid schema's
/// value constraint always satisfies its type.
pub(super) fn check_value_constraints(ctx: &Ctx, schema: &Schema) {
    let work = Arc::new(U64Cell::new(ctx.value_work.get()));
    for doc in ctx.docs.iter().map(|doc| doc.as_ref() as &dyn Navigator) {
        let Some(root) = doc.root().child_elements().next() else {
            continue;
        };
        let checker =
            super::super::check::Checker::new(schema, doc).with_validation_work(Arc::clone(&work));
        for node in root.as_node().descendants() {
            if !(is_xsd(node, "attribute") || is_xsd(node, "element")) {
                continue;
            }
            let Some(value) = attr(node, "default").or_else(|| attr(node, "fixed")) else {
                continue;
            };
            if let Some(ty) = attr(node, "type") {
                if let Err(e) = checker.validate_named_value_constraint(
                    &type_reference_key(ctx, node, &ty),
                    &value,
                    Some(node),
                ) {
                    ctx.error(format!(
                        "value constraint {value:?} is not a valid instance of type {ty:?}: {e}"
                    ));
                }
            } else if let Some(inline) = xsd_children(node).find(|&c| is_xsd(c, "simpleType")) {
                // An inline simpleType (including a list/union) must also accept the value constraint;
                // validate it through the full simple-type validator (XSTS SimpleType_w3c/stZ070).
                let st = parse_simple_type(inline, ctx);
                if let Err(e) = checker.validate_value_constraint(&st, &value, Some(node)) {
                    ctx.error(format!(
                        "value constraint {value:?} is not a valid instance of the inline type: {e}"
                    ));
                }
            }
        }
    }
    ctx.value_work.set(work.get());
}

pub(super) fn check_default_attributes(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        if let Some(group) = attr(root, "defaultAttributes") {
            // The QName must resolve to an attribute group in the namespace its prefix is bound to;
            // a prefix bound to a namespace with no such group cannot resolve (XSTS Open/open204).
            // With imports that namespace may be one this compile never loaded, in which case the
            // group's existence is unknowable and no diagnostic is warranted.
            let prefix = group.split_once(':').map(|(p, _)| p);
            let group_ns = root.namespace_for_prefix(prefix).map(ToString::to_string);
            if ctx.ns_is_knowable(group_ns.as_deref())
                && find_global_in_ns(
                    ctx,
                    "attributeGroup",
                    group_ns.as_deref(),
                    local_ref(&group),
                )
                .is_none()
            {
                ctx.error(format!(
                    "defaultAttributes {group:?} is not a declared attribute group"
                ));
            }
        }
    }
}

/// The prefix→URI namespace bindings in scope at `node`, so a prefixed name in an assertion /
/// type-alternative `XPath` resolves against the schema document's namespaces.
pub(super) fn namespaces_in_scope_of(node: SchemaRef<'_>) -> crate::xpath::SharedNamespaces {
    let doc = node.document();
    let mut namespaces = Vec::new();
    for ns in node
        .as_element()
        .into_iter()
        .flat_map(crate::dom::ElementRef::namespaces_in_scope)
        .map(crate::dom::NamespaceRef::as_node)
    {
        if let Some((Some(prefix), uri)) = ns.raw_namespace_binding() {
            namespaces.push((
                CompactString::from(doc.interner().resolve(prefix)),
                CompactString::from(doc.interner().resolve(uri)),
            ));
        }
    }
    Arc::new(namespaces.into_iter().collect())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::format_push_string, clippy::unwrap_used, reason = "test code")]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::schema::ANONYMOUS_TYPE_NS;
    use alloc::format;
    use alloc::vec;
    use core::iter;

    std::thread_local! {
        pub(super) static LEGACY_COMPLEX_WRITES: Cell<usize> = const { Cell::new(0) };
        static BUILD_VISITS: Cell<[usize; 5]> = const { Cell::new([0; 5]) };
    }

    #[test]
    fn campaign_inline_references_distinguish_chameleon_document_copies_with_shared_handles() {
        let document: Arc<dyn Navigator + Send + Sync> = Arc::new(Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:b="urn:b"><xs:complexType name="Outer"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:restriction base="b:Outer"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:schema>"#
        ))).unwrap());
        let mut ctx = empty_ctx(vec![Document::new().unwrap()]);
        ctx.docs = vec![
            super::super::schema_source::own_source(Arc::clone(&document)),
            super::super::schema_source::own_source(document),
        ];
        ctx.doc_effective_ns = vec![Some("urn:a".into()), Some("urn:b".into())];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        assert_eq!(
            ctx.complex_types_ns[&expanded_key(Some("urn:a"), "Outer")].1,
            ctx.complex_types_ns[&expanded_key(Some("urn:b"), "Outer")].1
        );
        let inline = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "complexType") && attr(node, "name").is_none())
            .unwrap();
        assert!(inline_reference(&ctx, inline).is_none());
    }

    #[test]
    fn campaign_finishing_only_projects_the_selected_namespace_and_inherits_restricted_attributes()
    {
        let docs = ["urn:a", "urn:b"].into_iter().map(|ns| Document::parse(
            StringEventReader::from_str(&format!(r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="{ns}"><xs:complexType name="C"/></xs:schema>"#))
        ).unwrap()).collect();
        let mut ctx = empty_ctx(docs);
        ctx.doc_effective_ns = vec![Some("urn:a".into()), Some("urn:b".into())];
        register_top_level(&mut ctx, 0);
        register_top_level(&mut ctx, 1);
        let mut schema = Schema::new();
        build_named_complex_types(&ctx, &mut schema);
        LEGACY_COMPLEX_WRITES.with(|count| count.set(0));
        finish_schema(&ctx, &mut schema);
        assert_eq!(LEGACY_COMPLEX_WRITES.with(Cell::get), 1);
        assert!(Arc::ptr_eq(
            &schema.complex_types["C"],
            &schema.complex_types_ns[&expanded_key(Some("urn:b"), "C")]
        ));
        let schema = compile(&format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="B"><xs:attribute name="a" use="required"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"/></xs:complexContent></xs:complexType></xs:schema>"#), &|_| None).unwrap();
        assert!(
            schema
                .complex_type_by(None, "D")
                .unwrap()
                .attributes
                .iter()
                .any(|a| a.name == "a" && a.required)
        );
    }

    #[test]
    fn campaign_schema_value_and_default_attribute_checks_continue_past_empty_sources() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" defaultAttributes="missing"><xs:element name="e" default="unbound:value"><xs:simpleType><xs:restriction base="xs:QName"/></xs:simpleType></xs:element></xs:schema>"#
        ))).unwrap();
        let ctx = empty_ctx(vec![Document::new().unwrap(), doc]);
        check_value_constraints(&ctx, &Schema::new());
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("inline type"));
        ctx.errors.borrow_mut().clear();
        check_default_attributes(&ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("defaultAttributes"));
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:f="urn:foreign" defaultAttributes="f:missing"><xs:import namespace="urn:foreign"/></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.imports_present = true;
        check_default_attributes(&ctx);
        assert_eq!(ctx.errors.borrow().as_slice(), &[] as &[String]);
    }

    #[test]
    fn campaign_inline_alternatives_keep_lifted_group_references_and_namespaced_refs_do_not_use_legacy_elements()
     {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:p="urn:other"><xs:element name="e" type="xs:string"/><xs:group name="G"><xs:sequence><xs:element name="child"><xs:alternative test="true()"><xs:complexType/></xs:alternative></xs:element></xs:sequence></xs:group></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        ctx.elements_ns.clear();
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        assert!(resolve_element_loc(&ctx, root, "p:e").is_none());
        let alternative = root
            .descendants()
            .find(|&node| is_xsd(node, "alternative"))
            .unwrap();
        assert!(matches!(
            parse_alternative_type_ref(alternative, &ctx, &mut Vec::new()),
            Some(TypeRef::Named { .. })
        ));
    }

    pub(super) fn record_build_visit(stage: usize) {
        BUILD_VISITS.with(|visits| {
            let mut counts = visits.get();
            counts[stage] += 1;
            visits.set(counts);
        });
    }

    #[test]
    fn campaign_builders_preserve_namespace_metadata_and_legacy_complex_projection() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="urn:t"><xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="C"/></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.doc_effective_ns[0] = Some("urn:t".into());
        register_top_level(&mut ctx, 0);
        let mut schema = Schema::new();
        build_named_simple_types(&ctx, &mut schema);
        build_named_complex_types(&ctx, &mut schema);
        assert_eq!(schema.type_namespaces.get("S"), Some(&Some("urn:t".into())));
        assert!(Rc::ptr_eq(
            &schema.complex_types["C"],
            &schema.complex_types_ns[&expanded_key(Some("urn:t"), "C")]
        ));
        schema.complex_types.clear();
        ctx.options = ctx.options.with_max_component_expansions(0);
        assert!(!ctx.charge_expansions(1));
        finish_schema(&ctx, &mut schema);
        assert_eq!(
            schema.complex_types.len(),
            0,
            "an exhausted finish must not republish a projection"
        );
    }

    #[test]
    fn campaign_typeless_nonsubstituting_elements_spend_no_head_derivation_budget() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="a"/><xs:element name="b"/></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let mut schema = Schema::new();
        build_global_elements(&ctx, &mut schema);
        assert_eq!(schema.elements.len(), 2);
        ctx.component_expansions.set(0);
        ctx.options = ctx.options.with_max_component_expansions(2);
        finish_schema(&ctx, &mut schema);
        assert!(!ctx.resource_exhausted());
        assert_eq!(ctx.component_expansions.get(), 2);
    }

    #[test]
    fn campaign_empty_substitution_affiliations_fail_without_panicking() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="e" substitutionGroup=" "/></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let at = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        assert!(substitution_member_effective_type(&ctx, at, " \t ").is_none());
        let mut schema = Schema::new();
        build_global_elements(&ctx, &mut schema);
        assert!(resolve_substitution_head_type(&schema, &expanded_key(None, "e"), &ctx).is_none());
    }

    #[test]
    fn campaign_exhausted_builders_stop_visiting_components_without_publishing_partial_types() {
        let mut body = String::new();
        for index in 0..3 {
            body.push_str(&format!(
                r#"<xs:attribute name="a{index}" type="xs:string"/><xs:simpleType name="S{index}"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="C{index}"/><xs:element name="e{index}" type="xs:string"/>"#
            ));
        }
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}">{body}</xs:schema>"#
        )))
        .unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        ctx.options = ctx.options.with_max_component_expansions(0);
        assert!(!ctx.charge_expansions(1));
        let builders = [
            build_recursive_inline_types,
            build_global_attributes,
            build_named_complex_types,
            build_named_simple_types,
            build_global_elements,
        ];
        for (stage, build) in builders.into_iter().enumerate() {
            BUILD_VISITS.with(|visits| visits.set([0; 5]));
            let mut schema = Schema::new();
            build(&ctx, &mut schema);
            assert_eq!(BUILD_VISITS.with(Cell::get)[stage], 1, "stage {stage}");
            assert_eq!(schema.global_attributes.len(), 0);
            assert_eq!(schema.simple_types.len(), 0);
            assert_eq!(schema.complex_types.len(), 0);
            assert_eq!(schema.elements.len(), 0);
        }
    }

    #[test]
    fn campaign_element_locations_adopt_only_unprefixed_chameleon_references() {
        for (target_namespace, reference, found) in [
            (" targetNamespace='urn:t'", "e", false),
            ("", "unbound:e", false),
            ("", "e", true),
            (" targetNamespace='urn:t'", "p:e", true),
        ] {
            let xml = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:p="urn:t"{target_namespace}><xs:element name="e" type="xs:string"/></xs:schema>"#,
            );
            let doc = crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(&xml),
            )
            .unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.doc_effective_ns[0] = Some("urn:t".into());
            register_top_level(&mut ctx, 0);
            let at = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            let result = resolve_element_loc(&ctx, at, reference);
            if found {
                assert_eq!(
                    result,
                    ctx.elements_ns
                        .get(&expanded_key(Some("urn:t"), "e"))
                        .copied()
                );
                assert!(result.is_some());
            } else {
                assert!(result.is_none(), "{target_namespace}: {reference}");
            }
        }
    }

    /// The number of head hops a typeless substitution-group member is followed through before the
    /// runaway guard gives up.
    const HEAD_CHAIN_LIMIT: usize = MAX_COMPILE_DEPTH;

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    #[test]
    fn latest_bound_reference_scan_keeps_skips_diagnostic_order_and_partial_state() {
        for (body, expected) in [
            (
                r#"<xs:element name="bad" type="xs:Madeup"/><xs:annotation type="xs:Ignored"><xs:element type="xs:Ignored"/></xs:annotation><xs:element vc:minVersion="2" type="xs:Ignored"/>"#,
                vec!["type reference \"xs:Madeup\" could not be resolved"],
            ),
            (
                r#"<xs:element type="bad:T xs:Madeup"/>"#,
                vec![
                    "invalid type reference \"bad:T\"",
                    "type reference \"xs:Madeup\" could not be resolved",
                ],
            ),
            (
                r#"<xs:element type="xs:T:bad"/>"#,
                vec!["invalid type reference \"xs:T:bad\""],
            ),
            (
                r#"<xs:element type="xs:A" base="xs:B" itemType="xs:C" memberTypes="xs:D"/>"#,
                vec![
                    "type reference \"xs:A\" could not be resolved",
                    "type reference \"xs:B\" could not be resolved",
                    "type reference \"xs:C\" could not be resolved",
                    "type reference \"xs:D\" could not be resolved",
                ],
            ),
        ] {
            let xml =
                format!(r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}">{body}</xs:schema>"#);
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let ctx = empty_ctx(vec![doc]);
            assert!(!check_bound_type_references(&ctx));
            assert_eq!(&*ctx.errors.borrow(), &expected);
        }
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:o="urn:o"><xs:element type="xs:string"/><xs:element type="o:Missing"/></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.imports_present = true;
        ctx.options = ctx.options.with_max_component_expansions(2);
        assert!(
            check_bound_type_references(&ctx),
            "an unresolved type was seen before the scan allowance ended"
        );
        assert!(ctx.resource_exhausted());
        let source = crate::dom::SourceDocument::new(
            crate::xsd::schema_size_mutation_provider::SchemaProvider::new(20),
        )
        .unwrap();
        let mut ctx = empty_ctx(Vec::new());
        ctx.docs.push(Box::new(source));
        ctx.doc_effective_ns.push(None);
        assert!(!check_bound_type_references(&ctx));
        assert_eq!(
            &*ctx.errors.borrow(),
            &["invalid type reference \"0:string\""]
        );
    }

    #[test]
    fn latest_inline_reference_admission_and_expansion_counts_are_exact() {
        for (body, expected) in [
            (
                r#"<xs:complexType name="Outer"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:extension base="Outer"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType>"#,
                true,
            ),
            (
                r#"<xs:complexType name="Outer"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType>"#,
                true,
            ),
            (
                r#"<xs:complexType name="Outer"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:restriction base="Outer"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType>"#,
                true,
            ),
            (
                r#"<xs:complexType name="Outer"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:restriction base="xs:anyType"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType>"#,
                false,
            ),
            (
                r#"<xs:element name="r"><xs:complexType><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType></xs:element>"#,
                false,
            ),
            (
                r#"<xs:group><xs:sequence><xs:element name="r"><xs:complexType/></xs:element></xs:sequence></xs:group>"#,
                false,
            ),
            (
                r#"<xs:complexType name="Outer"><xs:annotation><xs:appinfo><xs:complexType><xs:complexContent><xs:extension base="Outer"/></xs:complexContent></xs:complexType></xs:appinfo></xs:annotation></xs:complexType>"#,
                false,
            ),
            (
                r#"<xs:complexType name="Outer" vc:minVersion="2"><xs:sequence><xs:element name="child"><xs:complexType><xs:complexContent><xs:extension base="Outer"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType>"#,
                false,
            ),
        ] {
            let xml =
                format!(r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}">{body}</xs:schema>"#);
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            register_top_level(&mut ctx, 0);
            let handle = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexType") && attr(node, "name").is_none())
                .unwrap()
                .handle();
            assert_eq!(
                inline_reference(&ctx, NodeRef::new(ctx.doc(0), handle)).is_some(),
                expected,
                "{body}"
            );
            if expected {
                let ancestors =
                    iter::successors(NodeRef::new(ctx.doc(0), handle).parent(), |parent| {
                        parent.parent()
                    })
                    .count();
                ctx.component_expansions.set(0);
                ctx.options = ctx.options.with_max_component_expansions(ancestors);
                assert!(inline_reference(&ctx, NodeRef::new(ctx.doc(0), handle)).is_some());
                assert_eq!(ctx.component_expansions.get(), ancestors);
                ctx.component_expansions.set(0);
                ctx.options = ctx.options.with_max_component_expansions(0);
                assert!(inline_reference(&ctx, NodeRef::new(ctx.doc(0), handle)).is_none());
                assert!(ctx.resource_exhausted());
            }
        }
    }

    #[test]
    fn latest_element_expansion_fails_closed_and_finalizes_owned_vectors() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r" type="xs:string"><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/><xs:field xpath="@b"/></xs:key></xs:element></xs:schema>"#
        ))).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        let handle = ctx
            .doc(0)
            .root()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let declaration = parse_element(
            NodeRef::new(ctx.doc(0), handle),
            &ctx,
            &mut Vec::new(),
            true,
        );
        assert_eq!(declaration.constraints.len(), 1);
        assert_eq!(declaration.constraints.capacity(), 1);
        assert_eq!(declaration.constraints[0].fields.len(), 2);
        assert_eq!(declaration.constraints[0].fields.capacity(), 2);
        ctx.component_expansions.set(0);
        ctx.options = ctx.options.with_max_component_expansions(0);
        let declaration = parse_element(
            NodeRef::new(ctx.doc(0), handle),
            &ctx,
            &mut Vec::new(),
            true,
        );
        assert!(ctx.resource_exhausted());
        assert!(declaration.recursive && declaration.reference);
        assert!(
            matches!(declaration.type_ref, TypeRef::Inline(ref ty) if matches!(ty.as_ref(), TypeDef::Simple(simple) if matches!(simple.variety, SimpleVariety::Atomic(BuiltIn::Error))))
        );
    }

    #[test]
    fn mutation_excluded_schema_root_does_not_consume_reference_budget() {
        for guard in [r#"vc:minVersion="2""#, r#"vc:maxVersion="1""#] {
            let source = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}" {guard}><xs:element name="ignored" type="xs:string"/></xs:schema>"#
            );
            let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.options = ctx.options.with_max_component_expansions(0);
            assert!(!check_bound_type_references(&ctx));
            assert!(!ctx.resource_exhausted(), "{guard}");
            assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        }
    }

    #[test]
    fn mutation_bound_reference_scans_ignore_foreign_and_version_excluded_nodes() {
        for (source, unresolved) in [
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#,
                false,
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other"><xs:import namespace="urn:other"/><xs:element name="e" type="o:Unknown"/></xs:schema>"#,
                true,
            ),
            (
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"><xs:element name="ignored" type="bad:Missing" vc:minVersion="2"/></xs:schema>"#,
                false,
            ),
            (
                r#"<o:foreign xmlns:o="urn:other" type="bad:Missing"/>"#,
                false,
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.imports_present = source.contains("<xs:import ");
            assert_eq!(check_bound_type_references(&ctx), unresolved, "{source}");
            assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        }
    }

    #[test]
    fn mutation_recursive_anonymous_extensions_keep_reference_identity() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="Outer"><xs:sequence><xs:element name="child" minOccurs="0"><xs:complexType><xs:complexContent><xs:extension base="Outer"/></xs:complexContent></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:schema>"#;
        let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "complexType") && attr(node, "name").is_none())
            .unwrap();
        assert!(
            matches!(inline_reference(&ctx, node), Some(TypeRef::Named { ns, .. }) if ns.as_deref() == Some(ANONYMOUS_TYPE_NS))
        );
        assert!(!ctx.resource_exhausted());
    }

    /// A document declaring `member` (typeless, heading a `links`-long chain of typeless heads) and
    /// a final head that carries an explicit `type`, with every declaration registered in `ctx`.
    fn chain_ctx(links: usize) -> Ctx {
        let mut body = String::from(r#"<xs:element name="member" substitutionGroup="h001"/>"#);
        for i in 1..links {
            body.push_str(&format!(
                r#"<xs:element name="h{i:03}" substitutionGroup="h{:03}"/>"#,
                i + 1
            ));
        }
        body.push_str(&format!(
            r#"<xs:element name="h{links:03}" type="xs:string"/>"#
        ));
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#
        )))
        .unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        let registered: Vec<(CompactString, Loc)> = {
            let doc = ctx.doc(0);
            let root = doc.document_element_handle().unwrap();
            doc.node(root)
                .expect("retained source position")
                .child_elements()
                .filter_map(|c| attr(c.as_node(), "name").map(|n| (n, (0, c.as_node().handle()))))
                .collect()
        };
        ctx.elements.extend(registered);
        ctx
    }

    fn member_node(ctx: &Ctx) -> NodeHandle {
        let doc = ctx.doc(0);
        doc.node(doc.document_element_handle().unwrap())
            .expect("retained source position")
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle()
    }

    /// The head walk follows exactly [`HEAD_CHAIN_LIMIT`] hops: a chain that reaches its typed head
    /// on the last admitted hop resolves, and one hop further gives up rather than looping.
    #[test]
    fn the_substitution_head_walk_stops_after_a_bounded_number_of_hops() {
        let ctx = chain_ctx(HEAD_CHAIN_LIMIT);
        assert_eq!(
            substitution_member_effective_type(
                &ctx,
                crate::dom::NodeRef::new(ctx.doc(0), member_node(&ctx)),
                "h001"
            )
            .as_deref(),
            Some("xs:string"),
            "a chain reaching its typed head on hop {HEAD_CHAIN_LIMIT} still resolves"
        );

        let ctx = chain_ctx(HEAD_CHAIN_LIMIT + 1);
        assert_eq!(
            substitution_member_effective_type(
                &ctx,
                crate::dom::NodeRef::new(ctx.doc(0), member_node(&ctx)),
                "h001"
            ),
            None,
            "one hop further is refused"
        );

        // A member whose head has no `substitutionGroup` of its own ends the walk immediately.
        let ctx = chain_ctx(1);
        assert_eq!(
            substitution_member_effective_type(
                &ctx,
                crate::dom::NodeRef::new(ctx.doc(0), member_node(&ctx)),
                "h001"
            )
            .as_deref(),
            Some("xs:string")
        );
        assert_eq!(
            substitution_member_effective_type(
                &ctx,
                crate::dom::NodeRef::new(ctx.doc(0), member_node(&ctx)),
                "missing"
            ),
            None
        );
    }

    #[test]
    fn resolve_element_key_applies_chameleon_namespace_only_to_unprefixed_no_tns_refs() {
        let chameleon = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element ref="box"/></xs:schema>"#,
        ))
        .unwrap();
        let owned = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:own"><xs:element ref="box"/></xs:schema>"#,
        ))
        .unwrap();
        let mut ctx = empty_ctx(vec![chameleon, owned]);
        ctx.doc_effective_ns[0] = Some("urn:host".into());
        ctx.doc_effective_ns[1] = Some("urn:own".into());
        let elem_in = |idx: usize| {
            ctx.doc(idx)
                .root()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
        };
        let (ns, local) = resolve_element_key(&ctx, elem_in(0), "box");
        assert_eq!(ns.as_deref(), Some("urn:host"));
        assert_eq!(local, "box");

        let (ns, local) = resolve_element_key(&ctx, elem_in(0), "p:box");
        assert_eq!(ns, None);
        assert_eq!(local, "box");

        let (ns, local) = resolve_element_key(&ctx, elem_in(1), "box");
        assert_eq!(ns, None);
        assert_eq!(local, "box");
    }

    /// Each hop resolves the next head's `QName` against the *head's own* declaration, so a prefix
    /// bound only in the head's document still resolves.
    #[test]
    fn each_head_hop_resolves_prefixes_where_that_head_is_declared() {
        let main = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p" targetNamespace="urn:m">
                 <xs:element name="member" substitutionGroup="p:head"/>
               </xs:schema>"#))
        .unwrap();
        let middle = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:q="urn:q" targetNamespace="urn:p">
                 <xs:element name="head" substitutionGroup="q:top"/>
               </xs:schema>"#))
        .unwrap();
        let top = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:q">
                 <xs:element name="top" type="xs:string"/>
               </xs:schema>"#,
        ))
        .unwrap();

        let mut ctx = empty_ctx(vec![main, middle, top]);
        let (member, registered) = {
            let first = |d: &dyn Navigator| {
                d.node(d.document_element_handle().unwrap())
                    .expect("retained source position")
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node()
                    .handle()
            };
            let member = first(ctx.doc(0));
            (
                member,
                vec![
                    (expanded_key(Some("urn:p"), "head"), (1, first(ctx.doc(1)))),
                    (expanded_key(Some("urn:q"), "top"), (2, first(ctx.doc(2)))),
                ],
            )
        };
        // Only the expanded-name index is populated, so nothing can rescue a hop that resolves its
        // prefix against the wrong document.
        ctx.elements_ns.extend(registered);

        assert_eq!(
            substitution_member_effective_type(
                &ctx,
                crate::dom::NodeRef::new(ctx.doc(0), member),
                "p:head"
            )
            .as_deref(),
            Some("xs:string")
        );
    }

    /// The compiled-model walk is bounded in the same way, and advances one head per hop.
    #[test]
    fn the_compiled_head_walk_is_bounded_and_advances_every_hop() {
        fn decl(name: &str, head: Option<&str>, typed: bool) -> ElementDecl {
            ElementDecl {
                name: CompactString::from(name),
                namespace: None,
                type_ref: TypeRef::named_local(if typed { "string" } else { "anyType" }),
                implicit_any_type: !typed,
                nillable: false,
                is_abstract: false,
                fixed: None,
                default: None,
                substitution_group: head
                    .map(|h| vec![(None, CompactString::from(h))])
                    .unwrap_or_default(),
                block: DerivationSet::default(),
                constraints: Vec::new(),
                alternatives: Vec::new(),
                reference: false,
                recursive: false,
            }
        }
        fn chain_schema(links: usize) -> Schema {
            let mut schema = Schema::new();
            schema.elements.insert(
                expanded_key(None, "member"),
                decl("member", Some("h001"), false),
            );
            for i in 1..links {
                let head = format!("h{:03}", i + 1);
                let name = format!("h{i:03}");
                schema
                    .elements
                    .insert(expanded_key(None, &name), decl(&name, Some(&head), false));
            }
            let last = format!("h{links:03}");
            schema
                .elements
                .insert(expanded_key(None, &last), decl(&last, None, true));
            schema
        }

        let ctx = empty_ctx(Vec::new());
        let member = expanded_key(None, "member");

        let schema = chain_schema(HEAD_CHAIN_LIMIT);
        let resolved = resolve_substitution_head_type(&schema, &member, &ctx);
        assert!(
            matches!(resolved, Some(TypeRef::Named { ref local, .. }) if local == "string"),
            "a chain reaching its typed head on hop {HEAD_CHAIN_LIMIT} resolves: {resolved:?}"
        );

        let schema = chain_schema(HEAD_CHAIN_LIMIT + 1);
        assert!(
            resolve_substitution_head_type(&schema, &member, &ctx).is_none(),
            "one hop further is refused"
        );
        assert!(ctx.depth_exhausted.get());

        // Every head being typeless is not a failure of the walk: the member really is `anyType`.
        let ctx = empty_ctx(Vec::new());
        let mut schema = Schema::new();
        schema.elements.insert(
            expanded_key(None, "member"),
            decl("member", Some("h001"), false),
        );
        schema
            .elements
            .insert(expanded_key(None, "h001"), decl("h001", None, false));
        assert!(resolve_substitution_head_type(&schema, &member, &ctx).is_none());
    }

    /// `#all` is strictly stronger than naming all three methods: it also blocks any method the
    /// explicit set cannot name.
    #[test]
    fn hash_all_sets_the_all_marker_as_well_as_every_named_method() {
        let all = parse_derivation_set(Some("#all"));
        assert!(all.extension && all.restriction && all.substitution);
        assert!(
            all.all,
            "#all must be distinguishable from the explicit triple"
        );

        let explicit = parse_derivation_set(Some("extension restriction substitution"));
        assert!(explicit.extension && explicit.restriction && explicit.substitution);
        assert!(!explicit.all);

        let none = parse_derivation_set(None);
        assert!(!none.extension && !none.restriction && !none.substitution && !none.all);
        let unknown = parse_derivation_set(Some("bogus"));
        assert!(!unknown.extension && !unknown.all);
    }

    /// Value constraints are checked on element and attribute declarations only: a foreign-namespace
    /// element that happens to carry `type` and `default` is not a schema component.
    #[test]
    fn value_constraints_are_checked_only_on_element_and_attribute_declarations() {
        let ok = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:foo="urn:foo">
                 <xs:annotation><xs:appinfo>
                   <foo:param type="xs:int" default="not-an-int"/>
                 </xs:appinfo></xs:annotation>
               </xs:schema>"#,
            &no_resolve,
        );
        assert!(
            ok.is_ok(),
            "a foreign annotation carries no value constraint: {ok:?}"
        );

        let err = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="e" type="xs:int" default="not-an-int"/>
               </xs:schema>"#,
            &no_resolve,
        )
        .unwrap_err();
        assert!(err.contains("is not a valid instance of type"), "{err}");
    }
}
