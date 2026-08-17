//! `xs:redefine` component and restriction checks.

use super::*;
#[cfg(test)]
use crate::dom::LegacyNavigatorExt;
use core::iter;

/// An attribute's expanded name: its namespace and local name.
type ExpandedName = (Option<CompactString>, CompactString);

/// Constraints on `xs:redefine` bodies (XSD src-redefine; XSTS `Schema_w3c/schK2,schR3`): a
/// redefined type must derive from itself, and a redefined group/attributeGroup may reference itself
/// at most once and, for a group, only with occurrence 1.
#[cold]
#[inline(never)]
pub(super) fn check_redefine(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        for redef in xsd_children(root).filter(|&c| is_xsd(c, "redefine")) {
            check_one_redefine(ctx, redef);
        }
    }
}

#[cold]
#[inline(never)]
fn check_one_redefine(ctx: &Ctx, redef: SchemaRef<'_>) {
    let orig_doc = redefine_original_doc(ctx, redef);
    // An xs:redefine whose schemaLocation could not be loaded has no original document for
    // its redefinitions to correspond to, so every redefined component is undefined (XSD
    // src-redefine; XSTS Additional_w3c/addB030 redefines a missing document).
    if orig_doc.is_none()
        && attr(redef, "schemaLocation").is_some()
        && xsd_children(redef).any(|c| {
            matches!(
                c.local_name(),
                Some("complexType" | "simpleType" | "group" | "attributeGroup")
            )
        })
    {
        ctx.error(
            "xs:redefine targets a schema document that could not be loaded, so its \
             redefined components are undefined"
                .to_string(),
        );
    }
    // A single xs:redefine may not redefine the same component twice (XSTS Schema_w3c/schT2).
    let mut redefined: BTreeSet<(&str, CompactString)> = BTreeSet::new();
    for c in xsd_children(redef) {
        if let Some(kind) = c.local_name().filter(|k| {
            matches!(
                *k,
                "complexType" | "simpleType" | "group" | "attributeGroup"
            )
        }) && let Some(cname) = attr(c, "name")
            && !redefined.insert((kind, cname.clone()))
        {
            ctx.error(format!(
                "xs:redefine redefines xs:{kind} {cname:?} more than once"
            ));
        }
    }
    for c in xsd_children(redef) {
        // Every redefinition must have a same-kind, same-name counterpart in the redefined
        // schema document (XSD src-redefine; XSTS Schema_w3c/schT1 redefines a
        // non-existent attributeGroup).
        if let Some(oidx) = orig_doc
            && let Some(kind) = c.local_name().filter(|k| {
                matches!(
                    *k,
                    "complexType" | "simpleType" | "group" | "attributeGroup"
                )
            })
            && let Some(cname) = attr(c, "name")
            && !redefine_counterpart_exists(ctx, oidx, kind, &cname, &mut BTreeSet::new())
        {
            ctx.error(format!(
                "xs:redefine redefines xs:{kind} {cname:?} which the redefined schema does not define"
            ));
        }
        match c.local_name() {
            Some("complexType" | "simpleType") => check_redefine_type(c, ctx),
            Some("group") => {
                check_redefine_group(c, ctx);
                check_redefine_group_restriction(c, ctx, orig_doc);
                check_redefine_group_self_ref_duplicates(c, ctx, orig_doc);
            }
            Some("attributeGroup") => {
                check_redefine_group(c, ctx);
                check_redefine_attr_group_restriction(c, ctx, orig_doc);
                check_redefine_attr_group_self_ref_duplicates(c, ctx, orig_doc);
            }
            // xs:redefine may only redefine type/group/attributeGroup components (plus
            // annotation); an element/attribute/notation child is invalid (XSD src-redefine;
            // XSTS suntest/xsd003).
            Some("annotation") | None => {}
            Some(other) => {
                ctx.error(format!("xs:redefine may not contain an xs:{other}"));
            }
        }
    }
}

/// The index of the document an `xs:redefine`'s `schemaLocation` was loaded from (the one holding
/// the originals of the redefined components).
pub(super) fn redefine_original_doc(ctx: &Ctx, redef: SchemaRef<'_>) -> Option<usize> {
    let loc = attr(redef, "schemaLocation")?;
    ctx.loaded_doc(
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Redefine traversal obtains this node from registered ctx.docs, so its owning document is necessarily indexed.")]
        ctx.doc_index(redef.document())?,
        &loc,
        LoadKind::Chameleon,
    )
}

/// Whether a top-level `xs:{kind}` named `name` is defined in the redefined document `oidx` or in
/// any schema it transitively pulls in via include/import/redefine/override. The redefinition
/// itself lives under `xs:redefine` (a grandchild of the root) so it never satisfies this search.
pub(super) fn redefine_counterpart_exists(
    ctx: &Ctx,
    oidx: usize,
    kind: &str,
    name: &str,
    visited: &mut BTreeSet<usize>,
) -> bool {
    if !visited.insert(oidx) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let doc = ctx.doc(oidx);
    if top_level_definition(ctx, oidx, kind, name).is_some() {
        return true;
    }
    for (loc, load) in schema_locations(doc) {
        if let Some(next) = ctx.loaded_doc(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The source index only selects a namespace copy of the same loaded XML. Counterpart existence uses lexical kind/name and schema locations, identical across these copies, not their effective namespaces.")]
            oidx, &loc, load,
        ) && redefine_counterpart_exists(ctx, next, kind, name, visited)
        {
            return true;
        }
    }
    false
}

/// Find a top-level definition (a direct `xs:schema` child, not itself inside a redefine) of the
/// given kind and name in the loaded document `idx`: the first, when several share the name.
pub(super) fn top_level_definition<'a>(
    ctx: &'a Ctx,
    idx: usize,
    local: &str,
    name: &str,
) -> Option<SchemaRef<'a>> {
    let doc = ctx.doc(idx);
    let mut indexes = ctx.top_level_definitions.borrow_mut();
    let index = indexes
        .entry(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "This is the sole access to the private top-level cache. Adding one uniformly renames ordered document keys injectively; materialized document-vector bounds prevent overflow, and source-document lookup still uses the original index.")]
            idx,
        )
        .or_insert_with(|| {
            let mut index = TopLevelIndex::new();
            let roots = doc.root().child_elements().next();
            for c in roots
                .into_iter()
                .flat_map(|root| xsd_children(root.as_node()))
            {
                if let Some(kind) = c.local_name()
                    && let Some(cname) = attr(c, "name")
                {
                    let _ = index
                        .entry(CompactString::from(kind))
                        .or_default()
                        .entry(cname)
                        .or_insert_with(|| c.handle());
                }
            }
            index
        });
    index
        .get(local)?
        .get(name)
        .map(|&handle| NodeRef::new(doc, handle))
}

/// When a complexType redefined inside `xs:redefine` derives (by extension or restriction) from a
/// base of *its own name*, that base denotes the ·original· definition in the redefined document —
/// never the redefinition itself. Resolving it through the flat `complex_types` table would find the
/// redefinition and recurse, doubling its content model (a spurious Unique Particle Attribution
/// failure; XSTS `IdentityConstraint_w3c/idF025,idG019`). Returns the original `(doc-index, node)`.
pub(super) fn redefine_original_complex_type(
    ctx: &Ctx,
    cc: SchemaRef<'_>,
    base_name: &str,
) -> Option<(usize, NodeHandle)> {
    let ct = cc.parent()?;
    let redef = ct.parent()?;
    if redef.local_name() != Some("redefine") {
        return None;
    }
    let own_name = attr(ct, "name")?;
    if local_ref(base_name) != own_name {
        return None;
    }
    let oidx = redefine_original_doc(ctx, redef)?;
    find_original_complex_type(ctx, oidx, &own_name, &mut BTreeSet::new())
}

/// Locate a top-level `xs:complexType` named `name` in document `oidx` or any document it pulls in
/// via include/import/redefine/override (the original of a redefined type may itself be included).
pub(super) fn find_original_complex_type(
    ctx: &Ctx,
    oidx: usize,
    name: &str,
    visited: &mut BTreeSet<usize>,
) -> Option<(usize, NodeHandle)> {
    if !visited.insert(oidx) {
        return None;
    }

    let doc = ctx.doc(oidx);
    if let Some(node) = top_level_definition(ctx, oidx, "complexType", name) {
        return Some((oidx, node.handle()));
    }
    for (loc, kind) in schema_locations(doc) {
        if let Some(next) = ctx.loaded_doc(oidx, &loc, kind)
            && let Some(found) = find_original_complex_type(ctx, next, name, visited)
        {
            return Some(found);
        }
    }
    None
}

pub(super) fn redefine_original_simple_type(
    ctx: &Ctx,
    restriction: SchemaRef<'_>,
    base: &str,
) -> Option<(usize, NodeHandle)> {
    let ty = restriction.parent()?;
    let redef = ty.parent()?;
    if !is_xsd(ty, "simpleType") || !is_xsd(redef, "redefine") {
        return None;
    }
    let name =
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="After the simpleType/redefine parent checks this is a global redefined simple type. Production parsing obtains such types from the registered type table, whose entries require the name attribute; anonymous simple types fail the parent checks.")]
        attr(ty, "name")?;
    if type_reference_key(ctx, restriction, base)
        != expanded_key(ctx.effective_ns_of_doc(ty.document()).as_deref(), &name)
    {
        return None;
    }
    let mut pending = vec![redefine_original_doc(ctx, redef)?];
    let mut seen = BTreeSet::new();
    while let Some(idx) = pending.pop() {
        if !seen.insert(idx) {
            continue;
        }
        if !ctx.charge_expansions(1) {
            return None;
        }
        let doc = ctx.doc(idx);
        if let Some(node) = top_level_definition(ctx, idx, "simpleType", &name) {
            return Some((idx, node.handle()));
        }
        for (location, kind) in schema_locations(doc) {
            if let Some(next) = ctx.loaded_doc(idx, &location, kind) {
                pending.push(next);
            }
        }
    }
    None
}

/// When a group reference sits inside the redefinition of a group of the same name, resolve it to
/// the ·original· group in the redefined document (mirrors [`redefine_original_complex_type`] for
/// `xs:group`; XSTS sunData/combined/xsd003b).
pub(super) fn redefine_original_group(
    ctx: &Ctx,
    node: SchemaRef<'_>,
    ref_name: &str,
) -> Option<(usize, NodeHandle)> {
    // Walk up to an enclosing `<xs:group name=ref_name>` whose parent is `<xs:redefine>`.
    let mut cur = node.parent()?;
    loop {
        if cur.local_name() == Some("group")
            && attr(cur, "name").as_deref() == Some(ref_name)
            && cur
                .parent()
                .is_some_and(|p| p.local_name() == Some("redefine"))
        {
            let redef =
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The immediately preceding is_some_and check has already established that this immutable node's parent exists and is a redefine element.")]
                cur.parent()?;
            let oidx = redefine_original_doc(ctx, redef)?;
            return find_original_group(ctx, oidx, ref_name, &mut BTreeSet::new());
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The enclosing redefine walk must advance to the parent.")]
        cur = cur.parent()?;
    }
}

/// Locate a top-level `xs:group` named `name` in document `oidx` or any document it transitively
/// pulls in (the original of a redefined group may itself be included).
pub(super) fn find_original_group(
    ctx: &Ctx,
    oidx: usize,
    name: &str,
    visited: &mut BTreeSet<usize>,
) -> Option<(usize, NodeHandle)> {
    if !visited.insert(oidx) {
        return None;
    }
    let doc = ctx.doc(oidx);
    if let Some(node) = top_level_definition(ctx, oidx, "group", name) {
        return Some((oidx, node.handle()));
    }
    for (loc, kind) in schema_locations(doc) {
        if let Some(next) = ctx.loaded_doc(oidx, &loc, kind)
            && let Some(found) = find_original_group(ctx, next, name, visited)
        {
            return Some(found);
        }
    }
    None
}

/// A redefined `xs:attributeGroup` may only narrow the original: it may not introduce an attribute
/// the original does not declare (XSTS `Schema_w3c/schM3`).
#[cold]
#[inline(never)]
pub(super) fn check_redefine_attr_group_restriction(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    orig_doc_idx: Option<usize>,
) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    let Some(oidx) = orig_doc_idx else {
        return;
    };
    let Some(onode) = top_level_definition(ctx, oidx, "attributeGroup", &name) else {
        return;
    };
    // The redefine idiom `<attributeGroup ref="self"/> + new attributes` extends the original, so
    // only flag additions when the redefinition does NOT reference the original.
    if has_attribute_group_self_ref(node, ctx, &name) {
        return;
    }
    // The original's attribute name -> declared type, to check type-compatibility of same-named
    // attributes in the redefinition. Built only when the redefinition declares a typed attribute.
    let mut orig_types: Option<BTreeMap<String, String>> = None;
    for c in xsd_children(node) {
        // A same-named attribute's type must be a valid restriction of the original's type (XSTS
        // Schema_w3c/schM4).
        if c.local_name() == Some("attribute")
            && let Some(an) = attr(c, "name")
            && let Some(rt) = attr(c, "type")
            && let Some(bt) = orig_types
                .get_or_insert_with(|| {
                    let mut types = BTreeMap::new();
                    collect_attribute_types(onode, ctx, &mut types, &mut BTreeSet::new());
                    types
                })
                .get(local_ref(an.trim()))
            && type_provably_not_derived(rt.trim(), bt, ctx)
        {
            ctx.error(format!(
                "redefined attributeGroup {name:?} changes attribute {an:?} to an incompatible type"
            ));
        }
    }
    // Without a self-reference the redefinition replaces the group and must be a restriction, so it
    // may not introduce any attribute absent from the original — neither one it declares itself nor
    // one pulled in via an `attributeGroup` reference (XSTS AttributeGroup_w3c/attgC028, which adds
    // `car`'s attributes).
    let mut closures = ctx.redefine_attribute_closures.borrow_mut();
    let closures = closures.get_or_insert_with(|| AttributeClosures::of_all_names(ctx));
    if closures.walks_agree() {
        // Shared closures keep a chain of n redefinitions from costing O(n²) walks.
        let orig = closures.of_roots(ctx, &[onode], None);
        let redef = closures.of_roots(ctx, &[node], None);
        for local in closures.names_missing_from(&redef, &orig) {
            ctx.error(format!(
                "redefined attributeGroup {name:?} introduces attribute {local:?} absent from the original"
            ));
        }
        check_redefine_attr_original_constraints(
            node,
            onode,
            &name,
            &|expanded| closures.reaches(&redef, expanded),
            ctx,
        );
        return;
    }
    let mut orig_names = Vec::new();
    collect_attribute_names(onode, ctx, &mut orig_names, &mut BTreeSet::new());
    let orig: BTreeSet<&(Option<CompactString>, CompactString)> = orig_names.iter().collect();
    let mut redef_names = Vec::new();
    collect_attribute_names(node, ctx, &mut redef_names, &mut BTreeSet::new());
    let redef: BTreeSet<&(Option<CompactString>, CompactString)> = redef_names.iter().collect();
    for rn in &redef {
        if !orig.contains(*rn) {
            ctx.error(format!(
                "redefined attributeGroup {name:?} introduces attribute {:?} absent from the original",
                rn.1
            ));
        }
    }
    check_redefine_attr_original_constraints(
        node,
        onode,
        &name,
        &|expanded| redef.contains(expanded),
        ctx,
    );
}

/// For a no-self-reference attributeGroup redefinition (a restriction that replaces the original),
/// verify against each original attribute: a required attribute is not dropped (attgZ002/Z003), a
/// `use="prohibited"` attribute is not re-enabled (attgZ003), and a `fixed` value is preserved
/// (schM10). These are the widenings a restriction must not perform. `redef_reaches` tells whether
/// the redefinition reaches an attribute name.
#[cold]
#[inline(never)]
fn check_redefine_attr_original_constraints(
    node: SchemaRef<'_>,
    onode: SchemaRef<'_>,
    name: &str,
    redef_reaches: &dyn Fn(&ExpandedName) -> bool,
    ctx: &Ctx,
) {
    let redef_attr_use = |on_local: &str, want: &dyn Fn(Option<&str>) -> bool| {
        xsd_children(node).any(|rc| {
            rc.local_name() == Some("attribute")
                && attr(rc, "name").as_deref().map(|s| local_ref(s.trim())) == Some(on_local)
                && want(attr(rc, "use").as_deref().map(str::trim))
        })
    };
    for oc in xsd_children(onode) {
        if oc.local_name() != Some("attribute") {
            continue;
        }
        let Some(on) = attr(oc, "name") else {
            continue;
        };
        let on_local = local_ref(on.trim()).to_string();
        let on_expanded = attribute_expanded_name(oc, ctx);
        let use_ = attr(oc, "use");
        if use_.as_deref() == Some("required") && !redef_reaches(&on_expanded) {
            ctx.error(format!(
                "redefined attributeGroup {name:?} drops required attribute {on:?}"
            ));
        }
        if use_.as_deref() == Some("prohibited")
            && redef_attr_use(&on_local, &|u| u != Some("prohibited"))
        {
            ctx.error(format!(
                "redefined attributeGroup {name:?} re-enables prohibited attribute {on_local:?}"
            ));
        }
        if let Some(bf) = attr(oc, "fixed") {
            let bf = bf.trim().to_string();
            let preserved = xsd_children(node).any(|rc| {
                rc.local_name() == Some("attribute")
                    && attr(rc, "name").as_deref().map(|s| local_ref(s.trim()))
                        == Some(on_local.as_str())
                    && attr(rc, "fixed").as_deref().map(str::trim) == Some(bf.as_str())
            });
            let present = redef_attr_use(&on_local, &|_| true);
            if present && !preserved {
                ctx.error(format!(
                    "redefined attributeGroup {name:?} does not preserve fixed value of attribute {on_local:?}"
                ));
            }
        }
    }
}

/// The expanded-name key of the component named `name` that `node` defines.
fn definition_key(node: SchemaRef<'_>, ctx: &Ctx, name: &str) -> String {
    expanded_key(
        ctx.effective_ns_of_doc(node.document()).as_deref(),
        name.trim(),
    )
}

/// Whether the `ref` of `r` names the component that `node` defines under `name`. Inside
/// `xs:redefine`, such a self-reference denotes the original definition.
fn is_self_reference(r: SchemaRef<'_>, node: SchemaRef<'_>, ctx: &Ctx, name: &str) -> bool {
    attr(r, "ref").is_some_and(|v| {
        local_ref(v.trim()) == name.trim()
            && component_reference_key(ctx, r, &v) == definition_key(node, ctx, name)
    })
}

/// Whether the attribute group `node`, named `name`, has an `attributeGroup` child that refers to
/// the group itself.
fn has_attribute_group_self_ref(node: SchemaRef<'_>, ctx: &Ctx, name: &str) -> bool {
    xsd_children(node)
        .any(|c| c.local_name() == Some("attributeGroup") && is_self_reference(c, node, ctx, name))
}

/// A redefined attributeGroup that keeps a *self-reference* extends the original: its effective
/// attributes are the original's plus the redefinition's other members, and those two sets may not
/// overlap (an attribute may not be declared twice — XSD ag-props-correct; XSTS
/// `AttributeGroup_w3c/attgD017`). Pre-seeding the guard with the group's own name skips the self-
/// reference (its contribution is added once, from the original) so the count is not doubled.
#[cold]
#[inline(never)]
pub(super) fn check_redefine_attr_group_self_ref_duplicates(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    orig_doc_idx: Option<usize>,
) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    if !has_attribute_group_self_ref(node, ctx, &name) {
        return; // the no-self-reference (restriction) case is handled separately
    }
    let own_key = definition_key(node, ctx, &name);
    let onode =
        orig_doc_idx.and_then(|oidx| top_level_definition(ctx, oidx, "attributeGroup", &name));
    if self_ref_closure_is_duplicate_free(node, onode, &name, &own_key, ctx, orig_doc_idx) {
        return;
    }
    let mut names = Vec::new();
    let mut guard: BTreeSet<String> = BTreeSet::new();
    guard.insert(own_key);
    // The redefinition's non-self-reference members (the self-reference is guarded out).
    collect_attribute_names(node, ctx, &mut names, &mut guard);
    // Plus the original definition's attributes (what the self-reference denotes).
    if let Some(onode) = onode {
        collect_attribute_names(onode, ctx, &mut names, &mut guard);
    }
    let mut seen: BTreeSet<&(Option<CompactString>, CompactString)> = BTreeSet::new();
    for n in &names {
        if !seen.insert(n) {
            ctx.error(format!(
                "redefined attributeGroup {name:?} declares attribute {:?} more than once",
                n.1
            ));
        }
    }
}

/// Whether the shared closures prove that the walks of
/// [`check_redefine_attr_group_self_ref_duplicates`] find no attribute twice, so a chain of n
/// redefinitions costs no O(n²) walks. The closure of `node` and its original `onode`, skipping
/// `own_key`, reaches the same bodies as the walks when `node` is the registered redefinition and
/// the closures would expand `own_key` into those same two bodies.
fn self_ref_closure_is_duplicate_free(
    node: SchemaRef<'_>,
    onode: Option<SchemaRef<'_>>,
    name: &str,
    own_key: &str,
    ctx: &Ctx,
    orig_doc_idx: Option<usize>,
) -> bool {
    let registered = ctx
        .doc_index(node.document())
        .is_some_and(|index| ctx.attribute_groups.get(own_key) == Some(&(index, node.handle())));
    let same_original = node
        .parent()
        .filter(|p| matches!(p.local_name(), Some("redefine" | "override")))
        .is_some_and(|redefine| redefine_original_doc(ctx, redefine) == orig_doc_idx);
    let unsuitable_original =
        // #[gamma::skip(logical.or_remove_right, tag="equivalent", reason="The sole production caller passes orig_doc_idx computed from this node's redefine parent by the same redefine_original_doc function, so same_original is necessarily true.")]
        !registered || !same_original;
    if
    // #[gamma::skip(logical.or_remove_right, tag="equivalent", reason="The caller has already found a self reference by comparing the raw definition key with a trimmed reference key. A definition name with leading or trailing whitespace cannot satisfy that comparison, so name.trim() equals name on this path.")]
    unsuitable_original || name.trim() != name {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    }
    let mut closures = ctx.redefine_attribute_closures.borrow_mut();
    let closures = closures.get_or_insert_with(|| AttributeClosures::of_all_names(ctx));
    if !closures.walks_agree() {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    }
    let roots: Vec<SchemaRef<'_>> = iter::once(node).chain(onode).collect();
    !closures
        .of_roots(ctx, &roots, Some(own_key))
        .has_duplicates()
}

/// Collect the `name -> declared type` of each attribute reachable from an attribute group or
/// complex type (direct and via `attributeGroup` refs); attributes without a `type` attribute are
/// omitted.
pub(super) fn collect_attribute_types(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    out: &mut BTreeMap<String, String>,
    guard: &mut BTreeSet<String>,
) {
    let mut pending = vec![xsd_children(node)];
    while let Some(mut children) = pending.pop() {
        if ctx.resource_exhausted() {
            return;
        }
        let Some(c) = children.next() else {
            continue;
        };
        pending.push(children);
        match c.local_name() {
            Some("attribute") => {
                if let Some(n) = attr(c, "name")
                    && let Some(t) = attr(c, "type")
                {
                    out.entry(local_ref(n.trim()).to_string())
                        .or_insert_with(|| t.trim().to_string());
                }
            }
            Some("attributeGroup") => {
                if let Some(r) = attr(c, "ref") {
                    let name = component_reference_key(ctx, c, &r);
                    if guard.insert(name.clone())
                        && let Some(&(gidx, gnode)) = ctx.attribute_groups.get(&name)
                    {
                        pending.push(xsd_children(NodeRef::new(ctx.doc(gidx), gnode)));
                    }
                }
            }
            _ => {}
        }
    }
}

/// A type redefined in an `xs:redefine` must derive by restriction/extension from *itself*.
#[cold]
#[inline(never)]
pub(super) fn check_redefine_type(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    let step = xsd_children(node).find_map(|c| match c.local_name() {
        Some("restriction" | "extension") => Some(c),
        Some("simpleContent" | "complexContent") => {
            xsd_children(c).find(|&d| matches!(d.local_name(), Some("restriction" | "extension")))
        }
        _ => None,
    });
    let Some(step) = step else {
        ctx.error(format!("redefined type {name:?} must derive from itself"));
        return;
    };
    if let Some(base) = attr(step, "base") {
        // Self-derivation requires both the same local name *and* the same namespace: `foo:b-ct`
        // (an imported namespace) is not a redefinition of `b-ct` in the target namespace (XSTS
        // Schema_w3c/schQ4).
        let prefix = base.trim().split_once(':').map(|(p, _)| p);
        let base_ns = step.namespace_for_prefix(prefix);
        if local_ref(base.trim()) != name || base_ns != ctx.target_ns.as_deref() {
            ctx.error(format!("redefined type {name:?} must derive from itself"));
        }
    } else {
        ctx.error(format!("redefined type {name:?} must derive from itself"));
    }
}

/// A group/attributeGroup redefined in an `xs:redefine` may reference itself at most once; a group
/// self-reference must have `minOccurs = maxOccurs = 1`.
/// A redefined model group without a self-reference must be a valid *restriction* of the original
/// group definition (in the redefined document). Reuses the Particle-Valid-Restriction cardinality
/// and structure checks (XSTS `Schema_w3c/schL1`, and `schN6`/`schN7`/`schN12` — a redefine that
/// changes an element's type incompatibly). The self-reference (extension) idiom is exempt. Runs
/// even when imports are present: the PVR/`NameAndTypeOK` checks are lenient on unresolvable
/// (imported) types, so they only flag definite violations.
#[cold]
#[inline(never)]
pub(super) fn check_redefine_group_restriction(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    orig_doc: Option<usize>,
) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    let Some(orig_idx) = orig_doc else {
        return;
    };
    let has_self_ref = node
        .descendants()
        .any(|r| r.local_name() == Some("group") && is_self_reference(r, node, ctx, &name));
    if has_self_ref {
        return;
    }
    let Some(orig_node) = top_level_definition(ctx, orig_idx, "group", &name) else {
        return;
    };
    let derived = parse_content_group(node, ctx, &mut Vec::new());
    let base = parse_content_group(orig_node, ctx, &mut Vec::new());
    check_restriction_cardinality(&derived, &base, ctx);
    check_restriction_structure(&derived, &base, ctx);
}

/// Find a top-level `group` definition named `name` in `doc`, whether declared directly under
/// `xs:schema` or inside an `xs:redefine`/`xs:override` (where a redefinition re-declares it).
pub(super) fn find_group_definition<'a>(
    doc: &'a dyn Navigator,
    name: &str,
) -> Option<SchemaRef<'a>> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)?;
    for c in xsd_children(root) {
        match c.local_name() {
            Some("group") if attr(c, "name").as_deref() == Some(name) => return Some(c),
            Some("redefine" | "override") => {
                if let Some(g) = xsd_children(c).find(|&g| {
                    g.local_name() == Some("group") && attr(g, "name").as_deref() == Some(name)
                }) {
                    return Some(g);
                }
            }
            _ => {}
        }
    }
    None
}

/// The local names of the direct `element` branches of a group whose content model is a top-level
/// `xs:choice`. Returns `None` when the group's content is not a choice, so callers stay conservative.
fn choice_branch_element_names(group_node: SchemaRef<'_>) -> Option<BTreeSet<String>> {
    let choice = xsd_children(group_node).find(|&c| c.local_name() == Some("choice"))?;
    Some(
        xsd_children(choice)
            .filter(|&c| c.local_name() == Some("element"))
            .filter_map(|c| attr(c, "name").map(|n| local_ref(n.trim()).to_string()))
            .collect(),
    )
}

/// A self-referencing model-group redefinition extends the original (the self-reference denotes the
/// pre-redefinition group). When both the redefinition and the original are an `xs:choice`, an
/// element branch added by the redefinition that shares a name with an original branch appears twice
/// in the combined choice — a non-deterministic ("duplicate element in a redefine") content model
/// (XSTS `Schema_w3c/schN10`). Scoped to choice/choice, where a duplicate branch name is always a
/// UPA violation, so no valid redefinition is rejected.
#[cold]
#[inline(never)]
pub(super) fn check_redefine_group_self_ref_duplicates(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    orig_doc_idx: Option<usize>,
) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    let Some(choice) = xsd_children(node).find(|&c| c.local_name() == Some("choice")) else {
        return;
    };
    let has_self_ref = xsd_children(choice)
        .any(|c| c.local_name() == Some("group") && is_self_reference(c, node, ctx, &name));
    if !has_self_ref {
        return;
    }
    let new_names: BTreeSet<String> = xsd_children(choice)
        .filter(|&c| c.local_name() == Some("element"))
        .filter_map(|c| attr(c, "name").map(|n| local_ref(n.trim()).to_string()))
        .collect();
    let Some(oidx) = orig_doc_idx else {
        return;
    };
    let odoc = ctx.doc(oidx);
    let Some(onode) = find_group_definition(odoc, &name) else {
        return;
    };
    let Some(orig_names) = choice_branch_element_names(onode) else {
        return;
    };
    for n in &new_names {
        if orig_names.contains(n) {
            ctx.error(format!(
                "redefined group {name:?} adds element {n:?} already present in the original (duplicate element in a redefine)"
            ));
        }
    }
}

#[cold]
#[inline(never)]
pub(super) fn check_redefine_group(node: SchemaRef<'_>, ctx: &Ctx) {
    let Some(name) = attr(node, "name") else {
        return;
    };
    let is_group = node.local_name() == Some("group");
    let ref_local = if is_group { "group" } else { "attributeGroup" };
    let mut self_refs = 0usize;
    for r in node.descendants() {
        if r.local_name() == Some(ref_local)
            && r.namespace_uri() == Some(XSD_NS)
            && is_self_reference(r, node, ctx, &name)
        {
            self_refs += 1;
            if is_group
                && (attr(r, "minOccurs").is_some_and(|m| m.trim() != "1")
                    || attr(r, "maxOccurs").is_some_and(|m| m.trim() != "1"))
            {
                ctx.error(format!(
                    "a self-reference in redefined group {name:?} must have occurrence 1"
                ));
            }
        }
    }
    if self_refs > 1 {
        ctx.error(format!(
            "redefined {ref_local} {name:?} may reference itself at most once"
        ));
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use core::mem;

    #[test]
    fn zero_dec11_shadowed_redefinitions_do_not_claim_registered_closure_proofs() {
        let main = schema(
            "<xs:redefine schemaLocation='a.xsd'><xs:attributeGroup name='G'><xs:attributeGroup ref='G'/><xs:attribute name='new'/></xs:attributeGroup></xs:redefine><xs:redefine schemaLocation='a.xsd'><xs:attributeGroup name='G'><xs:attributeGroup ref='G'/></xs:attributeGroup></xs:redefine>",
        );
        let base =
            schema("<xs:attributeGroup name='G'><xs:attribute name='old'/></xs:attributeGroup>");
        let mut ctx = ctx_over(&main, &base);
        register_top_level(&mut ctx, 1);
        register_top_level(&mut ctx, 0);
        register_redefinitions(&mut ctx, 0);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| {
                is_xsd(node, "attributeGroup") && attr(node, "name").as_deref() == Some("G")
            })
            .expect("first, shadowed group");
        let original = top_level_definition(&ctx, 1, "attributeGroup", "G").expect("original");
        let key = definition_key(node, &ctx, "G");
        assert!(!self_ref_closure_is_duplicate_free(
            node,
            Some(original),
            "G",
            &key,
            &ctx,
            Some(1)
        ));
        super::super::compile::ATTRIBUTE_NAME_WALKS.with(|count| count.set(0));
        check_redefine_attr_group_self_ref_duplicates(node, &ctx, Some(1));
        assert_eq!(
            super::super::compile::ATTRIBUTE_NAME_WALKS.with(Cell::get),
            2
        );
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn zero_dec11_redefinition_namespace_mismatches_require_the_name_walk() {
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:m="urn:replacement" targetNamespace="urn:replacement"><xs:redefine schemaLocation="a.xsd"><xs:attributeGroup name="G"><xs:attributeGroup ref="m:G"/><xs:attribute name="new"/></xs:attributeGroup></xs:redefine></xs:schema>"#;
        let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:original"><xs:attributeGroup name="G"><xs:attribute name="old"/></xs:attributeGroup></xs:schema>"#;
        let mut ctx = ctx_over(main, base);
        ctx.doc_effective_ns = vec![Some("urn:replacement".into()), Some("urn:original".into())];
        register_top_level(&mut ctx, 1);
        register_top_level(&mut ctx, 0);
        register_redefinitions(&mut ctx, 0);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| {
                is_xsd(node, "attributeGroup") && attr(node, "name").as_deref() == Some("G")
            })
            .expect("replacement");
        let original = top_level_definition(&ctx, 1, "attributeGroup", "G").expect("original");
        let key = definition_key(node, &ctx, "G");
        assert!(!self_ref_closure_is_duplicate_free(
            node,
            Some(original),
            "G",
            &key,
            &ctx,
            Some(1)
        ));
        super::super::compile::ATTRIBUTE_NAME_WALKS.with(|count| count.set(0));
        check_redefine_attr_group_self_ref_duplicates(node, &ctx, Some(1));
        assert_eq!(
            super::super::compile::ATTRIBUTE_NAME_WALKS.with(Cell::get),
            2
        );
    }

    #[test]
    fn campaign_nonself_reference_names_do_not_allocate_expanded_keys() {
        let other = "unrelated".repeat(256);
        let doc = Document::parse(StringEventReader::from_str(&schema(&format!(
            "<xs:attributeGroup name='G'><xs:attributeGroup ref='{other}'/></xs:attributeGroup>"
        ))))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        let group = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| attr(node, "name").is_some())
            .unwrap();
        let reference = group.child_elements().next().unwrap().as_node();
        super::super::complex_type::COMPONENT_REFERENCE_KEY_BYTES.with(|count| count.set(0));
        assert!(!is_self_reference(reference, group, &ctx, "G"));
        assert_eq!(
            super::super::complex_type::COMPONENT_REFERENCE_KEY_BYTES.with(Cell::get),
            0
        );
    }

    #[test]
    fn campaign_redefine_scanning_does_not_stop_at_an_empty_document_or_nameless_attribute() {
        let document = Document::parse(StringEventReader::from_str(&schema(
            "<xs:redefine schemaLocation='missing'><xs:group name='G'><xs:sequence/></xs:group></xs:redefine>",
        ))).unwrap();
        let ctx = empty_ctx(vec![Document::new().unwrap(), document]);
        check_redefine(&ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|e| e.contains("could not be loaded"))
        );
        let ctx = ctx_over(
            &schema("<xs:attributeGroup name='G'/>"),
            &schema(
                "<xs:attributeGroup name='G'><xs:attribute/><xs:attribute name='a' use='required'/></xs:attributeGroup>",
            ),
        );
        let node = |i| {
            ctx.doc(i)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "attributeGroup"))
                .unwrap()
        };
        check_redefine_attr_original_constraints(node(0), node(1), "G", &|_| false, &ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("drops required"));
    }

    #[test]
    fn campaign_original_redefine_lookups_handle_wrong_kinds_missing_names_and_document_zero() {
        for body in [
            "<xs:redefine schemaLocation='a.xsd'><xs:complexType name='S'><xs:restriction base='S'/></xs:complexType></xs:redefine>",
            "<xs:redefine schemaLocation='a.xsd'><xs:complexType><xs:complexContent><xs:extension base='T'/></xs:complexContent></xs:complexType></xs:redefine>",
        ] {
            let ctx = ctx_over(
                &schema(body),
                &schema(
                    "<xs:simpleType name='S'><xs:restriction base='xs:string'/></xs:simpleType>",
                ),
            );
            let root = ctx.doc(0).root();
            let restriction = root.descendants().find(|&n| is_xsd(n, "restriction"));
            if let Some(restriction) = restriction {
                assert!(redefine_original_simple_type(&ctx, restriction, "S").is_none());
            } else {
                let cc = root
                    .descendants()
                    .find(|&n| is_xsd(n, "complexContent"))
                    .unwrap();
                assert!(redefine_original_complex_type(&ctx, cc, "T").is_none());
            }
            assert!(redefine_original_complex_type(&ctx, root, "T").is_none());
        }
        let ctx = ctx_over(
            &schema("<xs:group name='G'><xs:sequence/></xs:group>"),
            &schema(""),
        );
        assert!(redefine_counterpart_exists(
            &ctx,
            0,
            "group",
            "G",
            &mut BTreeSet::new()
        ));
    }

    #[test]
    fn campaign_redefine_reference_checks_preserve_component_kinds_and_expanded_names() {
        let main = schema(
            "<xs:redefine schemaLocation='a.xsd'><xs:attributeGroup name='G' xmlns:f='urn:foreign'><xs:attribute ref='G'/><xs:attributeGroup ref='f:G'/></xs:attributeGroup><xs:complexType name='H'/><xs:group name='H'><xs:sequence/></xs:group></xs:redefine>",
        );
        let ctx = ctx_over(&main, &schema(""));
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "attributeGroup"))
            .unwrap();
        assert!(!has_attribute_group_self_ref(node, &ctx, "G"));
        let foreign = xsd_children(node)
            .find(|&n| is_xsd(n, "attributeGroup"))
            .unwrap();
        assert!(!is_self_reference(foreign, node, &ctx, "G"));
        assert_eq!(
            find_group_definition(ctx.doc(0), "H").unwrap().local_name(),
            Some("group")
        );
        for child in [
            "<xs:group ref='H'/><xs:element name='extra'/>",
            "<xs:element ref='G'/>",
        ] {
            let main = schema(&format!(
                "<xs:element name='G' type='xs:string'/><xs:group name='H'><xs:sequence/></xs:group><xs:redefine schemaLocation='a.xsd'><xs:group name='G'><xs:sequence>{child}</xs:sequence></xs:group></xs:redefine>"
            ));
            let mut ctx = ctx_over(
                &main,
                &schema("<xs:group name='G'><xs:sequence/></xs:group>"),
            );
            register_top_level(&mut ctx, 0);
            let node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "redefine"))
                .unwrap()
                .children()
                .find(|&n| is_xsd(n, "group"))
                .unwrap();
            check_redefine_group_restriction(node, &ctx, Some(1));
            assert!(!ctx.errors.borrow().is_empty(), "{child}");
        }
        let main = schema(
            "<xs:redefine schemaLocation='a.xsd'><xs:group name='G'><xs:choice><xs:group ref='H'/><xs:element name='a'/></xs:choice></xs:group></xs:redefine>",
        );
        let ctx = ctx_over(
            &main,
            &schema("<xs:group name='G'><xs:choice><xs:element name='a'/></xs:choice></xs:group>"),
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "group"))
            .unwrap();
        check_redefine_group_self_ref_duplicates(node, &ctx, Some(1));
        assert!(ctx.errors.borrow().is_empty());
    }

    #[test]
    fn campaign_shared_redefine_proofs_skip_repeated_attribute_name_walks() {
        let main = schema(
            "<xs:redefine schemaLocation='a.xsd'><xs:attributeGroup name='G'><xs:attributeGroup ref='G'/><xs:attribute name='new'/></xs:attributeGroup></xs:redefine>",
        );
        let base =
            schema("<xs:attributeGroup name='G'><xs:attribute name='old'/></xs:attributeGroup>");
        let mut ctx = ctx_over(&main, &base);
        register_top_level(&mut ctx, 1);
        register_top_level(&mut ctx, 0);
        register_redefinitions(&mut ctx, 0);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "attributeGroup"))
            .unwrap();
        super::super::compile::ATTRIBUTE_NAME_WALKS.with(|count| count.set(0));
        super::super::attribute_closure::latest_tests::SCANS.with(|count| count.set(0));
        check_redefine_attr_group_self_ref_duplicates(node, &ctx, Some(1));
        assert!(ctx.errors.borrow().is_empty());
        assert_eq!(
            super::super::compile::ATTRIBUTE_NAME_WALKS.with(Cell::get),
            0
        );
        assert_eq!(
            super::super::attribute_closure::latest_tests::SCANS.with(Cell::get),
            2
        );
    }

    #[test]
    fn campaign_original_group_lookup_requires_a_named_group_inside_a_loaded_redefinition() {
        let original =
            schema("<xs:group name='g'><xs:sequence/></xs:group><xs:complexType name='g'/>");
        for (replacement, loaded, expected) in [
            (
                schema(
                    "<xs:redefine schemaLocation='base.xsd'><xs:group name='g'><xs:sequence><xs:group ref='g'/></xs:sequence></xs:group></xs:redefine>",
                ),
                true,
                true,
            ),
            (
                schema(
                    "<xs:redefine schemaLocation='base.xsd'><xs:group name='g'><xs:sequence><xs:group ref='g'/></xs:sequence></xs:group></xs:redefine>",
                ),
                false,
                false,
            ),
            (
                schema(
                    "<xs:redefine schemaLocation='base.xsd'><xs:complexType name='g'><xs:complexContent><xs:extension base='g'><xs:sequence><xs:group ref='g'/></xs:sequence></xs:extension></xs:complexContent></xs:complexType></xs:redefine>",
                ),
                true,
                false,
            ),
            (
                format!(
                    "<xs:schema xmlns:xs='{XSD_NS}' schemaLocation='base.xsd'><xs:group name='g'><xs:sequence><xs:group ref='g'/></xs:sequence></xs:group></xs:schema>"
                ),
                true,
                false,
            ),
            (
                schema(
                    "<xs:complexType name='C'><xs:sequence><xs:group ref='g'/></xs:sequence></xs:complexType>",
                ),
                true,
                false,
            ),
        ] {
            let documents = [&original, &replacement]
                .into_iter()
                .map(|source| Document::parse(StringEventReader::from_str(source)).unwrap())
                .collect();
            let mut ctx = empty_ctx(documents);
            if loaded {
                ctx.loaded_schemas
                    .insert("base.xsd".into(), LoadedSchema::Document(0));
            }
            assert!(redefine_original_group(&ctx, ctx.doc(0).root(), "g").is_none());
            let reference = ctx
                .doc(1)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "group") && attr(node, "ref").is_some())
                .unwrap();
            let found = redefine_original_group(&ctx, reference, "g");
            let original_node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "group"))
                .unwrap();
            assert_eq!(found, expected.then_some((0, original_node.handle())));
        }
    }

    fn no_resolve(_: &str) -> Option<String> {
        None
    }

    fn table<'a>(entries: &'a [(&'static str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |loc: &str| {
            entries
                .iter()
                .find(|(l, _)| *l == loc)
                .map(|(_, t)| t.clone())
        }
    }

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    /// Compile `main` against one redefined document `a.xsd`, returning the diagnostics.
    fn errors_over(main: &str, a: &str) -> String {
        compile(main, &table(&[("a.xsd", a.to_string())]))
            .err()
            .unwrap_or_default()
    }

    /// A two-document `Ctx`: the main document, and `a.xsd` loaded from that location.
    fn ctx_over(main: &str, a: &str) -> Ctx {
        let docs = vec![
            Document::parse(StringEventReader::from_str(main)).unwrap(),
            Document::parse(StringEventReader::from_str(a)).unwrap(),
        ];
        let mut ctx = empty_ctx(docs);
        ctx.loaded_schemas
            .insert(CompactString::from("a.xsd"), LoadedSchema::Document(1));
        ctx
    }

    #[test]
    fn dec10_original_simple_types_require_redefine_self_bases_and_exact_search_work() {
        let originals = schema(
            "<xs:simpleType name='T'><xs:restriction base='xs:int'/></xs:simpleType><xs:simpleType name='Other'><xs:restriction base='xs:string'/></xs:simpleType>",
        );
        for (kind, base, expected) in [
            ("redefine", "T", Some(1)),
            ("redefine", "Other", None),
            ("override", "T", None),
        ] {
            let main = schema(&format!(
                "<xs:{kind} schemaLocation='a.xsd'><xs:simpleType name='T'><xs:restriction base='{base}'/></xs:simpleType></xs:{kind}>"
            ));
            let ctx = ctx_over(&main, &originals);
            let restriction = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "restriction"))
                .unwrap();
            assert_eq!(
                redefine_original_simple_type(&ctx, restriction, base).map(|(i, _)| i),
                expected,
                "{kind}/{base}"
            );
        }
        let main = schema(
            "<xs:redefine schemaLocation='a.xsd'><xs:simpleType name='T'><xs:restriction base='T'/></xs:simpleType></xs:redefine>",
        );
        for limit in [0, 1] {
            let mut ctx = ctx_over(&main, &originals);
            ctx.options = ctx.options.with_max_component_expansions(limit);
            let restriction = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "restriction"))
                .unwrap();
            let result = redefine_original_simple_type(&ctx, restriction, "T");
            assert_eq!(result.map(|(i, _)| i), (limit == 1).then_some(1));
            assert_eq!(ctx.resource_exhausted(), limit == 0);
        }
    }

    #[test]
    fn dec10_original_search_skips_a_revisited_branch_before_the_matching_sibling() {
        let sources = [
            schema(
                "<xs:redefine schemaLocation='a.xsd'><xs:simpleType name='T'><xs:restriction base='T'/></xs:simpleType></xs:redefine>",
            ),
            schema(
                "<xs:include schemaLocation='good.xsd'/><xs:include schemaLocation='cycle.xsd'/>",
            ),
            schema("<xs:simpleType name='T'><xs:restriction base='xs:int'/></xs:simpleType>"),
        ];
        let documents = sources
            .iter()
            .map(|s| Document::parse(StringEventReader::from_str(s)).unwrap())
            .collect();
        let mut ctx = empty_ctx(documents);
        for (location, index) in [("a.xsd", 1), ("good.xsd", 2), ("cycle.xsd", 1)] {
            ctx.loaded_schemas
                .insert(location.into(), LoadedSchema::Document(index));
        }
        ctx.options = ctx.options.with_max_component_expansions(2);
        let restriction = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "restriction"))
            .unwrap();
        let found = redefine_original_simple_type(&ctx, restriction, "T").unwrap();
        assert_eq!(found.0, 2);
        assert_eq!(
            attr(NodeRef::new(ctx.doc(found.0), found.1), "name").as_deref(),
            Some("T")
        );
        assert!(!ctx.resource_exhausted());
    }

    #[test]
    fn dec10_counterpart_search_handles_a_cyclic_include_back_to_document_zero() {
        let mut ctx = ctx_over(
            &schema("<xs:include schemaLocation='a.xsd'/>"),
            &schema("<xs:include schemaLocation='main.xsd'/>"),
        );
        ctx.loaded_schemas
            .insert("main.xsd".into(), LoadedSchema::Document(0));
        assert!(!redefine_counterpart_exists(
            &ctx,
            1,
            "simpleType",
            "Missing",
            &mut BTreeSet::new()
        ));
    }

    #[test]
    fn campaign_top_level_cache_keeps_document_zero_separate_from_loaded_documents() {
        let ctx = ctx_over(
            &schema(r#"<xs:group name="g"><xs:sequence/></xs:group>"#),
            ORIGINALS,
        );
        for index in [0, 1, 0, 1] {
            let found = top_level_definition(&ctx, index, "group", "g").expect("group");
            assert!(ptr::addr_eq(found.document(), ctx.doc(index)));
            assert_eq!(found.local_name(), Some("group"));
        }
    }

    #[test]
    fn campaign_original_search_returns_the_chameleon_copy_in_the_referrers_namespace() {
        let empty = schema("");
        let wrapper = schema(r#"<xs:include schemaLocation="leaf.xsd"/>"#);
        let leaf = schema(
            r#"<xs:complexType name="T"><xs:sequence/></xs:complexType><xs:group name="g"><xs:sequence/></xs:group>"#,
        );
        let docs = [&empty, &wrapper, &leaf, &leaf]
            .into_iter()
            .map(|xml| Document::parse(StringEventReader::from_str(xml)).expect("schema"))
            .collect();
        let mut ctx = empty_ctx(docs);
        ctx.doc_effective_ns = vec![
            Some("urn:a".into()),
            Some("urn:b".into()),
            Some("urn:a".into()),
            Some("urn:b".into()),
        ];
        ctx.loaded_schemas
            .insert("leaf.xsd".into(), LoadedSchema::Document(2));
        ctx.namespace_copies
            .insert(("leaf.xsd".into(), Some("urn:b".into())), 3);
        for (kind, found) in [
            (
                "complexType",
                find_original_complex_type(&ctx, 1, "T", &mut BTreeSet::new()),
            ),
            (
                "group",
                find_original_group(&ctx, 1, "g", &mut BTreeSet::new()),
            ),
        ] {
            let (index, handle) = found.expect("original in included document");
            assert_eq!(index, 3, "{kind}");
            assert_eq!(
                NodeRef::new(ctx.doc(index), handle).local_name(),
                Some(kind)
            );
        }
    }

    #[test]
    fn latest_missing_redefine_targets_require_a_location_and_a_component() {
        for (attributes, children, expected) in [
            ("", r#"<xs:group name="G"><xs:sequence/></xs:group>"#, 0),
            (r#" schemaLocation="missing""#, "<xs:annotation/>", 0),
            (
                r#" schemaLocation="missing""#,
                r#"<xs:annotation/><xs:group name="G"><xs:sequence/></xs:group>"#,
                1,
            ),
        ] {
            let main = schema(&format!(
                "<xs:redefine{attributes}>{children}</xs:redefine>"
            ));
            let ctx = ctx_over(&main, &schema(""));
            let node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&n| is_xsd(n, "redefine"))
                .unwrap();
            check_one_redefine(&ctx, node);
            assert_eq!(
                ctx.errors
                    .borrow()
                    .iter()
                    .filter(|e| e.contains("could not be loaded"))
                    .count(),
                expected
            );
        }
    }

    #[test]
    fn latest_redefine_fixed_attributes_skip_annotations_and_distinguish_absence_from_nonattributes()
     {
        for (original, replacement, expected) in [
            (
                r#"<xs:annotation/><xs:attribute name="a" use="required"/>"#,
                "",
                "drops required",
            ),
            (
                r#"<xs:attribute name="a" fixed="v"/>"#,
                r#"<xs:attribute name="a" fixed="v"/><xs:attribute name="b"/>"#,
                "",
            ),
            (
                r#"<xs:attribute name="a" fixed="v"/>"#,
                r#"<xs:attributeGroup name="a" fixed="v"/><xs:attribute name="a" fixed="different"/>"#,
                "does not preserve fixed",
            ),
            (r#"<xs:attribute name="a" fixed="v"/>"#, "", ""),
        ] {
            let main = schema(&format!(
                r#"<xs:attributeGroup name="G">{replacement}</xs:attributeGroup>"#
            ));
            let base = schema(&format!(
                r#"<xs:attributeGroup name="G">{original}</xs:attributeGroup>"#
            ));
            let ctx = ctx_over(&main, &base);
            let node = |index| {
                ctx.doc(index)
                    .root()
                    .descendants()
                    .find(|&n| is_xsd(n, "attributeGroup"))
                    .unwrap()
            };
            check_redefine_attr_original_constraints(node(0), node(1), "G", &|_| false, &ctx);
            if expected.is_empty() {
                assert_eq!(ctx.errors.borrow().len(), 0);
            } else {
                assert_eq!(ctx.errors.borrow().len(), 1);
                assert!(ctx.errors.borrow()[0].contains(expected));
            }
        }
    }

    #[test]
    fn latest_redefined_group_references_use_namespace_and_component_kind() {
        for body in [
            r#"<xs:group name="G" xmlns:f="urn:foreign"><xs:sequence><f:group ref="G"/><xs:group ref="G"/></xs:sequence></xs:group>"#,
            r#"<xs:attributeGroup name="G"><xs:attributeGroup ref="G" minOccurs="2"/></xs:attributeGroup>"#,
        ] {
            let ctx = ctx_over(&schema(body), &schema(""));
            let node = ctx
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
            check_redefine_group(node, &ctx);
            assert_eq!(ctx.errors.borrow().len(), 0);
        }
    }

    #[test]
    fn latest_original_simple_type_lookup_keeps_both_optional_parent_boundaries() {
        for xml in [
            "",
            r#"<xs:restriction xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        ] {
            let document = if xml.is_empty() {
                Document::new().unwrap()
            } else {
                Document::parse(StringEventReader::from_str(xml)).unwrap()
            };
            let ctx = empty_ctx(vec![document]);
            let root = ctx.doc(0).root();
            let node = root
                .child_elements()
                .next()
                .map_or(root, crate::dom::ElementRef::as_node);
            assert!(redefine_original_simple_type(&ctx, node, "S").is_none());
        }
    }

    #[test]
    fn latest_shared_redefine_closure_preserves_sorted_missing_name_diagnostics() {
        let main = schema(
            r#"<xs:redefine schemaLocation="a.xsd"><xs:attributeGroup name="G"><xs:attribute name="z"/><xs:attribute name="a"/></xs:attributeGroup></xs:redefine>"#,
        );
        let base = schema(r#"<xs:attributeGroup name="G"/>"#);
        let ctx = ctx_over(&main, &base);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "attributeGroup"))
            .unwrap();
        super::super::compile::ATTRIBUTE_NAME_WALKS.with(|count| count.set(0));
        check_redefine_attr_group_restriction(node, &ctx, Some(1));
        assert_eq!(
            super::super::compile::ATTRIBUTE_NAME_WALKS.with(Cell::get),
            0
        );
        assert_eq!(ctx.errors.borrow().as_slice(), &[
            "redefined attributeGroup \"G\" introduces attribute \"a\" absent from the original".to_string(),
            "redefined attributeGroup \"G\" introduces attribute \"z\" absent from the original".to_string(),
        ]);
    }

    #[test]
    fn mutation_redefine_prohibited_uses_require_the_attribute_kind_name_and_use() {
        let original = schema(
            r#"<xs:attributeGroup name="G"><xs:attribute name="a" use="prohibited"/></xs:attributeGroup>"#,
        );
        for child in [
            r#"<xs:attribute name="a" use="prohibited"/>"#,
            r#"<xs:attribute name="b"/>"#,
            r#"<xs:attributeGroup name="a"/>"#,
        ] {
            let main = schema(&format!(
                r#"<xs:attributeGroup name="G">{child}</xs:attributeGroup>"#
            ));
            let ctx = ctx_over(&main, &original);
            let declaration = |index| {
                let root = ctx.doc(index).document_element_handle().unwrap();
                xsd_children(NodeRef::new(ctx.doc(index), root))
                    .next()
                    .unwrap()
            };
            check_redefine_attr_original_constraints(
                declaration(0),
                declaration(1),
                "G",
                &|_| true,
                &ctx,
            );
            assert!(
                ctx.errors.borrow().is_empty(),
                "{child}: {:?}",
                ctx.errors.borrow()
            );
        }
    }
    /// The `xs:complexContent` (or `xs:simpleContent`) node of the first component inside document
    /// 0's first top-level wrapper.
    fn wrapped_content(ctx: &Ctx) -> NodeHandle {
        let doc = ctx.doc(0);
        let wrapper = doc
            .node(doc.document_element_handle().unwrap())
            .expect("source node")
            .child_elements()
            .next()
            .unwrap();
        let ct = xsd_children(wrapper.as_node())
            .find(|&c| is_xsd(c, "complexType"))
            .unwrap();
        xsd_children(ct)
            .find(|&c| is_xsd(c, "complexContent"))
            .unwrap()
            .handle()
    }

    const ORIGINALS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="T"><xs:sequence/></xs:complexType>
          <xs:group name="g"><xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence></xs:group>
        </xs:schema>"#;

    /// Each original-component search records the documents it has walked, and a document already
    /// on the path is not walked again — whatever the caller had already visited.
    #[test]
    fn an_already_visited_document_ends_each_original_search() {
        let ctx = ctx_over(&schema(""), ORIGINALS);

        assert!(
            redefine_counterpart_exists(&ctx, 1, "group", "g", &mut BTreeSet::new()),
            "the counterpart is there to be found"
        );
        assert!(
            !redefine_counterpart_exists(&ctx, 1, "group", "g", &mut BTreeSet::from([1])),
            "a document the caller already walked is not walked again"
        );

        assert!(find_original_complex_type(&ctx, 1, "T", &mut BTreeSet::new()).is_some());
        assert!(
            find_original_complex_type(&ctx, 1, "T", &mut BTreeSet::from([1])).is_none(),
            "a document the caller already walked is not walked again"
        );

        assert!(find_original_group(&ctx, 1, "g", &mut BTreeSet::new()).is_some());
        assert!(
            find_original_group(&ctx, 1, "g", &mut BTreeSet::from([1])).is_none(),
            "a document the caller already walked is not walked again"
        );
    }

    /// A cycle among the redefined documents does not turn a missing counterpart into a present one.
    #[test]
    fn a_cycle_among_redefined_documents_does_not_invent_a_counterpart() {
        let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:include schemaLocation="b.xsd"/>
            </xs:schema>"#
            .to_string();
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:include schemaLocation="a.xsd"/>
            </xs:schema>"#
            .to_string();
        let main = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
               </xs:redefine>"#,
        );

        let err = compile(&main, &table(&[("a.xsd", a), ("b.xsd", b)]))
            .err()
            .unwrap_or_default();
        assert!(
            err.contains(
                r#"xs:redefine redefines xs:group "g" which the redefined schema does not define"#
            ),
            "{err}"
        );
    }

    /// A redefine whose target never loaded leaves its redefinitions with nothing to correspond to.
    #[test]
    fn a_redefine_of_an_unloadable_document_is_reported() {
        let main = schema(
            r#"<xs:redefine schemaLocation="missing.xsd">
                 <xs:complexType name="T"><xs:complexContent><xs:extension base="T"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
               </xs:redefine>"#,
        );
        let err = compile(&main, &no_resolve).err().unwrap_or_default();
        assert!(
            err.contains(
                "xs:redefine targets a schema document that could not be loaded, so its redefined components are undefined"
            ),
            "{err}"
        );
    }

    /// A self-derivation inside `xs:redefine` denotes the original definition — and only there, and
    /// only when the base really is the redefinition's own name.
    #[test]
    fn only_a_same_named_base_inside_a_redefine_denotes_the_original() {
        let redefining = |wrapper: &str, base: &str| {
            schema(&format!(
                r#"<xs:{wrapper} schemaLocation="a.xsd">
                     <xs:complexType name="T">
                       <xs:complexContent><xs:extension base="{base}"><xs:sequence/></xs:extension></xs:complexContent>
                     </xs:complexType>
                   </xs:{wrapper}>"#
            ))
        };

        let ctx = ctx_over(&redefining("redefine", "T"), ORIGINALS);
        let original = { top_level_definition(&ctx, 1, "complexType", "T").unwrap() };
        assert_eq!(
            redefine_original_complex_type(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, wrapped_content(&ctx)),
                "T"
            ),
            Some((1, original.handle()))
        );

        let ctx = ctx_over(&redefining("override", "T"), ORIGINALS);
        assert_eq!(
            redefine_original_complex_type(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, wrapped_content(&ctx)),
                "T"
            ),
            None,
            "an xs:override has no self-derivation semantics"
        );

        let ctx = ctx_over(&redefining("redefine", "Other"), ORIGINALS);
        assert_eq!(
            redefine_original_complex_type(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, wrapped_content(&ctx)),
                "Other"
            ),
            None,
            "a base of another name is an ordinary reference"
        );
    }

    /// A group reference denotes the original only when it sits inside the redefinition of a group
    /// of *that* name, directly under `xs:redefine`.
    #[test]
    fn a_group_reference_denotes_the_original_only_inside_its_own_redefinition() {
        let redefining = |group_name: &str| {
            schema(&format!(
                r#"<xs:redefine schemaLocation="a.xsd">
                     <xs:group name="{group_name}"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
                   </xs:redefine>"#
            ))
        };
        let group_ref = |ctx: &Ctx| {
            let doc = ctx.doc(0);
            doc.cursor_descendants(doc.document_element_handle().unwrap())
                .find(|&n| {
                    is_xsd(NodeRef::new(doc as &dyn Navigator, n), "group")
                        && attr(NodeRef::new(doc as &dyn Navigator, n), "ref").as_deref()
                            == Some("g")
                })
                .unwrap()
        };

        let ctx = ctx_over(&redefining("g"), ORIGINALS);
        let original = top_level_definition(&ctx, 1, "group", "g").unwrap();
        assert_eq!(
            redefine_original_group(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, group_ref(&ctx)),
                "g"
            ),
            Some((1, original.handle()))
        );

        let ctx = ctx_over(&redefining("other"), ORIGINALS);
        assert_eq!(
            redefine_original_group(
                &ctx,
                NodeRef::new(ctx.doc(0) as &dyn Navigator, group_ref(&ctx)),
                "g"
            ),
            None,
            "a reference inside the redefinition of a *different* group is an ordinary reference"
        );
    }

    /// A redefined type must derive from itself, whether it declares the wrong base or none at all.
    #[test]
    fn a_redefined_type_must_derive_from_itself() {
        let a = schema(
            r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>
               <xs:complexType name="U"><xs:sequence/></xs:complexType>"#,
        );
        let no_derivation = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:complexType name="T"><xs:sequence/></xs:complexType>
               </xs:redefine>"#,
        );
        let err = errors_over(&no_derivation, &a);
        assert!(
            err.contains(r#"redefined type "T" must derive from itself"#),
            "{err}"
        );

        let wrong_base = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:complexType name="T"><xs:complexContent><xs:extension base="U"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
               </xs:redefine>"#,
        );
        let err = errors_over(&wrong_base, &a);
        assert!(
            err.contains(r#"redefined type "T" must derive from itself"#),
            "{err}"
        );

        let no_base = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:complexType name="T"><xs:complexContent><xs:extension><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
               </xs:redefine>"#,
        );
        let err = errors_over(&no_base, &a);
        assert!(
            err.contains(r#"redefined type "T" must derive from itself"#),
            "{err}"
        );
    }

    /// A self-reference in a redefined group must occur exactly once, with occurrence 1; the same
    /// applies (bar the occurrence rule) to an attribute group. Only a same-kind reference counts.
    #[test]
    fn a_redefinition_may_reference_itself_once_with_occurrence_one() {
        let a = schema(
            r#"<xs:group name="g"><xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence></xs:group>
               <xs:element name="g" type="xs:string"/>
               <xs:attributeGroup name="ag"><xs:attribute name="p" type="xs:string"/></xs:attributeGroup>"#,
        );

        // An `xs:element ref="g"` is not a group self-reference, however it is named.
        let element_ref = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:sequence><xs:group ref="g"/><xs:element ref="g"/></xs:sequence></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&element_ref, &a);
        assert!(
            !err.contains("may reference itself at most once"),
            "only a group reference is a group self-reference: {err}"
        );

        for occurrence in [r#"minOccurs="0""#, r#"maxOccurs="2""#] {
            let src = schema(&format!(
                r#"<xs:redefine schemaLocation="a.xsd">
                     <xs:group name="g"><xs:sequence><xs:group ref="g" {occurrence}/></xs:sequence></xs:group>
                   </xs:redefine>"#
            ));
            let err = errors_over(&src, &a);
            assert!(
                err.contains(r#"a self-reference in redefined group "g" must have occurrence 1"#),
                "{occurrence}: {err}"
            );
        }

        let once = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:sequence><xs:group ref="g" minOccurs="1" maxOccurs="1"/><xs:element name="y" type="xs:string"/></xs:sequence></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&once, &a);
        assert!(!err.contains("must have occurrence 1"), "{err}");

        let twice = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:sequence><xs:group ref="g"/><xs:group ref="g"/></xs:sequence></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&twice, &a);
        assert!(
            err.contains(r#"redefined group "g" may reference itself at most once"#),
            "{err}"
        );

        let ag_twice = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag"><xs:attributeGroup ref="ag"/><xs:attributeGroup ref="ag"/></xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&ag_twice, &a);
        assert!(
            err.contains(r#"redefined attributeGroup "ag" may reference itself at most once"#),
            "{err}"
        );
    }

    /// A redefined model group with no self-reference is a restriction of the original, so it may
    /// not widen the original's occurrence range.
    #[test]
    fn a_redefined_group_without_a_self_reference_must_restrict_the_original() {
        let a = schema(
            r#"<xs:group name="g"><xs:sequence><xs:element name="x" type="xs:string" minOccurs="1" maxOccurs="1"/></xs:sequence></xs:group>"#,
        );
        let widened = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:sequence><xs:element name="x" type="xs:string" minOccurs="0" maxOccurs="3"/></xs:sequence></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&widened, &a);
        assert!(
            err.contains("restriction permits more element occurrences than the base type allows"),
            "the occurrence range is checked: {err}"
        );
        assert!(
            err.contains(
                "restriction permits fewer element occurrences than the base type requires"
            ),
            "in both directions: {err}"
        );
    }

    /// The choice/choice duplicate-branch rule applies to a redefinition that *extends* the
    /// original by referencing itself — and only to one that does.
    #[test]
    fn only_a_self_referencing_choice_redefinition_is_checked_for_duplicate_branches() {
        let a = schema(
            r#"<xs:group name="g"><xs:choice><xs:element name="x" type="xs:string"/></xs:choice></xs:group>
               <xs:element name="g" type="xs:string"/>"#,
        );
        let element_ref = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:choice><xs:element ref="g"/><xs:element name="x" type="xs:string"/></xs:choice></xs:group>
               </xs:redefine>"#,
        );

        let err = errors_over(&element_ref, &a);
        assert!(
            !err.contains("duplicate element in a redefine"),
            "an element reference is not a group self-reference, so this redefinition replaces the original: {err}"
        );
    }

    /// A redefined attribute group without a self-reference replaces the original, so it may not
    /// introduce, drop, re-enable or unfix anything.
    #[test]
    fn a_replacing_attribute_group_redefinition_may_not_widen_the_original() {
        let a = schema(
            r#"<xs:attributeGroup name="ag">
                 <xs:annotation/>
                 <xs:attribute name="keep" type="xs:string" use="required"/>
                 <xs:attribute name="fx" type="xs:string" fixed="v"/>
               </xs:attributeGroup>
               <xs:attribute name="global" type="xs:string"/>"#,
        );

        let introduces = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attribute name="keep" type="xs:string" use="required"/>
                   <xs:attribute name="fx" type="xs:string" fixed="v"/>
                   <xs:attribute name="extra" type="xs:string"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&introduces, &a);
        assert!(
            err.contains(r#"introduces attribute "extra" absent from the original"#),
            "{err}"
        );

        let introduces_ref = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attribute name="keep" type="xs:string" use="required"/>
                   <xs:attribute name="fx" type="xs:string" fixed="v"/>
                   <xs:attribute ref="global"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&introduces_ref, &a);
        assert!(
            err.contains(r#"introduces attribute "global" absent from the original"#),
            "an attribute brought in by reference is introduced too: {err}"
        );
        assert_eq!(
            err.matches(r#"introduces attribute "global""#).count(),
            1,
            "each introduced attribute is reported once: {err}"
        );

        let drops = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attribute name="fx" type="xs:string" fixed="v"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&drops, &a);
        assert!(
            err.contains(r#"redefined attributeGroup "ag" drops required attribute "keep""#),
            "the annotation before it does not hide it: {err}"
        );

        let unfixes = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attribute name="keep" type="xs:string" use="required"/>
                   <xs:attribute name="fx" type="xs:string"/>
                   <xs:attribute name="decoy" type="xs:string" fixed="v"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&unfixes, &a);
        assert!(
            err.contains(
                r#"redefined attributeGroup "ag" does not preserve fixed value of attribute "fx""#
            ),
            "another attribute carrying the same fixed value does not preserve this one's: {err}"
        );

        let prohibited_original = schema(
            r#"<xs:attributeGroup name="ag">
                 <xs:attribute name="gone" type="xs:string" use="prohibited"/>
               </xs:attributeGroup>"#,
        );
        let re_enables = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attribute name="gone" type="xs:string"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&re_enables, &prohibited_original);
        assert!(
            err.contains(r#"re-enables prohibited attribute "gone""#),
            "{err}"
        );
    }

    /// Only `xs:attribute` children of the original are attribute uses of it.
    #[test]
    fn only_attribute_children_of_the_original_are_attribute_uses() {
        let a = schema(
            r#"<xs:attributeGroup name="ag">
                 <xs:sequence name="bogus" use="required"/>
                 <xs:attribute name="keep" type="xs:string"/>
               </xs:attributeGroup>"#,
        );
        let redefinition = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag"><xs:attribute name="keep" type="xs:string"/></xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&redefinition, &a);
        assert!(
            !err.contains(r#"drops required attribute "bogus""#),
            "an xs:sequence is not an attribute use: {err}"
        );
    }

    /// A self-referencing attribute-group redefinition extends the original, so its own members may
    /// not repeat one of the original's — and only a *self*-reference makes it an extension.
    #[test]
    fn a_self_referencing_attribute_group_redefinition_may_not_repeat_an_attribute() {
        let a = schema(
            r#"<xs:attributeGroup name="ag"><xs:attribute name="p" type="xs:string"/></xs:attributeGroup>
               <xs:attributeGroup name="other"><xs:attribute name="p" type="xs:string"/></xs:attributeGroup>"#,
        );

        let duplicate = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attributeGroup ref="ag"/>
                   <xs:attribute name="p" type="xs:string"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&duplicate, &a);
        assert!(
            err.contains(r#"redefined attributeGroup "ag" declares attribute "p" more than once"#),
            "{err}"
        );

        let no_self_ref = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="ag">
                   <xs:attributeGroup ref="other"/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&no_self_ref, &a);
        assert!(
            !err.contains("declares attribute \"p\" more than once"),
            "a reference to another group is not a self-reference: {err}"
        );
    }

    /// The attribute-group redefinition checks report exactly what their reference walks report
    /// when they answer from the shared closures instead.
    #[test]
    fn attribute_group_redefinition_checks_match_their_walks() {
        let original = schema(
            r#"<xs:attributeGroup name="ag">
                 <xs:attribute name="keep" use="required"/>
                 <xs:attribute name="off" use="prohibited"/>
                 <xs:attribute name="fx" fixed="1"/>
                 <xs:attribute name="typed" type="xs:int"/>
                 <xs:attributeGroup ref="mid"/>
                 <xs:attributeGroup ref="tail"/>
               </xs:attributeGroup>
               <xs:attributeGroup name="mid"><xs:attribute name="m"/><xs:attributeGroup ref="tail"/></xs:attributeGroup>
               <xs:attributeGroup name="tail"><xs:attribute name="t"/><xs:attributeGroup ref="mid"/></xs:attributeGroup>
               <xs:attributeGroup name="loop"><xs:attribute name="l"/><xs:attributeGroup ref="loop"/></xs:attributeGroup>
               <xs:attributeGroup name="other"><xs:attribute name="t"/><xs:attribute name="z"/></xs:attributeGroup>"#,
        );
        let redefinitions = [
            // Restrictions: additions direct and through references, a dropped required attribute,
            // a re-enabled prohibited one, a changed fixed value, and an incompatible type.
            r#"<xs:attributeGroup name="ag">
                 <xs:attribute name="off"/>
                 <xs:attribute name="fx" fixed="2"/>
                 <xs:attribute name="typed" type="xs:string"/>
                 <xs:attribute name="new"/>
                 <xs:attributeGroup ref="other"/>
               </xs:attributeGroup>
               <xs:attributeGroup name="mid"><xs:attribute name="m"/><xs:attribute name="extra"/><xs:attributeGroup ref="tail"/></xs:attributeGroup>
               <xs:attributeGroup name="loop"><xs:attribute name="l"/><xs:attribute name="l2"/></xs:attributeGroup>"#,
            // Extensions: repeats of the original, of a referenced group, and a third occurrence.
            r#"<xs:attributeGroup name="ag">
                 <xs:attributeGroup ref="ag"/>
                 <xs:attribute name="keep"/>
                 <xs:attributeGroup ref="other"/>
               </xs:attributeGroup>
               <xs:attributeGroup name="mid"><xs:attributeGroup ref="mid"/><xs:attribute name="t"/></xs:attributeGroup>
               <xs:attributeGroup name="tail"><xs:attributeGroup ref="tail"/><xs:attribute name="fresh"/></xs:attributeGroup>"#,
            // Clean restrictions and extensions that report nothing.
            r#"<xs:attributeGroup name="ag">
                 <xs:attribute name="keep" use="required"/>
                 <xs:attributeGroup ref="mid"/>
               </xs:attributeGroup>
               <xs:attributeGroup name="loop"><xs:attributeGroup ref="loop"/><xs:attribute name="l3"/></xs:attributeGroup>"#,
        ];
        for body in redefinitions {
            let main = schema(&format!(
                r#"<xs:redefine schemaLocation="a.xsd">{body}</xs:redefine>"#
            ));
            let mut ctx = ctx_over(&main, &original);
            register_top_level(&mut ctx, 1);
            register_redefinitions(&mut ctx, 0);
            let root = NodeRef::new(ctx.doc(0), ctx.doc(0).document_element_handle().unwrap());
            let redefine = xsd_children(root).next().unwrap();
            assert!(AttributeClosures::of_all_names(&ctx).walks_agree());

            check_one_redefine(&ctx, redefine);
            let shared = mem::take(&mut *ctx.errors.borrow_mut());
            // Closures that do not claim to agree with the walks make the checks walk.
            *ctx.redefine_attribute_closures.borrow_mut() =
                Some(AttributeClosures::new(&ctx, false));
            check_one_redefine(&ctx, redefine);
            let walked = mem::take(&mut *ctx.errors.borrow_mut());

            assert!(
                body.contains("l3") || !walked.is_empty(),
                "each fixture but the last reports something"
            );
            assert_eq!(shared, walked, "{body}");
        }
    }

    /// A redefinition that nests content under a derivation wrapper makes the shared closures
    /// disagree with the walks, so the check walks: it descends through the wrapper and skips the
    /// children that declare no attribute name.
    #[test]
    fn a_wrapped_attribute_group_redefinition_is_checked_by_walking() {
        let original = schema(
            r#"<xs:attributeGroup name="g"><xs:attribute name="a"/><xs:attribute name="b"/></xs:attributeGroup>"#,
        );
        let main = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="g">
                   <xs:annotation/>
                   <xs:attribute name="a"/>
                   <xs:attribute type="xs:int"/>
                   <xs:attributeGroup/>
                   <xs:restriction><xs:attribute name="c"/></xs:restriction>
                   <xs:anyAttribute/>
                 </xs:attributeGroup>
               </xs:redefine>"#,
        );
        let mut ctx = ctx_over(&main, &original);
        register_top_level(&mut ctx, 1);
        register_redefinitions(&mut ctx, 0);
        assert!(!AttributeClosures::of_all_names(&ctx).walks_agree());
        let root = NodeRef::new(ctx.doc(0), ctx.doc(0).document_element_handle().unwrap());
        let redefine = xsd_children(root).next().unwrap();

        check_one_redefine(&ctx, redefine);
        let errors = mem::take(&mut *ctx.errors.borrow_mut());
        assert_eq!(
            errors,
            [r#"redefined attributeGroup "g" introduces attribute "c" absent from the original"#]
        );
    }

    /// Self-referencing redefinitions of a group the original lacks have no original to expand, so
    /// their duplicates come from their own bodies, whether or not they are the registered one.
    #[test]
    fn self_referencing_redefinitions_without_an_original_report_their_own_duplicates() {
        let main = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:attributeGroup name="g"><xs:attributeGroup ref="g"/><xs:attribute name="a"/><xs:attribute name="a"/></xs:attributeGroup>
                 <xs:attributeGroup name="g"><xs:attributeGroup ref="g"/><xs:attribute name="b"/><xs:attribute name="b"/></xs:attributeGroup>
               </xs:redefine>"#,
        );
        let err = errors_over(&main, &schema(""));
        for duplicate in ["a", "b"] {
            assert!(
                err.contains(&format!(
                    r#"redefined attributeGroup "g" declares attribute "{duplicate}" more than once"#
                )),
                "{err}"
            );
        }
    }

    /// The search for a redefined simple type's original follows includes and imports, visits a
    /// document included twice once, and skips a location that did not load.
    #[test]
    fn a_redefined_simple_type_missing_from_every_reachable_document_has_no_original() {
        let main = schema(
            r#"<xs:redefine schemaLocation="orig.xsd">
                 <xs:simpleType name="s"><xs:restriction base="s"/></xs:simpleType>
               </xs:redefine>"#,
        );
        let original = schema(
            r#"<xs:include schemaLocation="a.xsd"/>
               <xs:include schemaLocation="a.xsd"/>
               <xs:include schemaLocation="missing.xsd"/>
               <xs:import namespace="urn:i" schemaLocation="i.xsd"/>"#,
        );
        let entries = [
            ("orig.xsd", original),
            (
                "a.xsd",
                schema(
                    r#"<xs:simpleType name="other"><xs:restriction base="xs:string"/></xs:simpleType>"#,
                ),
            ),
            (
                "i.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:i"/>"#
                    .to_string(),
            ),
        ];
        let err = compile(&main, &table(&entries)).err().unwrap_or_default();
        assert!(
            err.contains(
                r#"xs:redefine redefines xs:simpleType "s" which the redefined schema does not define"#
            ),
            "{err}"
        );
    }

    #[test]
    fn attribute_type_collection_stops_once_resources_are_exhausted() {
        let main = schema(
            r#"<xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup>"#,
        );
        let ctx = ctx_over(&main, &schema(""));
        let root = NodeRef::new(ctx.doc(0), ctx.doc(0).document_element_handle().unwrap());
        let group = xsd_children(root).next().unwrap();
        let mut types = BTreeMap::new();
        collect_attribute_types(group, &ctx, &mut types, &mut BTreeSet::new());
        assert_eq!(types.get("a").map(String::as_str), Some("xs:int"));

        ctx.depth_exhausted.set(true);
        types.clear();
        collect_attribute_types(group, &ctx, &mut types, &mut BTreeSet::new());
        assert!(types.is_empty());
    }

    /// A self-referencing *model group* redefinition extends the original, so a choice branch it
    /// adds may not repeat one of the original's.
    #[test]
    fn a_self_referencing_group_redefinition_may_not_repeat_a_choice_branch() {
        let a = schema(
            r#"<xs:group name="g"><xs:choice><xs:element name="x" type="xs:string"/></xs:choice></xs:group>"#,
        );
        let duplicate = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:choice><xs:group ref="g"/><xs:element name="x" type="xs:string"/></xs:choice></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&duplicate, &a);
        assert!(
            err.contains(
                r#"redefined group "g" adds element "x" already present in the original (duplicate element in a redefine)"#
            ),
            "{err}"
        );

        let fresh = schema(
            r#"<xs:redefine schemaLocation="a.xsd">
                 <xs:group name="g"><xs:choice><xs:group ref="g"/><xs:element name="y" type="xs:string"/></xs:choice></xs:group>
               </xs:redefine>"#,
        );
        let err = errors_over(&fresh, &a);
        assert!(!err.contains("duplicate element in a redefine"), "{err}");
    }

    /// A group definition is found whether it is declared directly or inside a redefinition.
    #[test]
    fn a_group_definition_is_found_directly_or_inside_a_redefinition() {
        let direct = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:group name="g"><xs:sequence/></xs:group>"#,
        )))
        .unwrap();
        assert!(find_group_definition(&direct, "g").is_some());
        assert!(find_group_definition(&direct, "missing").is_none());

        let nested = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:redefine schemaLocation="a.xsd"><xs:group name="g"><xs:sequence/></xs:group></xs:redefine>"#,
        )))
        .unwrap();
        assert!(
            find_group_definition(&nested, "g").is_some(),
            "a redefinition re-declares the group"
        );
        assert!(
            find_group_definition(&nested, "other").is_none(),
            "only the same-named group counts"
        );
    }
}
