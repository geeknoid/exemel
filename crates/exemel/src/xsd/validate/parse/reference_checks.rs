//! Annotation placement and namespace-aware component-reference checks.

use super::*;

/// At most one `xs:annotation`, and it must be the first child, for every schema component that
/// has an `(annotation?, ...)` content model — i.e. everything except `xs:schema` / `xs:redefine`
/// / `xs:override` (which allow interspersed annotations) and annotation content itself (XSTS
/// `ComplexType_w3c/ctB002,ctB004`).
pub(super) fn check_annotation_placement(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    if matches!(
        local,
        "schema" | "redefine" | "override" | "annotation" | "appinfo" | "documentation"
    ) {
        return;
    }
    let mut annotations = 0usize;
    let mut not_first = false;
    for (i, c) in xsd_children(node).enumerate() {
        if c.local_name() == Some("annotation") {
            annotations += 1;
            if i != 0 {
                not_first = true;
            }
        }
    }
    if annotations > 1 {
        ctx.error(format!("xs:{local} may have at most one xs:annotation"));
    }
    if not_first {
        ctx.error(format!(
            "xs:annotation must be the first child of xs:{local}"
        ));
    }
}

/// A type reference (`type`/`base`/`itemType`/`memberTypes`) whose prefix resolves to the XSD
/// namespace must name a real built-in type — the XSD namespace defines no user types, so an
/// unknown local name there is a schema error (XSTS `ComplexType_w3c/ctD003`). Only XSD-namespace
/// references are checked, since exemel's component tables are namespace-naive and a user type in
/// an unresolved imported namespace must not be second-guessed.
pub(super) fn check_xsd_namespace_type_refs(node: SchemaRef<'_>, ctx: &Ctx) {
    let check = |value: &str, ctx: &Ctx| {
        if let Some((prefix, local)) = value.split_once(':')
            && node.namespace_for_prefix(Some(prefix)) == Some(XSD_NS)
            && matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
            && !matches!(local, "anyType" | "anyAtomicType")
            && !ctx.complex_types.contains_key(local)
            && !ctx.simple_types.contains_key(local)
        {
            ctx.error(format!("{value:?} is not a built-in XSD type"));
        }
    };
    for name in ["type", "base", "itemType"] {
        if let Some(v) = attr(node, name) {
            check(&v, ctx);
        }
    }
    if let Some(v) = attr(node, "memberTypes") {
        for token in v.split_whitespace() {
            check(token, ctx);
        }
    }
}

/// Namespace-aware reference resolution: a `type`/`base`/`itemType`/`memberTypes`/`ref`/
/// `substitutionGroup` `QName` whose expanded namespace is neither the XSD namespace (built-ins) nor
/// the schema's target namespace cannot resolve to a loaded component (XSTS `suntest/xsd013`,`xsd015`,
/// `xsd018`; `Additional_w3c/addB009`). Only meaningful for import-free schemas, where every user
/// component lives in the target namespace.
fn check_reference_namespaces(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    let doc = node.document();
    // When an import omits its `namespace` (importing an unknowable namespace), the imported-set is
    // incomplete, so the namespace-declaredness check cannot run soundly (XSTS Wildcards_w3c/wildZ013).
    if ctx.namespaceless_import {
        return;
    }
    // Only apply to a document that itself declares the target namespace: a chameleon include (no or
    // different targetNamespace) has its own namespace context whose unprefixed refs adopt the
    // including namespace, which this per-document view cannot reproduce (XSTS Schema_w3c/schB1,
    // ComplexType_w3c/ctE018).
    let doc_tns = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .and_then(|r| attr(r, "targetNamespace"));
    if doc_tns.as_deref() != ctx.target_ns.as_deref() {
        return;
    }
    // Imports are not transitive: a reference is valid only against the namespaces THIS document
    // directly imports, not those imported by other loaded documents (XSD src-resolve; XSTS
    // Schema_w3c/schZ004, schZ005, schG9). Collect this document's own import namespaces, but only
    // once a reference outside the XSD and target namespaces needs them.
    let imports: OnceCell<BTreeSet<CompactString>> = OnceCell::new();
    let doc_imports = || {
        imports.get_or_init(|| {
            doc.root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node)
                .into_iter()
                .flat_map(|r| xsd_children(r).filter(|&c| is_xsd(c, "import")))
                .filter_map(|c| attr(c, "namespace"))
                .collect()
        })
    };
    let wrong_ns = |qname: &str| {
        let qname = qname.trim();
        // Built-ins and the ur-types live in the XSD namespace and are resolved separately — but a
        // built-in *local name* carried by a non-XSD prefix (e.g. the obsolete `XMLSchema-datatypes`
        // namespace) is NOT the built-in and must be checked as an ordinary reference (XSTS
        // unitsLength/d3_1si01).
        if !matches!(BuiltIn::resolve(qname), BuiltIn::Unsupported)
            || matches!(
                local_ref(qname),
                "anyType" | "anyAtomicType" | "anySimpleType"
            )
        {
            let prefix = qname.split_once(':').map(|(p, _)| p);
            if prefix.is_none() || node.namespace_for_prefix(prefix) == Some(XSD_NS) {
                return false;
            }
        }
        let prefix = qname.split_once(':').map(|(p, _)| p);
        let ns = node.namespace_for_prefix(prefix);
        // Allowed: the target namespace, or a namespace this document directly imports.
        ns != ctx.target_ns.as_deref() && !ns.is_some_and(|n| doc_imports().contains(n))
    };
    for name in ["type", "base", "itemType"] {
        if let Some(v) = attr(node, name)
            && wrong_ns(&v)
        {
            ctx.error(format!(
                "'{name}' {v:?} refers to a component in an undeclared namespace"
            ));
        }
    }
    for name in ["memberTypes", "substitutionGroup"] {
        if let Some(v) = attr(node, name) {
            for token in v.split_whitespace() {
                if wrong_ns(token) {
                    ctx.error(format!(
                        "'{name}' {token:?} refers to a component in an undeclared namespace"
                    ));
                }
            }
        }
    }
    if matches!(local, "element" | "attribute" | "group" | "attributeGroup")
        && let Some(v) = attr(node, "ref")
        && wrong_ns(&v)
        && !(local == "attribute" && is_builtin_attribute_ref(node, &v))
    {
        ctx.error(format!(
            "'ref' {v:?} refers to a component in an undeclared namespace"
        ));
    }
}

/// Whether an `xs:attribute ref` names a ·built-in· predeclared attribute that is always available
/// without an explicit declaration or import: the four XSI attributes (`xsi:type`/`nil`/
/// `schemaLocation`/`noNamespaceSchemaLocation`, XSD §3.2.7) or the four XML-namespace attributes
/// (`xml:lang`/`space`/`base`/`id`, defined by the standard `xml.xsd`) (XSTS `Complex/complex003`,
/// `Additional_w3c/addC001`, `Wildcards_w3c/wildZ013c`).
pub(super) fn is_builtin_attribute_ref(node: SchemaRef<'_>, qname: &str) -> bool {
    let qname = qname.trim();
    let prefix = qname.split_once(':').map(|(p, _)| p);
    match node.namespace_for_prefix(prefix) {
        Some(XSI_NS) => matches!(
            local_ref(qname),
            "type" | "nil" | "schemaLocation" | "noNamespaceSchemaLocation"
        ),
        Some(XML_NS_URI) => matches!(local_ref(qname), "lang" | "space" | "base" | "id"),
        _ => false,
    }
}

/// Whether any `xs:import` across the loaded documents omits its `namespace` attribute (making the
/// imported-namespace set incomplete, which disables the namespace-declaredness check).
pub(super) fn any_namespaceless_import(docs: &[OwnedDocument]) -> bool {
    docs.iter().map(Box::as_ref).any(|d| {
        d.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .is_some_and(|r| {
                xsd_children(r)
                    .filter(|&c| is_xsd(c, "import"))
                    .any(|c| attr(c, "namespace").is_none())
            })
    })
}

/// Whether a type reference written at `at` resolves by expanded name to a defined complex/simple
/// type or to a built-in in the XSD namespace (XSD src-resolve).
pub(super) fn type_exists(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> bool {
    let key = type_reference_key(ctx, at, qname.trim());
    if ctx.complex_types_ns.contains_key(&key) || ctx.simple_types_ns.contains_key(&key) {
        return true;
    }
    let local = key_local(&key);
    key_ns(&key) == Some(XSD_NS)
        && (!matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
            || matches!(local, "anyType" | "anyAtomicType"))
}

/// Whether an attribute `ref` written at `at` names a global attribute declaration by expanded
/// name (XSD src-resolve).
fn attribute_exists(ctx: &Ctx, at: SchemaRef<'_>, qname: &str) -> bool {
    ctx.attributes_ns
        .contains_key(&component_reference_key(ctx, at, qname))
}

/// Whether the exact `check_upa` UPA check can be trusted as a standalone schema-verdict gate for
/// this schema: it is sound on plain element/wildcard content models with occurrence ranges and is
/// substitution-group-aware (abstract-member exclusion in 1.0, element-over-wildcard priority in
/// 1.1), but its redefine content merging still over-rejects, so it is restricted to schemas free
/// of `redefine`/`override`.
pub(super) fn schema_upa_check_is_sound(ctx: &Ctx) -> bool {
    ctx.docs.iter().map(Box::as_ref).all(|doc| {
        doc.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .is_none_or(|root| {
                !xsd_children(root).any(|c| matches!(c.local_name(), Some("redefine" | "override")))
            })
    })
}

/// Reference-existence: every `type`/`base`/`itemType`/`memberTypes`/`ref`/`substitutionGroup`
/// must resolve by expanded name to a component that was loaded. A reference into a namespace
/// whose components this compile cannot fully see is skipped to avoid false positives (XSTS
/// `ComplexType_w3c`, `ElemDecl`, `Group_w3c`, `AttributeGroup_w3c`).
pub(super) fn check_reference_existence(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    // The namespace-declaredness of a QName reference is checkable even with imports present (the
    // ref's namespace must be the target, an imported namespace, or the XSD namespace).
    check_reference_namespaces(node, ctx, local);
    // Each reference is judged individually against the namespaces we actually loaded, rather than
    // the whole check being switched off by the presence of any `<xs:import>` anywhere.
    let missing_type = |v: &str| ctx.ref_is_knowable(node, v) && !type_exists(ctx, node, v);
    if let Some(v) = attr(node, "type")
        && missing_type(&v)
    {
        ctx.error(format!("type {v:?} is not defined"));
    }
    if matches!(local, "extension" | "restriction")
        && let Some(v) = attr(node, "base")
        && missing_type(&v)
    {
        ctx.error(format!("base type {v:?} is not defined"));
    }
    if local == "list"
        && let Some(v) = attr(node, "itemType")
        && missing_type(&v)
    {
        ctx.error(format!("itemType {v:?} is not defined"));
    }
    if local == "union"
        && let Some(v) = attr(node, "memberTypes")
    {
        for token in v.split_whitespace() {
            if missing_type(token) {
                ctx.error(format!("member type {token:?} is not defined"));
            }
        }
    }
    // Component references by kind.
    if let Some(v) = attr(node, "ref") {
        let (defined, kind) = match local {
            "element" => (
                resolve_element_loc(ctx, node, v.trim()).is_some(),
                "element",
            ),
            "attribute" => {
                if is_builtin_attribute_ref(node, &v) {
                    return;
                }
                (attribute_exists(ctx, node, &v), "attribute")
            }
            "group" => (group_loc(ctx, node, &v).is_some(), "group"),
            "attributeGroup" => (
                ctx.attribute_groups
                    .contains_key(&component_reference_key(ctx, node, &v)),
                "attributeGroup",
            ),
            _ => return,
        };
        if !defined && ctx.ref_is_knowable(node, v.trim()) {
            ctx.error(format!("referenced {kind} {v:?} is not defined"));
        }
    } else if local == "element"
        && let Some(v) = attr(node, "substitutionGroup")
    {
        for token in v.split_whitespace() {
            // Resolve the head by *expanded* name: two namespaces may each declare a `e`, and a
            // local-name lookup would compare the member against the wrong head's type.
            let Some((hidx, hnode)) = resolve_element_loc(ctx, node, token) else {
                if ctx.ref_is_knowable(node, token) {
                    ctx.error(format!("substitutionGroup head {token:?} is not defined"));
                }
                continue;
            };
            check_substitution_group_member(node, ctx, NodeRef::new(ctx.doc(hidx), hnode));
        }
    }
}

/// Substitution Group OK checks for one member element `node` against a head element (`hidx`,
/// `hnode`): the member's type must derive from the head's, and must not reach it through a
/// derivation method the head element's `final` blocks (XSD Substitution Group OK; XSTS
/// ElemDecl/substGroupExclusions, `Element_w3c`/elemS001).
fn check_substitution_group_member(node: SchemaRef<'_>, ctx: &Ctx, head: SchemaRef<'_>) {
    let doc = node.document();
    // A member's type must be validly derived from the head's type. Only decidable when both carry
    // an explicit named type (XSTS Additional_w3c/addB141). The simple ur-types xs:anySimpleType /
    // xs:anyAtomicType admit only *simple* types; a complex member type never derives from them, so
    // it is an invalid substitution even though the ur-type otherwise stays lenient (XSTS
    // SimpleType_w3c/stZ047, stZ048).
    let head_type_attr = attr(head, "type");
    let head_type_key = head_type_attr
        .as_deref()
        .map(|ht| type_reference_key(ctx, head, ht));
    if let Some(member_type) = attr(node, "type")
        && let Some(head_type) = head_type_attr.as_deref()
        && let Some(head_key) = head_type_key.as_deref()
    {
        let member_key = type_reference_key(ctx, node, &member_type);
        let member_is_complex = ctx.complex_types_ns.contains_key(&member_key)
            || (ctx.complex_types_ns.is_empty()
                && ctx.complex_types.contains_key(local_ref(&member_type)));
        let head_is_simple_ur = key_ns(head_key) == Some(XSD_NS)
            && matches!(key_local(head_key), "anySimpleType" | "anyAtomicType");
        // Under XSD 1.1 any complex member type is an invalid substitution for a simple-ur-type head
        // (stZ047, stZ055). Under XSD 1.0 a complex member with *simple content* is still valid
        // (its underlying simple type derives from the ur-type), so only a complex member with
        // element/mixed content is invalid there (stZ048 invalid in both; stZ047/stZ055 valid in 1.0).
        let complex_member_invalid = head_is_simple_ur
            && member_is_complex
            && (ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
                || !complex_type_has_simple_content(ctx, &member_key));
        let knowable =
            ctx.ref_is_knowable(node, &member_type) && ctx.ref_is_knowable(head, head_type);
        if complex_member_invalid
            || (knowable && type_provably_not_derived(&member_key, head_key, ctx))
        {
            ctx.error(format!(
                "substitution-group member type {member_type:?} is not derived from head type {head_type:?}"
            ));
        }
    }
    if let Some(inline) = xsd_children(node).find(|&c| is_xsd(c, "simpleType"))
        && let Some(head_type) = head_type_attr.as_deref()
        && let Some(head_key) = head_type_key.as_deref()
    {
        let effective = unwrap_inline_simple_restriction(inline);
        if let Some(restriction) = xsd_children(effective).find(|&c| is_xsd(c, "restriction"))
            && let Some(base) = attr(restriction, "base")
            && ctx.ref_is_knowable(restriction, &base)
            && ctx.ref_is_knowable(head, head_type)
            && type_provably_not_derived(
                &type_reference_key(ctx, restriction, &base),
                head_key,
                ctx,
            )
        {
            ctx.error(format!(
                "substitution-group member's inline simple type is not derived from head type {head_type:?}"
            ));
        }
    }
    let Some(head_key) = head_type_key else {
        return;
    };
    let final_ = attr(head, "final").or_else(|| {
        head.document()
            .root()
            .child_elements()
            .next()
            .and_then(|root| attr(root.as_node(), "finalDefault"))
    });
    let blocks = |m: &str| {
        final_
            .as_deref()
            .is_some_and(|f| f == "#all" || f.split_whitespace().any(|t| t == m))
    };
    let (block_ext, block_restr) = (blocks("extension"), blocks("restriction"));
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When both final bits are false the remaining bounded, uncharged ancestry scan cannot satisfy either blocked-method branch or emit a diagnostic")]
    !(block_ext || block_restr) {
        return;
    }
    let start = xsd_children(node)
        .find(|&c| c.local_name() == Some("complexType"))
        .map(|ct| (doc, ct))
        .or_else(|| {
            let mt = attr(node, "type")?;
            let mt_key = type_reference_key(ctx, node, &mt);
            let &(idx, n) = ctx.complex_types_ns.get(&mt_key).or_else(|| {
                ctx.complex_types_ns
                    .is_empty()
                    .then(|| ctx.complex_types.get(local_ref(&mt)))
                    .flatten()
            })?;
            Some((ctx.doc(idx), NodeRef::new(ctx.doc(idx), n)))
        });
    if let Some((_sdoc, snode)) = start
        && let Some((used_ext, used_restr)) = complex_chain_methods_to(snode, &head_key, ctx)
        && ((used_ext && block_ext) || (used_restr && block_restr))
    {
        ctx.error(
            "substitution-group member uses a derivation method blocked by the head's 'final'"
                .to_string(),
        );
    }
    // Simple types derive only by restriction; a named or inline member simple type whose
    // restriction chain reaches the head's (simple) type is blocked by final="restriction"
    // (XSTS Element_w3c/elemS001).
    if block_restr && simple_member_restricts_head(node, ctx, &head_key) {
        ctx.error(
            "substitution-group member uses a derivation method blocked by the head's 'final'"
                .to_string(),
        );
    }
}

fn simple_member_restricts_head(node: SchemaRef<'_>, ctx: &Ctx, head_key: &str) -> bool {
    if let Some(member_type) = attr(node, "type") {
        let member_key = type_reference_key(ctx, node, &member_type);
        simple_restriction_reaches(ctx, &member_key, head_key, &mut BTreeSet::new())
    } else if let Some(inline) = xsd_children(node).find(|&child| is_xsd(child, "simpleType")) {
        let effective = unwrap_inline_simple_restriction(inline);
        xsd_children(effective)
            .find(|&child| is_xsd(child, "restriction"))
            .and_then(|restriction| {
                attr(restriction, "base").map(|base| type_reference_key(ctx, restriction, &base))
            })
            .is_some_and(|base| {
                base == head_key
                    || simple_restriction_reaches(ctx, &base, head_key, &mut BTreeSet::new())
            })
    } else {
        false
    }
}

/// The `type`/`base`/`ref`/`itemType`/`refer` attributes are single `QName`s, and
/// `substitutionGroup`/`memberTypes` are `QName` lists; a value that is not a lexical `QName` is a
/// schema error (XSTS `Attribute_w3c/attD005`, `Element_w3c`, `SimpleType_w3c`).
pub(super) fn check_qname_valued_attributes(node: SchemaRef<'_>, ctx: &Ctx) {
    // The prefix of a QName must be bound to an in-scope namespace (the `xml` prefix is implicitly
    // bound) (XSD; XSTS SimpleType_w3c/stC004, stD009).
    let check_prefix = |token: &str, name: &str| {
        if let Some((prefix, _)) = token.split_once(':')
            && !prefix.is_empty()
            && prefix !=
                // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "The earlier nonempty-prefix guard excludes empty prefixes, and the reserved XML prefix always resolves to its implicit namespace, so removing its shortcut adds no diagnostic")]
                "xml"
            && node.namespace_for_prefix(Some(prefix)).is_none()
        {
            ctx.error(format!(
                "'{name}' uses undeclared namespace prefix {prefix:?}"
            ));
        }
    };
    for name in ["type", "base", "ref", "itemType", "refer"] {
        if let Some(v) = attr(node, name) {
            if BuiltIn::QName.validate_lexical(&v).is_err() {
                ctx.error(format!("'{name}' value {v:?} is not a valid QName"));
            } else {
                check_prefix(v.trim(), name);
            }
        }
    }
    for name in ["substitutionGroup", "memberTypes"] {
        if let Some(v) = attr(node, name) {
            for token in v.split_whitespace() {
                if BuiltIn::QName.validate_lexical(token).is_err() {
                    ctx.error(format!("'{name}' value {token:?} is not a valid QName"));
                } else {
                    check_prefix(token, name);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::assertions_on_result_states, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_reference_namespace_lists_keep_order_and_builtin_attribute_exemptions_are_kind_specific()
     {
        use super::super::test_support::empty_ctx;
        fn context(xml: &str) -> Ctx {
            empty_ctx(vec![
                Document::parse(StringEventReader::from_str(xml)).unwrap(),
            ])
        }
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:external"><xs:element ref="xml:lang"/><xs:attribute ref="p:a"/></xs:schema>"#,
        );
        for node in ctx
            .doc(0)
            .root()
            .descendants()
            .filter(|node| matches!(node.local_name(), Some("element" | "attribute")))
        {
            check_reference_namespaces(node, &ctx, node.local_name().unwrap());
        }
        assert_eq!(ctx.errors.borrow().len(), 2);
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:external"><xs:union memberTypes="p:A" substitutionGroup="p:B"/></xs:schema>"#,
        );
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "union"))
            .unwrap();
        check_reference_namespaces(node, &ctx, "union");
        assert_eq!(ctx.errors.borrow().len(), 2);
        assert!(ctx.errors.borrow()[0].starts_with("'memberTypes'"));
        assert!(ctx.errors.borrow()[1].starts_with("'substitutionGroup'"));
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_qname_attributes_keep_every_single_and_list_diagnostic_in_order() {
        use super::super::test_support::empty_ctx;
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element type="xyzzy:A" base="p:B" ref="p:C" itemType="p:D" refer="p:E" substitutionGroup="p:F" memberTypes="p:G"/></xs:schema>"#;
        let ctx = empty_ctx(vec![
            Document::parse(StringEventReader::from_str(xml)).unwrap(),
        ]);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element"))
            .unwrap();
        check_qname_valued_attributes(node, &ctx);
        let errors = ctx.errors.borrow();
        let order = [
            "type",
            "base",
            "ref",
            "itemType",
            "refer",
            "substitutionGroup",
            "memberTypes",
        ];
        assert_eq!(errors.len(), order.len());
        for (error, name) in errors.iter().zip(order) {
            assert!(error.starts_with(&format!("'{name}'")), "{errors:?}");
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_substitution_final_checks_keep_method_truth_table_and_absent_member_type() {
        use super::super::test_support::empty_ctx;
        for final_ in ["extension", "restriction"] {
            for method in ["extension", "restriction"] {
                let xml = format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Base"/><xs:complexType name="Member"><xs:complexContent><xs:{method} base="Base"/></xs:complexContent></xs:complexType><xs:element name="h" type="Base" final="{final_}"/><xs:element name="m" type="Member"/></xs:schema>"#
                );
                let mut ctx = empty_ctx(vec![
                    Document::parse(StringEventReader::from_str(&xml)).unwrap(),
                ]);
                register_top_level(&mut ctx, 0);
                let head = ctx
                    .doc(0)
                    .root()
                    .descendants()
                    .find(|&node| {
                        is_xsd(node, "element") && attr(node, "name").as_deref() == Some("h")
                    })
                    .unwrap();
                let member = ctx
                    .doc(0)
                    .root()
                    .descendants()
                    .find(|&node| {
                        is_xsd(node, "element") && attr(node, "name").as_deref() == Some("m")
                    })
                    .unwrap();
                check_substitution_group_member(member, &ctx, head);
                assert_eq!(
                    ctx.errors.borrow().len(),
                    usize::from(final_ == method),
                    "{final_}/{method}: {:?}",
                    ctx.errors.borrow()
                );
            }
        }
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="h" type="Base" final="extension"/><xs:element name="m"/></xs:schema>"#;
        let ctx = empty_ctx(vec![
            Document::parse(StringEventReader::from_str(xml)).unwrap(),
        ]);
        let head = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element") && attr(node, "name").as_deref() == Some("h"))
            .unwrap();
        let member = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "element") && attr(node, "name").as_deref() == Some("m"))
            .unwrap();
        check_substitution_group_member(member, &ctx, head);
        assert!(ctx.errors.borrow().is_empty());
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    /// A schema in `urn:m` with `o` bound to a namespace it neither targets nor imports.
    fn foreign_ref_schema(body: &str) -> String {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other" targetNamespace="urn:m">{body}</xs:schema>"#
        )
    }

    fn errors(src: &str) -> String {
        compile(src, &no_resolve).err().unwrap_or_default()
    }

    #[test]
    fn mutation_substitution_diagnostics_keep_all_heads_and_final_tokens() {
        let types = r#"<xs:complexType name="B"/><xs:complexType name="D"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>"#;
        for (final_, blocked) in [
            ("#all", true),
            ("extension restriction", true),
            ("restriction", false),
        ] {
            let body = format!(
                r#"{types}<xs:element name="head" type="B" final="{final_}"/><xs:element name="member" type="D" substitutionGroup="head"/>"#
            );
            let messages = errors(&schema(&body));
            assert_eq!(
                messages.contains("uses a derivation method blocked by the head's 'final'"),
                blocked,
                "{messages}"
            );
            if !blocked {
                assert!(messages.is_empty(), "{messages}");
            }
        }
        let messages = errors(&schema(&format!(
            r#"{types}<xs:element name="head" type="B" final="extension"/><xs:element name="member" type="D" substitutionGroup="missing head"/>"#
        )));
        assert!(
            messages.contains(r#"substitutionGroup head "missing" is not defined"#),
            "{messages}"
        );
        assert!(
            messages.contains("uses a derivation method blocked by the head's 'final'"),
            "{messages}"
        );
    }

    #[test]
    fn mutation_reference_namespace_checks_distinguish_lexical_and_prefixed_builtins() {
        for (ty, foreign) in [
            ("o:string", true),
            ("o:anyType", true),
            ("Widget", true),
            ("string", false),
            ("xs:string", false),
        ] {
            let messages = errors(&foreign_ref_schema(&format!(
                r#"<xs:element name="e" type="{ty}"/>"#
            )));
            assert_eq!(
                messages.contains("undeclared namespace"),
                foreign,
                "{ty}: {messages}"
            );
            if !foreign {
                assert!(messages.is_empty(), "{messages}");
            }
        }
        let known = errors(&schema(
            r#"<xs:complexType name="T"><xs:sequence><xs:element ref="missing"/></xs:sequence></xs:complexType>"#,
        ));
        assert!(
            known.contains(r#"referenced element "missing" is not defined"#),
            "{known}"
        );
        let unavailable = errors(&foreign_ref_schema(
            r#"<xs:import namespace="urn:other"/><xs:complexType name="T"><xs:sequence><xs:element ref="o:missing"/></xs:sequence></xs:complexType>"#,
        ));
        assert!(!unavailable.contains("referenced element"), "{unavailable}");
    }

    /// A component whose content model is `(annotation?, …)` may carry one annotation, first; a
    /// second one is reported, and so is one that is not first.
    #[test]
    fn a_component_may_carry_at_most_one_leading_annotation() {
        let two = schema(
            r#"<xs:complexType name="T">
                 <xs:annotation/>
                 <xs:annotation/>
                 <xs:sequence/>
               </xs:complexType>"#,
        );
        let err = errors(&two);
        assert!(
            err.contains("xs:complexType may have at most one xs:annotation"),
            "{err}"
        );

        let late =
            schema(r#"<xs:complexType name="T"><xs:sequence/><xs:annotation/></xs:complexType>"#);
        let err = errors(&late);
        assert!(
            err.contains("xs:annotation must be the first child of xs:complexType"),
            "{err}"
        );
        assert!(
            !err.contains("at most one"),
            "one annotation is one annotation, wherever it sits: {err}"
        );

        let one =
            schema(r#"<xs:complexType name="T"><xs:annotation/><xs:sequence/></xs:complexType>"#);
        assert!(compile(&one, &no_resolve).is_ok());
        // `xs:schema` and the redefinition wrappers allow interspersed annotations.
        let interspersed =
            schema(r#"<xs:annotation/><xs:element name="a" type="xs:string"/><xs:annotation/>"#);
        assert!(compile(&interspersed, &no_resolve).is_ok());
    }

    /// The XSD namespace defines no user types, so a reference into it must name a real built-in —
    /// whichever attribute carries the reference.
    #[test]
    fn a_reference_into_the_xsd_namespace_must_name_a_built_in() {
        for body in [
            r#"<xs:element name="e" type="xs:noSuchThing"/>"#,
            r#"<xs:complexType name="T"><xs:complexContent><xs:extension base="xs:noSuchThing"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>"#,
            r#"<xs:simpleType name="L"><xs:list itemType="xs:noSuchThing"/></xs:simpleType>"#,
            r#"<xs:simpleType name="U"><xs:union memberTypes="xs:string xs:noSuchThing"/></xs:simpleType>"#,
        ] {
            let err = errors(&schema(body));
            assert!(
                err.contains(r#""xs:noSuchThing" is not a built-in XSD type"#),
                "{body}: {err}"
            );
        }

        // An unprefixed name is not in the XSD namespace at all, so it is left to the ordinary
        // reference-existence check.
        let err = errors(&schema(r#"<xs:element name="e" type="noSuchThing"/>"#));
        assert!(!err.contains("is not a built-in XSD type"), "{err}");
    }

    /// A schema that *is* the XSD namespace may declare its own components there, and a reference to
    /// one of them is not a bogus built-in.
    #[test]
    fn a_user_component_declared_in_the_xsd_namespace_is_not_a_bogus_built_in() {
        let src = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="Widget"><xs:sequence/></xs:complexType>
              <xs:simpleType name="Gadget"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:element name="a" type="xs:Widget"/>
              <xs:element name="b" type="xs:Gadget"/>
            </xs:schema>"#;
        let compiled = compile(src, &no_resolve);
        assert!(compiled.is_ok(), "{compiled:?}");
    }

    /// Every `QName`-valued attribute is checked against the namespaces this document may see, and
    /// the diagnostic names the attribute it came from.
    #[test]
    fn each_qname_attribute_is_checked_against_the_declared_namespaces() {
        for (attribute, body) in [
            ("type", r#"<xs:element name="e" type="o:T"/>"#),
            (
                "base",
                r#"<xs:complexType name="C"><xs:complexContent><xs:extension base="o:T"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>"#,
            ),
            (
                "itemType",
                r#"<xs:simpleType name="L"><xs:list itemType="o:T"/></xs:simpleType>"#,
            ),
            (
                "memberTypes",
                r#"<xs:simpleType name="U"><xs:union memberTypes="o:T"/></xs:simpleType>"#,
            ),
            (
                "substitutionGroup",
                r#"<xs:element name="e" substitutionGroup="o:T"/>"#,
            ),
            (
                "ref",
                r#"<xs:group name="G"><xs:sequence><xs:element ref="o:T"/></xs:sequence></xs:group>"#,
            ),
        ] {
            let err = errors(&foreign_ref_schema(body));
            assert!(
                err.contains(&format!(
                    r#"'{attribute}' "o:T" refers to a component in an undeclared namespace"#
                )),
                "{attribute}: {err}"
            );
        }
    }

    /// A `QName`-valued attribute must hold a lexical `QName`, and the diagnostic names which one.
    #[test]
    fn each_qname_attribute_rejects_a_value_that_is_not_a_qname() {
        for (attribute, body) in [
            ("type", r#"<xs:element name="e" type="not a qname"/>"#),
            (
                "base",
                r#"<xs:complexType name="C"><xs:complexContent><xs:extension base="1bad"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>"#,
            ),
            (
                "ref",
                r#"<xs:group name="G"><xs:sequence><xs:element ref="1bad"/></xs:sequence></xs:group>"#,
            ),
            (
                "itemType",
                r#"<xs:simpleType name="L"><xs:list itemType="1bad"/></xs:simpleType>"#,
            ),
            (
                "refer",
                r#"<xs:element name="e"><xs:keyref name="k" refer="1bad"><xs:selector xpath="i"/><xs:field xpath="@a"/></xs:keyref></xs:element>"#,
            ),
        ] {
            let err = errors(&schema(body));
            assert!(
                err.contains(&format!("'{attribute}' value "))
                    && err.contains("is not a valid QName"),
                "{attribute}: {err}"
            );
        }

        assert!(
            compile(
                &schema(r#"<xs:element name="e" type="xs:string"/>"#),
                &no_resolve
            )
            .is_ok(),
            "a well-formed QName is accepted"
        );
    }

    #[test]
    fn substitution_group_type_and_final_checks_cover_local_tables_ur_types_imports_and_simple_restrictions()
     {
        use super::super::test_support::empty_ctx;
        let parse_doc = |xml: &str| {
            Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .expect("schema parses")
        };

        // 1. Local fallback (complex_types_ns empty vs non-empty) for member_is_complex.
        let src = schema(
            r#"<xs:complexType name="M"><xs:sequence/></xs:complexType>
               <xs:element name="head" type="xs:anySimpleType"/>
               <xs:element name="member" type="M" substitutionGroup="head"/>"#,
        );
        let doc = parse_doc(&src);
        let mut ctx = empty_ctx(vec![doc]);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd11);
        let (m_h, head_h, mem_h) = {
            let root = ctx
                .doc(0)
                .root()
                .child_elements()
                .next()
                .expect("schema root")
                .as_node();
            let elems: Vec<_> = xsd_children(root).map(NodeRef::handle).collect();
            (elems[0], elems[1], elems[2])
        };
        ctx.elements.insert("head".into(), (0, head_h));
        ctx.complex_types.insert("M".into(), (0, m_h));
        check_substitution_group_member(
            NodeRef::new(ctx.doc(0), mem_h),
            &ctx,
            NodeRef::new(ctx.doc(0), head_h),
        );
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|e| e.contains("not derived")),
            "{:?}",
            ctx.errors.borrow()
        );

        let doc2 = parse_doc(&src);
        let mut ctx2 = empty_ctx(vec![doc2]);
        ctx2.options = ctx2.options.with_version(crate::xsd::SchemaVersion::Xsd11);
        let (m_h2, head_h2, mem_h2) = {
            let root = ctx2
                .doc(0)
                .root()
                .child_elements()
                .next()
                .expect("schema root")
                .as_node();
            let elems: Vec<_> = xsd_children(root).map(NodeRef::handle).collect();
            (elems[0], elems[1], elems[2])
        };
        ctx2.elements.insert("head".into(), (0, head_h2));
        ctx2.complex_types.insert("M".into(), (0, m_h2));
        ctx2.complex_types_ns
            .insert(expanded_key(Some("urn:other"), "Other"), (0, m_h2));
        check_substitution_group_member(
            NodeRef::new(ctx2.doc(0), mem_h2),
            &ctx2,
            NodeRef::new(ctx2.doc(0), head_h2),
        );
        assert!(
            ctx2.errors.borrow().is_empty(),
            "non-empty complex_types_ns disables local fallback: {:?}",
            ctx2.errors.borrow()
        );
    }

    #[test]
    fn substitution_group_ur_types_imports_and_final_simple_restrictions() {
        // 2. Non-XSD anySimpleType and XSD anyType heads admit complex members.
        let user_any_simple = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t">
          <xs:complexType name="anySimpleType"><xs:sequence/></xs:complexType>
          <xs:complexType name="Sub"><xs:complexContent><xs:extension base="t:anySimpleType"/></xs:complexContent></xs:complexType>
          <xs:element name="head" type="t:anySimpleType"/>
          <xs:element name="mem" type="t:Sub" substitutionGroup="t:head"/>
        </xs:schema>"#;
        assert!(compile(user_any_simple, &no_resolve).is_ok());

        let any_type_head = schema(
            r#"<xs:complexType name="M"><xs:sequence/></xs:complexType>
               <xs:element name="head" type="xs:anyType"/>
               <xs:element name="mem" type="M" substitutionGroup="head"/>"#,
        );
        assert!(compile(&any_type_head, &no_resolve).is_ok());

        // 3. Unknowable imported member or head type must not raise a derivation error, including
        //    when an unprefixed name falls back to a built-in key under a namespaceless `<xs:import/>`
        //    where `ref_is_knowable` is false for that side while `type_provably_not_derived` is true.
        for (head_ty, mem_ty) in [("xs:string", "ext:Unknown"), ("ext:Unknown", "xs:string")] {
            let ext_schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:ext="urn:ext">
                  <xs:import namespace="urn:ext"/>
                  <xs:element name="head" type="{head_ty}"/>
                  <xs:element name="mem" type="{mem_ty}" substitutionGroup="head"/>
                </xs:schema>"#
            );
            let errs = errors(&ext_schema);
            assert!(
                !errs.contains("not derived"),
                "head={head_ty} mem={mem_ty}: {errs}"
            );
        }
        for (head_ty, mem_ty) in [("xs:int", "string"), ("int", "xs:string")] {
            let unknowable_schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:import/>
                  <xs:element name="head" type="{head_ty}"/>
                  <xs:element name="mem" type="{mem_ty}" substitutionGroup="head"/>
                </xs:schema>"#
            );
            let errs = errors(&unknowable_schema);
            assert!(
                !errs.contains("not derived"),
                "namespaceless import head={head_ty} mem={mem_ty}: {errs}"
            );

            let knowable_schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="head" type="{head_ty}"/>
                  <xs:element name="mem" type="{mem_ty}" substitutionGroup="head"/>
                </xs:schema>"#
            );
            let knowable_errs = errors(&knowable_schema);
            assert!(
                knowable_errs.contains("not derived"),
                "without import head={head_ty} mem={mem_ty}: {knowable_errs}"
            );
        }

        // 4. Schema-level finalDefault blocks simple restriction; final="extension" does not;
        //    inline simpleType direct restriction of head type is blocked, unrelated base is not
        //    blocked by final, and typeless member inheriting head type is not blocked.
        let final_default = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" finalDefault="restriction">
          <xs:element name="head" type="xs:string"/>
          <xs:element name="mem" substitutionGroup="head">
            <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
          </xs:element>
        </xs:schema>"#;
        assert!(errors(final_default).contains("blocked by the head's 'final'"));

        let final_ext_only = schema(
            r#"<xs:element name="head" type="xs:string" final="extension"/>
               <xs:element name="mem" substitutionGroup="head">
                 <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
               </xs:element>"#,
        );
        assert!(compile(&final_ext_only, &no_resolve).is_ok());

        let unrelated_inline = schema(
            r#"<xs:element name="head" type="xs:string" final="restriction"/>
               <xs:element name="mem" substitutionGroup="head">
                 <xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType>
               </xs:element>"#,
        );
        let unrelated_errs = errors(&unrelated_inline);
        assert!(
            !unrelated_errs.contains("blocked by the head's 'final'"),
            "{unrelated_errs}"
        );

        let typeless_member = schema(
            r#"<xs:element name="head" type="xs:string" final="restriction"/>
               <xs:element name="mem" substitutionGroup="head"/>"#,
        );
        assert!(compile(&typeless_member, &no_resolve).is_ok());
    }

    /// Each kind of component reference is resolved against its own table, and says which kind it
    /// could not find.
    #[test]
    fn a_dangling_reference_names_the_kind_of_component_it_looked_for() {
        for (kind, body) in [
            (
                "element",
                r#"<xs:group name="G"><xs:sequence><xs:element ref="missing"/></xs:sequence></xs:group>"#,
            ),
            (
                "attribute",
                r#"<xs:complexType name="T"><xs:sequence/><xs:attribute ref="missing"/></xs:complexType>"#,
            ),
            (
                "group",
                r#"<xs:group name="G"><xs:sequence><xs:group ref="missing"/></xs:sequence></xs:group>"#,
            ),
            (
                "attributeGroup",
                r#"<xs:complexType name="T"><xs:sequence/><xs:attributeGroup ref="missing"/></xs:complexType>"#,
            ),
        ] {
            let err = errors(&schema(body));
            assert!(
                err.contains(&format!(r#"referenced {kind} "missing" is not defined"#)),
                "{kind}: {err}"
            );
        }
    }

    /// The standalone UPA gate runs only over schemas with no `redefine`/`override` *anywhere*: one
    /// such wrapper in one document turns it off for the whole set, however many other top-level
    /// components sit beside it.
    #[test]
    fn one_redefine_anywhere_turns_off_the_standalone_upa_gate() {
        let base = schema(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="a" minOccurs="0" type="xs:string"/></xs:sequence></xs:complexType>"#,
        );
        let main = schema(
            r#"<xs:element name="unrelated" type="xs:string"/>
               <xs:redefine schemaLocation="a.xsd">
                 <xs:complexType name="T">
                   <xs:complexContent>
                     <xs:extension base="T">
                       <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
                     </xs:extension>
                   </xs:complexContent>
                 </xs:complexType>
               </xs:redefine>"#,
        );
        let resolver = |loc: &str| (loc == "a.xsd").then(|| base.clone());

        let compiled = compile(&main, &resolver);
        assert!(compiled.is_ok(), "{compiled:?}");
    }

    /// A head's `final` blocks the derivation methods a substitution-group member may use to reach
    /// it — for a complex member and for a simple one.
    #[test]
    fn a_head_final_blocks_the_derivation_methods_its_members_may_use() {
        let complex = schema(
            r#"<xs:complexType name="Head"><xs:sequence/></xs:complexType>
               <xs:complexType name="Member">
                 <xs:complexContent><xs:extension base="Head"><xs:sequence/></xs:extension></xs:complexContent>
               </xs:complexType>
               <xs:element name="head" type="Head" final="extension"/>
               <xs:element name="member" type="Member" substitutionGroup="head"/>"#,
        );
        let err = errors(&complex);
        assert!(
            err.contains(
                "substitution-group member uses a derivation method blocked by the head's 'final'"
            ),
            "{err}"
        );

        let simple = schema(
            r#"<xs:simpleType name="Head"><xs:restriction base="xs:string"/></xs:simpleType>
               <xs:simpleType name="Member"><xs:restriction base="Head"><xs:minLength value="1"/></xs:restriction></xs:simpleType>
               <xs:element name="head" type="Head" final="restriction"/>
               <xs:element name="member" type="Member" substitutionGroup="head"/>"#,
        );
        let err = errors(&simple);
        assert!(
            err.contains(
                "substitution-group member uses a derivation method blocked by the head's 'final'"
            ),
            "{err}"
        );

        let unblocked = schema(
            r#"<xs:simpleType name="Head"><xs:restriction base="xs:string"/></xs:simpleType>
               <xs:simpleType name="Member"><xs:restriction base="Head"><xs:minLength value="1"/></xs:restriction></xs:simpleType>
               <xs:element name="head" type="Head"/>
               <xs:element name="member" type="Member" substitutionGroup="head"/>"#,
        );
        assert!(compile(&unblocked, &no_resolve).is_ok());
    }

    #[test]
    fn substitution_group_skips_derivation_check_when_either_member_or_head_ref_is_unknowable() {
        // A chameleon include with an unprefixed type in a schema that has a namespaceless import
        // gives `ref_is_knowable == false` (None namespace) while `type_reference_key` adopts
        // targetNamespace "urn:t" (knowable), isolating the `knowable` guard on both sides.
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                        xmlns:t="urn:t" targetNamespace="urn:t">
            <xs:import/>
            <xs:include schemaLocation="chameleon.xsd"/>
            <xs:element name="knownHead" type="xs:integer"/>
            <xs:element name="knownMember" type="xs:string" substitutionGroup="t:unknowableHead"/>
        </xs:schema>"#;
        let chameleon = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t">
            <xs:element name="unknowableMember" type="MissingMemberT" substitutionGroup="t:knownHead"/>
            <xs:element name="unknowableHead" type="MissingHeadT"/>
        </xs:schema>"#;
        let resolver = |loc: &str| (loc == "chameleon.xsd").then(|| chameleon.to_string());
        let err = compile(main, &resolver).err().unwrap_or_default();
        assert!(
            !err.contains("not derived from head"),
            "unknowable chameleon member or head type must not report derivation error: {err}"
        );
    }
}
