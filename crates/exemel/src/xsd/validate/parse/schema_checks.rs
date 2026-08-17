//! Schema-representation and component-constraint checks.

use super::*;
use alloc::borrow::Cow;

/// Validate an XSD `nonNegativeInteger` facet value (optional `+`, ASCII digits), returning its
/// numeric value. Facet values are whitespace-collapsed, so surrounding whitespace is ignored.
pub(super) fn parse_nonneg_int(s: &str) -> Option<usize> {
    let t = s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let digits = t.strip_prefix('+').unwrap_or(t);
    if
    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "An empty digit string still fails usize parsing and returns None; nonempty strings retain the same lexical guard.")]
    digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Whether `s` is a lexically valid XSD `nonNegativeInteger` (optional `+`, then ASCII digits).
/// Unlike [`parse_nonneg_int`] this does not require the value to fit in `usize` — XSD integers are
/// unbounded, so a huge (but well-formed) `minOccurs`/facet value is *valid*, just not enforceable.
pub(super) fn is_nonneg_integer_lexical(s: &str) -> bool {
    let t = s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let digits = t.strip_prefix('+').unwrap_or(t);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The `xs:boolean` value of a schema attribute, or `None` if it is absent or not a boolean literal.
pub(super) fn xsd_boolean(value: Option<&str>) -> Option<bool> {
    match value?.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n')) {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Whether `v` is a valid `xs:boolean` lexical value.
fn is_xsd_boolean(v: &str) -> bool {
    xsd_boolean(Some(v)).is_some()
}

/// Whether an XSD boolean-valued attribute is present and true (`"true"` or `"1"`, whitespace
/// tolerated). `mixed`/`abstract`/`nillable`/`form` etc. all accept the `"1"` boolean literal.
pub(super) fn xsd_bool_true(value: Option<&str>) -> bool {
    xsd_boolean(value) == Some(true)
}

/// Whether a `block`/`final`/`blockDefault`/`finalDefault` value is *invalid* for the given set of
/// legal keywords. The value space is `#all` **or** a whitespace-separated list drawn from
/// `allowed`; `#all` is exclusive (it may not be combined with any other keyword). An empty value
/// is valid (it clears the set).
fn derivation_tokens_bad(val: &str, allowed: &[&str]) -> bool {
    let tokens: Vec<&str> = val.split_whitespace().collect();
    if tokens.contains(&"#all") {
        return tokens.len() != 1;
    }
    tokens.iter().any(|t| !allowed.contains(t))
}

/// Validate a single no-namespace attribute's lexical value on an XSD-namespace element (booleans,
/// occurrence counts, `form`/`use`/`processContents`, `id`/`name` `NCName`s and `id` uniqueness,
/// and the `block`/`final`/`*Default` keyword sets). XSD-namespaced attributes are rejected;
/// foreign ones are ignored.
pub(super) fn check_node_attribute_values(
    node: SchemaRef<'_>,
    a: SchemaRef<'_>,
    ctx: &Ctx,
    seen_ids: &mut BTreeSet<String>,
) {
    match a.namespace_uri() {
        // XSD-namespace attributes are not permitted on schema elements (XSTS
        // Notations_w3c/notatE002); truly foreign-namespaced attributes are allowed.
        Some(XSD_NS) => {
            ctx.error(format!(
                "attribute {:?} may not be in the XSD namespace",
                a.local_name().unwrap_or("")
            ));
            return;
        }
        Some(_) => return,
        None => {}
    }
    let name = a.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The caller iterates validated AttributeRef views, so the attribute local name exists.")]
        "",
    );
    let elem_local = node.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The schema walk yields validated ElementRef views, so the element local name exists.")]
        "",
    );
    let value = a.string_value();
    let val = value.as_ref();
    if name == "id" {
        // The `id` attribute has type xs:ID, whose whiteSpace facet is `collapse` (XSTS
        // Open/open038).
        let collapsed = crate::xsd::convert::collapse_whitespace(val);
        if BuiltIn::NcName.validate_lexical(val).is_err() {
            ctx.error(format!("invalid 'id' value {val:?} (must be an NCName)"));
        } else if !seen_ids.insert(collapsed.clone()) {
            ctx.error(format!("duplicate id {collapsed:?}"));
        }
        return;
    }
    let bad = match name {
        "abstract" | "nillable" | "mixed" => !is_xsd_boolean(val),
        "minOccurs" => !is_nonneg_integer_lexical(val),
        "maxOccurs" => val.trim() != "unbounded" && !is_nonneg_integer_lexical(val),
        "form" => !matches!(val.trim(), "qualified" | "unqualified"),
        "use" => !matches!(val.trim(), "optional" | "prohibited" | "required"),
        "processContents" => !matches!(val.trim(), "strict" | "lax" | "skip"),
        // Every `name` attribute in the schema-for-schemas is `xs:NCName`-typed, so an empty or
        // otherwise non-NCName name is a schema error (XSTS Attribute_w3c/attC004,attC005).
        "name" => BuiltIn::NcName.validate_lexical(val).is_err(),
        // Derivation-control attributes carry a `#all` | list-of-keyword value; the legal keyword
        // set depends on the element they sit on.
        "block" => match elem_local {
            "element" => derivation_tokens_bad(val, &["extension", "restriction", "substitution"]),
            "complexType" => derivation_tokens_bad(val, &["extension", "restriction"]),
            _ => false,
        },
        "final" => match elem_local {
            "element" | "complexType" => derivation_tokens_bad(val, &["extension", "restriction"]),
            // `extension` is meaningless for a simpleType `final` but XSTS stZ041 (W3C Bugzilla
            // 4064) treats it as tolerated, so accept it alongside the real derivation keywords.
            "simpleType" => {
                derivation_tokens_bad(val, &["list", "union", "restriction", "extension"])
            }
            _ => false,
        },
        "blockDefault" if elem_local == "schema" => {
            derivation_tokens_bad(val, &["extension", "restriction", "substitution"])
        }
        "finalDefault" if elem_local == "schema" => {
            derivation_tokens_bad(val, &["extension", "restriction", "list", "union"])
        }
        // elementFormDefault/attributeFormDefault take a form value (XSTS Element_w3c/elemH003).
        "elementFormDefault" | "attributeFormDefault" if elem_local == "schema" => {
            !matches!(val.trim(), "qualified" | "unqualified")
        }
        _ => false,
    };
    if bad {
        ctx.error(format!("invalid '{name}' attribute value {val:?}"));
    }
}

/// The names of all `key`/`unique` identity constraints across the schema (empty when the schema
/// The `(effective target namespace, name)` of every `key`/`unique` identity constraint across all
/// loaded documents, for namespace-aware keyref `refer` resolution.
pub(super) fn collect_key_names_ns(ctx: &Ctx) -> BTreeSet<(Option<CompactString>, CompactString)> {
    ctx.ic_index().key_names_ns.clone()
}

/// The namespaces a document imports (`<xs:import namespace="…">`; a no-`namespace` import brings in
/// the absent namespace). Together with the document's own effective target namespace, these are the
/// namespaces whose identity constraints its `keyref`s may reference.
pub(super) fn doc_imported_namespaces(doc: &dyn Navigator) -> BTreeSet<Option<CompactString>> {
    let mut out: BTreeSet<Option<CompactString>> = BTreeSet::new();
    if let Some(root) = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    {
        for c in xsd_children(root).filter(|&c| is_xsd(c, "import")) {
            out.insert(attr(c, "namespace"));
        }
    }
    out
}

/// Top-level component names must be unique within each XSD symbol space (elements, attributes,
/// the shared complex/simple **type** space, groups, attribute groups). Only checked for a
/// self-contained schema and only for direct `xs:schema` children (redefine/override legitimately
/// re-declare) (XSD; XSTS `Element_w3c/elemA006`, `ComplexType_w3c`, `Group_w3c`).
pub(super) fn check_duplicate_top_level_names(ctx: &Ctx) {
    // redefine/override legitimately re-declare components (and circular redefines can load a
    // document twice), so skip the check when any are present.
    let has_redefine_or_override = ctx.docs.iter().map(Box::as_ref).any(|d| {
        d.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .is_some_and(|r| {
                xsd_children(r).any(|c| is_xsd(c, "redefine") || is_xsd(c, "override"))
            })
    });
    if has_redefine_or_override {
        return;
    }
    // The main document (held with no location) can be reached again through a circular reference
    // by its own file name, loading it a second time. Non-main documents are deduplicated by their
    // schemaLocation as they load, so the main is the only one that can appear twice. Skip any later
    // document whose structural signature matches the main's — that is the same document reloaded,
    // not a duplicate — while still flagging two *distinct* imports that define the same component in
    // the same namespace (XSD sch-props-correct; XSTS Schema_w3c/schG6, AttributeGroup_w3c/attgB013).
    let main_signature = ctx
        .docs
        .first()
        .filter(|_| {
            // #[gamma::skip(relational.gt_to_ge, literal.int_decrement, tag = "equivalent", reason = "main_signature is only read inside `if idx > 0`; when docs.len() <= 1, document_signature is pure and unused.")]
            ctx.docs.len() > 1
        })
        .map(|d| document_signature(d.as_ref()));
    let mut elements: BTreeSet<(CompactString, CompactString)> = BTreeSet::new();
    let mut attributes: BTreeSet<(CompactString, CompactString)> = BTreeSet::new();
    let mut types: BTreeSet<(CompactString, CompactString)> = BTreeSet::new();
    let mut groups: BTreeSet<(CompactString, CompactString)> = BTreeSet::new();
    let mut attribute_groups: BTreeSet<(CompactString, CompactString)> = BTreeSet::new();
    for (idx, doc) in ctx.docs.iter().map(Box::as_ref).enumerate() {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        if idx > 0
            && main_signature
                .as_deref()
                .is_some_and(|signature| document_signature_matches(doc, signature))
        {
            continue;
        }
        let tns = ctx.effective_ns(idx).unwrap_or_default();
        for c in xsd_children(root) {
            let Some(name) = attr(c, "name") else {
                continue;
            };
            let (set, kind) = match c.local_name() {
                Some("element") => (&mut elements, "element"),
                Some("attribute") => (&mut attributes, "attribute"),
                Some("complexType" | "simpleType") => (&mut types, "type"),
                Some("group") => (&mut groups, "group"),
                Some("attributeGroup") => (&mut attribute_groups, "attributeGroup"),
                _ => continue,
            };
            if !set.insert((tns.clone(), name.clone())) {
                ctx.error(format!("duplicate top-level {kind} named {name:?}"));
            }
        }
    }
}

/// Validate the *lexical value* of the typed attributes on every XSD-namespace element across all
/// The XML Schema Instance namespace is reserved: a schema may not place an attribute into it —
/// either via a global attribute or by qualifying local attributes — though defining types there is
/// allowed (XSD; XSTS `Attribute_w3c/attKa015`, attKb018a; `Wild/wild041`; attKb018/attKc018 stay
/// valid). This applies to every loaded document, so an imported schema targeting xsi is caught too.
pub(super) fn check_reserved_xsi_namespace(
    ctx: &Ctx,
    target_ns: Option<&str>,
    attribute_form_qualified: bool,
) {
    for idx in 0..ctx.docs.len() {
        let doc = ctx.doc(idx);
        let Some(doc_root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        let doc_target = if idx == 0 {
            target_ns.map(CompactString::from)
        } else {
            attr(doc_root, "targetNamespace")
        };
        if doc_target.as_deref() != Some(XSI_NS) {
            continue;
        }
        let has_global_attribute =
            xsd_children(doc_root).any(|c| c.local_name() == Some("attribute"));
        let form_qualified = if idx == 0 {
            attribute_form_qualified
        } else {
            attr(doc_root, "attributeFormDefault").as_deref() == Some("qualified")
        };
        if has_global_attribute || form_qualified {
            ctx.error(
                "an attribute may not be placed in the XML Schema Instance namespace".to_string(),
            );
        }
    }
}

/// schema documents (an XSD Schema Representation Constraint): booleans (`abstract`/`nillable`/
/// `mixed`), occurrence counts (`minOccurs`/`maxOccurs`), and the `form`/`use`/`processContents`
/// enumerations. A bad value makes [`compile`] reject the schema. Only no-namespace attributes are
/// checked (foreign-namespaced attributes are annotations).
pub(super) fn check_schema_attribute_values(ctx: &Ctx) {
    check_duplicate_top_level_names(ctx);
    // The namespace-qualified key/unique names indexed by expanded key for O(1) document-scoped
    // keyref `refer` visibility checks (XSTS IdentityConstraint_w3c/idC019, idC038).
    let mut key_names_by_expanded: SecureMap<String, Vec<Option<CompactString>>> = SecureMap::new();
    for (kns, kname) in collect_key_names_ns(ctx) {
        let key = expanded_key(kns.as_deref(), &kname);
        key_names_by_expanded.entry(key).or_default().push(kns);
    }
    // Identity-constraint (`key`/`keyref`/`unique`) names must be unique within their target
    // namespace across the *whole* schema, including included documents (XSTS
    // IdentityConstraint_w3c/idA016, sun IdConstrDefs/targetNS00101m2). Keyed by `(ns, name)` so
    // constraints in distinct imported namespaces never collide.
    let mut seen_ic_names: BTreeSet<String> = BTreeSet::new();
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        let doc_ns = attr(root, "targetNamespace").unwrap_or_default();
        let own_ns = ctx.effective_ns_of_doc(doc);
        let mut imported_ns: Option<BTreeSet<Option<CompactString>>> = None;
        // XSD 1.1: the `targetNamespace` attribute, if present, must not be the empty string
        // (XSTS Schema_w3c/schZ014_b).
        if is_xsd(root, "schema") && attr(root, "targetNamespace").is_some_and(|t| t.is_empty()) {
            ctx.error("the targetNamespace attribute must not be the empty string".to_string());
        }
        // `id` attributes are type ID: each must be an NCName and unique within the document.
        let mut seen_ids: BTreeSet<String> = BTreeSet::new();
        // Notation names must be unique within the schema (XSTS Notations_w3c/notatB005).
        let mut seen_notations: BTreeSet<String> = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            // A conditionally-excluded element (and its whole subtree) is pruned before schema
            // assembly, so it must not be validated as a schema component — e.g. a second same-named
            // global element guarded by `vc:typeAvailable` for an unavailable type is dropped, not a
            // duplicate/dangling reference (XSD 1.1 §4.2.1; XSTS ibmData VC/vc_008, vc_009).
            if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
                && vc_excluded(node)
            {
                continue;
            }
            // `xml:lang` (valid wherever it appears, including on annotation content) must be a
            // valid language value (XSTS Annotations_w3c/annotF001, annotF003).
            if node.namespace_uri() == Some(XSD_NS) {
                check_xml_lang(node, ctx);
            }
            // Do not descend into annotation content: xs:appinfo / xs:documentation may contain
            // arbitrary well-formed elements that are not schema components and must not be
            // validated as such (XSTS Additional_w3c/addB194).
            if is_xsd(node, "appinfo") || is_xsd(node, "documentation") {
                // The `source` attribute is `xs:anyURI`; validate it under XSD 1.0 (but still do not
                // descend into the annotation content) (XSTS DataTypes_w3c/anyURI_a001).
                if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd10
                    && let Some(src) = attr(node, "source")
                    && !super::super::built_in::is_any_uri(src.trim())
                {
                    ctx.error(format!(
                        "xs:{} source {src:?} is not a valid anyURI",
                        node.local_name().unwrap_or("")
                    ));
                }
                continue;
            }
            for child in node.child_elements() {
                stack.push(child.as_node());
            }
            if node.namespace_uri() != Some(XSD_NS) {
                continue;
            }
            for a in node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            {
                check_node_attribute_values(node, a, ctx, &mut seen_ids);
            }
            check_element_representation(node, ctx);
            check_node_uniqueness(
                node,
                ctx,
                &doc_ns,
                own_ns.as_deref(),
                &mut imported_ns,
                &mut seen_ic_names,
                &mut seen_notations,
                &key_names_by_expanded,
            );
        }
    }
}

/// Per-node uniqueness / cross-reference checks accumulated across the document walk: unique
/// identity-constraint and notation names, and keyref `refer` resolution.
#[expect(
    clippy::too_many_arguments,
    reason = "shares per-document memoized namespace/uniqueness sets across the schema walk"
)]
pub(super) fn check_node_uniqueness(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    doc_ns: &str,
    own_ns: Option<&str>,
    imported_ns: &mut Option<BTreeSet<Option<CompactString>>>,
    seen_ic_names: &mut BTreeSet<String>,
    seen_notations: &mut BTreeSet<String>,
    key_names_by_expanded: &SecureMap<String, Vec<Option<CompactString>>>,
) {
    let doc = node.document();
    // Identity-constraint name uniqueness (XSTS IdentityConstraint_w3c/idA016). Keyed by
    // `(target namespace, name)` so it holds across included documents without punishing distinct
    // imported namespaces that reuse a name.
    if matches!(node.local_name(), Some("key" | "keyref" | "unique"))
        && let Some(nm) = node
            .as_element()
            .and_then(|element| element.attribute("name"))
            .map(Cow::into_owned)
        && !seen_ic_names.insert(format!("{doc_ns}\u{1f}{nm}"))
    {
        ctx.error(format!("duplicate identity-constraint name {nm:?}"));
    }
    if is_xsd(node, "notation")
        && let Some(nm) = node
            .as_element()
            .and_then(|element| element.attribute("name"))
            .map(Cow::into_owned)
        && !seen_notations.insert(nm.clone())
    {
        ctx.error(format!("duplicate notation name {nm:?}"));
    }
    // A keyref `refer` must name a key/unique the declaring document can see: one in its own
    // effective target namespace (or a same-namespace included document) or in a namespace it
    // imports. A same-local-name key in a namespace this document neither owns nor imports does not
    // resolve (XSTS IdentityConstraint_w3c/idC038 self-contained dangling refer; idC019 a keyref in
    // an imported document referring to a key in the un-imported main namespace).
    if is_xsd(node, "keyref")
        && let Some(refer) = node
            .as_element()
            .and_then(|element| element.attribute("refer"))
            .map(Cow::into_owned)
    {
        let key = constraint_reference_key(ctx, node, &refer);
        let imported = imported_ns.get_or_insert_with(|| doc_imported_namespaces(doc));
        let visible = key_names_by_expanded.get(&key).is_some_and(|namespaces| {
            namespaces
                .iter()
                .any(|kns| kns.as_deref() == own_ns || imported.contains(kns))
        });
        if !visible {
            ctx.error(format!(
                "keyref refer {refer:?} does not name a visible key/unique"
            ));
        }
    }
}

/// Foreign-namespace element children and character content are only allowed inside xs:appinfo /
/// xs:documentation (which the walk never descends into), so either on a plain schema element is a
/// schema error (XSTS `Notations_w3c/notatG001,notatG002`).
pub(super) fn check_no_foreign_content(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    if node
        .child_elements()
        .any(|c| c.as_node().namespace_uri() != Some(XSD_NS))
    {
        ctx.error(format!(
            "xs:{local} may not have foreign-namespace element children"
        ));
    }
    if node.children().any(|c| {
        matches!(c.kind(), crate::NodeKind::Text | crate::NodeKind::CData)
            && !c.string_value().trim().is_empty()
    }) {
        ctx.error(format!("xs:{local} may not have character content"));
    }
}

/// An `xml:lang` attribute, wherever it appears on a schema element, must be a valid `language`
/// value (XSTS `Annotations_w3c/annotF001` empty, `annotF003` whitespace-only).
pub(super) fn check_xml_lang(node: SchemaRef<'_>, ctx: &Ctx) {
    if let Some(lang) = node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        .find(|&a| a.namespace_uri() == Some(XML_NS_URI) && a.local_name() == Some("lang"))
        .map(crate::dom::NodeRef::string_value)
        && BuiltIn::Language.validate_lexical(&lang).is_err()
    {
        ctx.error(format!("xml:lang value {lang:?} is not a valid language"));
    }
}

/// Compare two lexically valid non-negative decimal integer strings by exact magnitude.
fn compare_nonneg_decimal(a: &str, b: &str) -> Ordering {
    fn norm(s: &str) -> &str {
        let t = s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
        let digits = t.strip_prefix('+').unwrap_or(t);
        let stripped = digits.trim_start_matches('0');
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For all ASCII digit strings, both \"0\" and \"\" compare Equal to each other and Less than every non-empty string starting with '1'..='9'.")]
        stripped.is_empty() {
            // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "For all ASCII digit strings, both \"0\" and \"\" compare Equal to each other and Less than every non-empty string starting with '1'..='9'.")]
            "0"
        } else {
            stripped
        }
    }
    let a = norm(a);
    let b = norm(b);
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// A particle's minOccurs must not exceed its maxOccurs (which defaults to 1) (XSD; XSTS
/// `Wildcards_w3c/wildB027`, `ModelGroups_w3c/mgG002`). Both defaults participate: a `maxOccurs="0"`
/// with no `minOccurs` still has the default minimum of 1 and is therefore an error. Values above
/// `u32::MAX` are compared by exact decimal magnitude so `minOccurs > maxOccurs` is still caught.
pub(super) fn check_occurs_range(node: SchemaRef<'_>, ctx: &Ctx) {
    let max_attr = attr(node, "maxOccurs");
    if max_attr.as_deref() == Some("unbounded") {
        return;
    }
    let min_attr = attr(node, "minOccurs");
    let min_str = min_attr
        .as_deref()
        .filter(|s| is_nonneg_integer_lexical(s))
        .unwrap_or("1");
    let max_str = max_attr
        .as_deref()
        .filter(|s| is_nonneg_integer_lexical(s))
        .unwrap_or("1");
    if compare_nonneg_decimal(min_str, max_str) == Ordering::Greater {
        ctx.error(format!(
            "minOccurs ({}) must not exceed maxOccurs ({})",
            min_str.trim(),
            max_str.trim()
        ));
    }
}

/// `xs:notation` requires a name and, per Primer erratum E1-16, at least one of a public or system
/// identifier (XSTS `Notations_w3c/notatA002,notatB001`; `Errata10_w3c/errC004`). It is top-level (a
/// direct child of `xs:schema`, or of an `xs:redefine`/`xs:override` which contribute top-level
/// components) and contains only an annotation (XSTS `Notations_w3c/notatF001,notatF002`;
/// Override/over015).
pub(super) fn check_notation(node: SchemaRef<'_>, ctx: &Ctx, parent_local: Option<&str>) {
    if node
        .as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_none()
    {
        ctx.error("xs:notation requires a 'name'".to_string());
    }
    if node
        .as_element()
        .and_then(|element| element.attribute("public"))
        .map(Cow::into_owned)
        .is_none()
        && node
            .as_element()
            .and_then(|element| element.attribute("system"))
            .map(Cow::into_owned)
            .is_none()
    {
        ctx.error("xs:notation requires a 'public' or 'system' identifier".to_string());
    }
    if !matches!(parent_local, Some("schema" | "redefine" | "override")) {
        ctx.error("xs:notation must be a top-level declaration".to_string());
    }
    if xsd_children(node).any(|c| c.local_name() != Some("annotation")) {
        ctx.error("xs:notation may only contain an annotation".to_string());
    }
}

/// The `xs:element` / `xs:attribute` representation constraints beyond the shared name/ref rules:
/// `xs:NOTATION` may not be used directly as a type (only a type derived from it by restriction
/// with an enumeration) (XSTS Simple/simple090, simple091), and an element's children must appear
/// in the schema-prescribed order.
pub(super) fn check_element_or_attribute_extras(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    is_global: bool,
) {
    check_element_or_attribute(node, ctx, local, is_global);
    if let Some(ty) = attr(node, "type") {
        let (prefix, local_ty) = split_qname(ty.trim());
        if local_ty == "NOTATION" && node.namespace_for_prefix(prefix) == Some(XSD_NS) {
            ctx.error(format!(
                "xs:{local} may not use xs:NOTATION directly as its type"
            ));
        }
    }
    if local == "element" {
        check_element_child_order(node, ctx);
    }
}

/// A top-level type definition requires a name, and a *local* one must not have one (XSD src-ct /
/// src-simple-type), plus the per-kind content checks.
pub(super) fn check_type_definition(node: SchemaRef<'_>, ctx: &Ctx, local: &str, is_global: bool) {
    let has_name = node
        .as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_some();
    if is_global && !has_name {
        ctx.error(format!("global xs:{local} requires a 'name'"));
    }
    if !is_global && has_name {
        ctx.error(format!("a local xs:{local} must not have a 'name'"));
    }

    if local == "complexType" {
        check_complex_type_content(node, ctx);
        check_duplicate_attributes(node, ctx);
    }
    if local == "simpleType" {
        check_simple_type_children(node, ctx);
    }
}

/// A wildcard's `namespace` is `##any` | `##other` | a list of (URI | `##targetNamespace` |
/// `##local`); any other `##`-token is invalid (XSTS `Wildcards_w3c/wildC035`). Its content is
/// limited to an optional annotation (XSD src-wildcard; XSTS `Group_w3c/groupO026` nests an
/// `xs:group` inside an `xs:any`).
pub(super) fn check_wildcard(node: SchemaRef<'_>, ctx: &Ctx, local: &str) {
    check_wildcard_namespace(node, ctx);
    check_wildcard_not_qname(node, ctx);
    if xsd_children(node).any(|c| c.local_name() != Some("annotation")) {
        ctx.error(format!("xs:{local} may only contain an annotation"));
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::doc_markdown,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn campaign_schema_token_lists_reject_one_bad_token_and_empty_integer_bodies() {
        assert!(derivation_tokens_bad(
            "extension unknown",
            &["extension", "restriction"]
        ));
        assert!(!derivation_tokens_bad(
            "extension restriction",
            &["extension", "restriction"]
        ));
        for value in ["", "+", " \t+\r\n"] {
            assert!(!is_nonneg_integer_lexical(value), "{value:?}");
        }
        assert!(is_nonneg_integer_lexical("+123456789012345678901234567890"));
    }

    #[test]
    fn latest_empty_first_document_does_not_hide_later_duplicates_or_reserved_attributes() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://www.w3.org/2001/XMLSchema-instance"><xs:attribute name="a"/><xs:attribute name="a"/></xs:schema>"#;
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let ctx = empty_ctx(vec![Document::new().unwrap(), doc]);
        check_duplicate_top_level_names(&ctx);
        check_reserved_xsi_namespace(&ctx, None, false);
        assert_eq!(
            *ctx.errors.borrow(),
            vec![
                "duplicate top-level attribute named \"a\"".to_string(),
                "an attribute may not be placed in the XML Schema Instance namespace".to_string(),
            ]
        );
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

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

    fn errors(src: &str) -> String {
        compile(src, &no_resolve).err().unwrap_or_default()
    }

    #[test]
    fn mutation_schema_document_and_annotation_skips_do_not_stop_later_checks() {
        let bad = schema(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" minOccurs="-1"/></xs:sequence></xs:complexType>"#,
        );
        let doc = Document::parse(StringEventReader::from_str(&bad)).unwrap();
        let ctx = empty_ctx(vec![Document::new().unwrap(), doc]);
        check_schema_attribute_values(&ctx);
        assert!(
            ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("minOccurs")),
            "{:?}",
            ctx.errors.borrow()
        );
        let source = schema(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" minOccurs="-1"/></xs:sequence></xs:complexType><xs:annotation><xs:appinfo><xs:element name="opaque" minOccurs="-99"/></xs:appinfo></xs:annotation>"#,
        );
        let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let ctx = empty_ctx(vec![doc]);
        check_schema_attribute_values(&ctx);
        assert!(
            ctx.errors.borrow().iter().any(|error| error.contains("-1")),
            "{:?}",
            ctx.errors.borrow()
        );
        assert!(
            !ctx.errors
                .borrow()
                .iter()
                .any(|error| error.contains("-99")),
            "{:?}",
            ctx.errors.borrow()
        );
    }

    #[test]
    fn mutation_schema_root_and_version_guards_keep_attribute_checks_scoped() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<o:other xmlns:o="urn:other" targetNamespace=""/>"#,
        ))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        check_schema_attribute_values(&ctx);
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"><xs:element name="e" minOccurs="-1" vc:minVersion="2"/></xs:schema>"#;
        for version in [
            crate::xsd::SchemaVersion::Xsd10,
            crate::xsd::SchemaVersion::Xsd11,
        ] {
            let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.options = ctx.options.with_version(version);
            check_schema_attribute_values(&ctx);
            assert_eq!(
                ctx.errors
                    .borrow()
                    .iter()
                    .any(|error| error.contains("minOccurs")),
                version == crate::xsd::SchemaVersion::Xsd10,
                "{:?}",
                ctx.errors.borrow()
            );
        }
    }

    /// `nonNegativeInteger` is optional `+` then digits — not whatever Rust's integer parser happens
    /// to accept, which would also take a second sign.
    #[test]
    fn a_non_negative_integer_is_one_optional_sign_and_then_digits() {
        assert_eq!(parse_nonneg_int("42"), Some(42));
        assert_eq!(parse_nonneg_int(" +7\n"), Some(7));
        assert_eq!(parse_nonneg_int(""), None);
        assert_eq!(parse_nonneg_int("+"), None);
        assert_eq!(
            parse_nonneg_int("++1"),
            None,
            "a second sign is not a digit, however the integer parser reads it"
        );
        assert_eq!(parse_nonneg_int("-1"), None);
        assert_eq!(parse_nonneg_int("1a"), None);

        assert!(is_nonneg_integer_lexical("00042"));
        assert!(!is_nonneg_integer_lexical("++1"));
        assert_eq!(compare_nonneg_decimal("+1", "2"), Ordering::Less);
        assert_eq!(compare_nonneg_decimal("01", "2"), Ordering::Less);

        let keyref_doc = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:element name="r"><xs:keyref name="kr" refer="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:keyref></xs:element>"#,
        )))
        .unwrap();
        let ctx = empty_ctx(vec![keyref_doc]);
        let kr = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&n| is_xsd(n, "keyref"))
            .unwrap();
        let mut keys = SecureMap::new();
        keys.insert(
            expanded_key(None, "k"),
            vec![None, Some(CompactString::from("urn:unimported"))],
        );
        let mut imported = None;
        let mut seen_ic = BTreeSet::new();
        let mut seen_not = BTreeSet::new();
        check_node_uniqueness(
            kr,
            &ctx,
            "",
            None,
            &mut imported,
            &mut seen_ic,
            &mut seen_not,
            &keys,
        );
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    /// Every schema `id` is `xs:ID`-typed: an NCName, unique within its document.
    #[test]
    fn schema_ids_must_be_ncnames_and_unique() {
        let err = errors(&schema(
            r#"<xs:element name="a" type="xs:string" id="dup"/>
               <xs:element name="b" type="xs:string" id="dup"/>"#,
        ));
        assert!(err.contains(r#"duplicate id "dup""#), "{err}");

        let err = errors(&schema(
            r#"<xs:element name="a" type="xs:string" id="1bad"/>"#,
        ));
        assert!(
            err.contains(r#"invalid 'id' value "1bad" (must be an NCName)"#),
            "{err}"
        );

        assert!(
            compile(
                &schema(
                    r#"<xs:element name="a" type="xs:string" id="one"/>
                       <xs:element name="b" type="xs:string" id="two"/>"#
                ),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// The legal `final` keyword set depends on the element carrying it: a simple type derives by
    /// list/union/restriction, a complex type by extension/restriction, and neither admits the
    /// other's keywords.
    #[test]
    fn the_final_keyword_set_depends_on_the_element_it_sits_on() {
        let err = errors(&schema(
            r#"<xs:simpleType name="T" final="substitution"><xs:restriction base="xs:string"/></xs:simpleType>"#,
        ));
        assert!(
            err.contains(r#"invalid 'final' attribute value "substitution""#),
            "{err}"
        );

        assert!(
            compile(
                &schema(
                    r#"<xs:simpleType name="T" final="list union"><xs:restriction base="xs:string"/></xs:simpleType>"#
                ),
                &no_resolve
            )
            .is_ok(),
            "list and union are the simple-type derivation methods"
        );

        let err = errors(&schema(
            r#"<xs:complexType name="C" final="list"><xs:sequence/></xs:complexType>"#,
        ));
        assert!(
            err.contains(r#"invalid 'final' attribute value "list""#),
            "{err}"
        );
    }

    /// The `*Default` attributes carry schema-wide defaults, so their keyword sets are enforced on
    /// `xs:schema` — and only there, because the same spelling on another element is not that
    /// attribute at all.
    #[test]
    fn schema_wide_default_attributes_are_only_checked_on_xs_schema() {
        for name in [
            "blockDefault",
            "finalDefault",
            "elementFormDefault",
            "attributeFormDefault",
        ] {
            let on_schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" {name}="bogus"/>"#
            );
            let err = errors(&on_schema);
            assert!(
                err.contains(&format!(r#"invalid '{name}' attribute value "bogus""#)),
                "{name}: {err}"
            );

            let elsewhere = schema(&format!(
                r#"<xs:element name="e" type="xs:string" {name}="bogus"/>"#
            ));
            let err = errors(&elsewhere);
            assert!(
                !err.contains(&format!("invalid '{name}'")),
                "{name} is not a schema-wide default anywhere but on xs:schema: {err}"
            );
        }
    }

    /// Top-level names are unique per symbol space, and the diagnostic names the space.
    #[test]
    fn duplicate_top_level_names_are_reported_per_symbol_space() {
        for (kind, body) in [
            (
                "element",
                r#"<xs:element name="d" type="xs:string"/><xs:element name="d" type="xs:string"/>"#,
            ),
            (
                "attribute",
                r#"<xs:attribute name="d" type="xs:string"/><xs:attribute name="d" type="xs:string"/>"#,
            ),
            (
                "type",
                r#"<xs:complexType name="d"><xs:sequence/></xs:complexType><xs:simpleType name="d"><xs:restriction base="xs:string"/></xs:simpleType>"#,
            ),
            (
                "group",
                r#"<xs:group name="d"><xs:sequence/></xs:group><xs:group name="d"><xs:sequence/></xs:group>"#,
            ),
            (
                "attributeGroup",
                r#"<xs:attributeGroup name="d"/><xs:attributeGroup name="d"/>"#,
            ),
        ] {
            let err = errors(&schema(body));
            assert!(
                err.contains(&format!(r#"duplicate top-level {kind} named "d""#)),
                "{kind}: {err}"
            );
        }
    }

    /// A named top-level child that belongs to no symbol space (a notation) is passed over without
    /// ending the scan of the components after it.
    #[test]
    fn a_child_outside_every_symbol_space_does_not_end_the_duplicate_scan() {
        let err = errors(&schema(
            r#"<xs:notation name="n" public="p"/>
               <xs:element name="d" type="xs:string"/>
               <xs:element name="d" type="xs:string"/>"#,
        ));
        assert!(
            err.contains(r#"duplicate top-level element named "d""#),
            "{err}"
        );
    }

    /// `redefine`/`override` legitimately re-declare components, so the presence of one *anywhere*
    /// in the loaded set turns the duplicate-name check off for the whole set.
    #[test]
    fn any_redefinition_in_the_set_turns_off_the_duplicate_name_check() {
        let a = schema(r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#);
        let b = schema(r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#);
        let c = schema(r#"<xs:element name="unrelated" type="xs:string"/>"#);
        let duplicates =
            schema(r#"<xs:include schemaLocation="a.xsd"/><xs:include schemaLocation="b.xsd"/>"#);
        let err = errors_with(&duplicates, &[("a.xsd", a.clone()), ("b.xsd", b.clone())]);
        assert!(
            err.contains(r#"duplicate top-level type named "T""#),
            "{err}"
        );

        let with_redefine = schema(
            r#"<xs:include schemaLocation="a.xsd"/>
               <xs:include schemaLocation="b.xsd"/>
               <xs:redefine schemaLocation="c.xsd"/>"#,
        );
        let entries = [("a.xsd", a), ("b.xsd", b), ("c.xsd", c)];
        let compiled = compile(&with_redefine, &table(&entries));
        assert!(compiled.is_ok(), "{compiled:?}");
    }

    /// The main document can be reached again through a circular reference and loaded a second
    /// time; that reload is not a set of duplicate declarations, and skipping it does not stop the
    /// documents after it from being checked.
    #[test]
    fn a_reloaded_main_document_is_not_a_duplicate_but_does_not_hide_later_documents() {
        let main = schema(
            r#"<xs:include schemaLocation="main.xsd"/>
               <xs:complexType name="T"><xs:sequence/></xs:complexType>"#,
        );
        let compiled = compile(&main, &table(&[("main.xsd", main.clone())]));
        assert!(
            compiled.is_ok(),
            "the same document reloaded is not a duplicate declaration: {compiled:?}"
        );

        let with_clash = schema(
            r#"<xs:include schemaLocation="main.xsd"/>
               <xs:include schemaLocation="c.xsd"/>
               <xs:complexType name="T"><xs:sequence/></xs:complexType>"#,
        );
        let clash = schema(r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#);
        let err = errors_with(
            &with_clash,
            &[("main.xsd", with_clash.clone()), ("c.xsd", clash)],
        );
        assert!(
            err.contains(r#"duplicate top-level type named "T""#),
            "the document after the skipped reload is still checked: {err}"
        );
    }

    fn errors_with(src: &str, entries: &[(&'static str, String)]) -> String {
        compile(src, &table(entries)).err().unwrap_or_default()
    }

    /// The reserved-namespace check uses the *compile's* target namespace and attribute form for the
    /// main document (which is where they were read from) and each other document's own.
    #[test]
    fn the_reserved_xsi_check_uses_the_compiles_own_view_of_the_main_document() {
        // The main document's own `targetNamespace` attribute is deliberately *not* the XSI one:
        // what counts for document 0 is the namespace the compile resolved for it.
        let doc = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:not-xsi">
                 <xs:element name="e" type="xs:string"/>
                 <xs:attribute name="a" type="xs:string"/>
               </xs:schema>"#,
        ))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        check_reserved_xsi_namespace(&ctx, Some(XSI_NS), false);
        assert_eq!(
            ctx.errors.borrow().as_slice(),
            ["an attribute may not be placed in the XML Schema Instance namespace".to_string()],
            "a global attribute declaration beside other children is enough"
        );

        // Qualifying local attributes is the other way to place one there, and for the main document
        // the compile's own reading of `attributeFormDefault` decides it.
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{XSI_NS}"/>"#
        )))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        check_reserved_xsi_namespace(&ctx, Some(XSI_NS), true);
        assert_eq!(ctx.errors.borrow().len(), 1);

        // A non-main document is judged by its own attributes, not the main document's.
        let innocuous = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        ))
        .unwrap();
        let imported = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{XSI_NS}" attributeFormDefault="qualified"/>"#
        )))
        .unwrap();
        let ctx = empty_ctx(vec![innocuous, imported]);
        check_reserved_xsi_namespace(&ctx, None, false);
        assert_eq!(ctx.errors.borrow().len(), 1, "{:?}", ctx.errors.borrow());

        // Defining *types* in the XSI namespace stays legal.
        let types_only = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{XSI_NS}">
                 <xs:complexType name="T"><xs:sequence/></xs:complexType>
               </xs:schema>"#
        )))
        .unwrap();
        let ctx = empty_ctx(vec![types_only]);
        check_reserved_xsi_namespace(&ctx, Some(XSI_NS), false);
        assert!(ctx.errors.borrow().is_empty());
    }

    /// The enumerated attribute values are checked against their own value spaces.
    #[test]
    fn enumerated_attribute_values_are_checked_against_their_value_space() {
        for (name, body) in [
            (
                "processContents",
                r#"<xs:complexType name="T"><xs:sequence><xs:any processContents="bogus"/></xs:sequence></xs:complexType>"#,
            ),
            (
                "use",
                r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" use="bogus"/></xs:complexType>"#,
            ),
            (
                "form",
                r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="a" type="xs:string" form="bogus"/></xs:complexType>"#,
            ),
            (
                "mixed",
                r#"<xs:complexType name="T" mixed="bogus"><xs:sequence/></xs:complexType>"#,
            ),
            (
                "maxOccurs",
                r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" maxOccurs="bogus"/></xs:sequence></xs:complexType>"#,
            ),
            (
                "minOccurs",
                r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" minOccurs="bogus"/></xs:sequence></xs:complexType>"#,
            ),
        ] {
            let err = errors(&schema(body));
            assert!(
                err.contains(&format!(r#"invalid '{name}' attribute value "bogus""#)),
                "{name}: {err}"
            );
        }

        assert!(
            compile(
                &schema(
                    r#"<xs:complexType name="T" mixed="1"><xs:sequence><xs:any processContents="lax" minOccurs="0" maxOccurs="unbounded"/></xs:sequence></xs:complexType>"#
                ),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// An explicit but empty `targetNamespace` is not "no namespace"; it is invalid.
    #[test]
    fn an_empty_target_namespace_attribute_is_rejected() {
        let err = errors(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace=""/>"#,
        );
        assert!(
            err.contains("the targetNamespace attribute must not be the empty string"),
            "{err}"
        );
    }

    /// A foreign-namespace element is not a schema component: its attributes are not schema
    /// attributes and its `xml:lang` is not a schema one either. (It is still rejected for being
    /// where it is.)
    #[test]
    fn a_foreign_element_is_not_validated_as_a_schema_component() {
        let err = errors(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:foo="urn:foo">
                 <foo:thing minOccurs="not-a-number" xml:lang="not a language"/>
               </xs:schema>"#,
        );
        assert!(
            err.contains("may not have foreign-namespace element children"),
            "the foreign child itself is reported: {err}"
        );
        assert!(
            !err.contains("invalid 'minOccurs'"),
            "its attributes are not schema attributes: {err}"
        );
        assert!(
            !err.contains("xml:lang value"),
            "its xml:lang is not a schema one: {err}"
        );
    }

    /// `minOccurs` defaults to 1, so a particle that may occur at most zero times has a minimum it
    /// can never reach.
    #[test]
    fn the_default_minimum_participates_in_the_occurrence_range_check() {
        let err = errors(&schema(
            r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" maxOccurs="0"/></xs:sequence></xs:complexType>"#,
        ));
        assert!(
            err.contains("minOccurs (1) must not exceed maxOccurs (0)"),
            "{err}"
        );

        assert!(
            compile(
                &schema(
                    r#"<xs:complexType name="T"><xs:sequence><xs:element name="e" type="xs:string" minOccurs="0" maxOccurs="0"/></xs:sequence></xs:complexType>"#
                ),
                &no_resolve
            )
            .is_ok(),
            "a prohibited particle is legal when its minimum says so too"
        );
    }

    /// Each `xs:notation` representation rule reports what it is about.
    #[test]
    fn notation_representation_errors_name_their_rule() {
        for (needle, body) in [
            (
                "xs:notation requires a 'name'",
                r#"<xs:notation public="p"/>"#,
            ),
            (
                "xs:notation requires a 'public' or 'system' identifier",
                r#"<xs:notation name="n"/>"#,
            ),
            (
                "xs:notation must be a top-level declaration",
                r#"<xs:complexType name="T"><xs:sequence/><xs:notation name="n" public="p"/></xs:complexType>"#,
            ),
            (
                "xs:notation may only contain an annotation",
                r#"<xs:notation name="n" public="p"><xs:sequence/></xs:notation>"#,
            ),
        ] {
            let err = errors(&schema(body));
            assert!(err.contains(needle), "{needle}: {err}");
        }

        assert!(
            compile(
                &schema(r#"<xs:notation name="n" public="p"><xs:annotation/></xs:notation>"#),
                &no_resolve
            )
            .is_ok()
        );
    }

    /// The child-order rules belong to `xs:element` and the complex-type content rules to
    /// `xs:complexType`; neither is applied to a component of the other kind.
    #[test]
    fn per_kind_representation_rules_are_applied_only_to_their_own_kind() {
        let err = errors(&schema(
            r#"<xs:attribute name="a"><xs:alternative test="1 +"/></xs:attribute>"#,
        ));
        assert!(
            !err.contains("is not a valid XPath expression"),
            "xs:alternative is an element construct: {err}"
        );

        let err = errors(&schema(
            r#"<xs:simpleType name="T">
                 <xs:restriction base="xs:string">
                   <xs:attribute name="dup" type="xs:string"/>
                   <xs:attribute name="dup" type="xs:string"/>
                 </xs:restriction>
               </xs:simpleType>"#,
        ));
        assert!(
            !err.contains("duplicate attribute"),
            "attribute uses belong to complex types: {err}"
        );

        // The rules do fire for their own kind.
        let err = errors(&schema(
            r#"<xs:element name="e"><xs:alternative test="1 +"/></xs:element>"#,
        ));
        assert!(err.contains("is not a valid XPath expression"), "{err}");
        let err = errors(&schema(
            r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="dup" type="xs:string"/><xs:attribute name="dup" type="xs:string"/></xs:complexType>"#,
        ));
        assert!(err.contains("duplicate attribute"), "{err}");
    }
}
