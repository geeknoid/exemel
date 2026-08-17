//! Identity-constraint (`xs:key`/`xs:keyref`/`xs:unique`) parsing and the restricted-XPath subset used by `selector`/`field`.

use super::*;
use alloc::borrow::Cow;
use alloc::sync::Arc;

/// An `xs:all` group must have maxOccurs 0 or 1 (XSD cos-all-limited; XSTS `Particles_w3c`). The
/// per-child maxOccurs is intentionally not restricted, since exemel also supports the XSD 1.1
/// relaxation that lets `xs:all` particles repeat.
/// An `xs:selector`/`xs:field` needs a valid XPath-subset `xpath` and no `name`.
pub(super) fn check_selector_field(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    parent_local: Option<&str>,
) {
    // A selector/field is only meaningful inside a key/unique/keyref (XSTS IdentityConstraint_w3c/
    // idE007).
    if !matches!(parent_local, Some("key" | "unique" | "keyref")) {
        ctx.error(format!("xs:{local} must appear inside a key/unique/keyref"));
    }
    match attr(node, "xpath") {
        None => ctx.error(format!("xs:{local} requires an 'xpath'")),
        Some(x) if restricted_xpath_invalid(&x, local == "field") => {
            ctx.error(format!("xs:{local} has an invalid XPath {x:?}"));
        }
        Some(x) if xpath_has_undeclared_prefix(node, &x) => {
            ctx.error(format!(
                "xs:{local} XPath {x:?} uses an undeclared namespace prefix"
            ));
        }
        _ => {}
    }
    if node
        .as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_some()
    {
        ctx.error(format!("xs:{local} must not have a 'name'"));
    }
    if xsd_children(node).any(|c| c.local_name() != Some("annotation")) {
        ctx.error(format!("xs:{local} may only contain an annotation"));
    }
}

/// A conservative check for the XSD identity-constraint `XPath` subset: the value is a
/// `|`-separated list of relative location paths, so it may not be empty, may not begin with an
/// absolute step (leading `/`), and may not carry predicates (XSTS `IdentityConstraint_w3c/idD012,idD014`). Anything more subtle is left to
/// the `XPath` engine at evaluation time, to avoid rejecting valid selectors.
/// Whether an identity-constraint `xpath` violates the restricted `XPath` subset (XSD Structures
/// Appendix "Constraints on `xpath`"; XSTS `IdentityConstraint_w3c/idI*`,`idJ*`). Grammar (on `XPath`
/// tokens, so whitespace between tokens is insignificant but `//`/`::` must be contiguous):
/// `Selector ::= Path ('|' Path)*`, `Path ::= ('.' '//')? Step ('/' Step)*`,
/// `Step ::= '.' | NameTest | 'child::' NameTest` (a field's last step additionally allows
/// `('@'|'attribute::') NameTest`), `NameTest ::= QName | '*' | NCName ':*'`.
fn restricted_xpath_invalid(xpath: &str, is_field: bool) -> bool {
    xpath
        .split('|')
        .any(|path| !xpath_path_tokens_ok(&tokenize_xpath(path), is_field))
}

/// Whether an identity-constraint `xpath` uses a namespace prefix that is not declared in scope at
/// `node` (XSTS `IdentityConstraint_w3c/idI010,idJ011`). Axis names (`child`, `attribute`) tokenize
/// without a colon, so only true `prefix:local` / `prefix:*` name tests are checked.
fn xpath_has_undeclared_prefix(node: SchemaRef<'_>, xpath: &str) -> bool {
    for path in xpath.split('|') {
        for tok in tokenize_xpath(path) {
            let XpTok::Name(name) = tok else { continue };
            if let Some((prefix, _)) = name.split_once(':')
                && !prefix.is_empty()
                && node.namespace_for_prefix(Some(prefix)).is_none()
            {
                return true;
            }
        }
    }
    false
}

#[derive(PartialEq, Eq)]
pub(super) enum XpTok {
    Slash,
    DoubleSlash,
    ColonColon,
    At,
    Dot,
    Star,
    /// An `NCName`, a `QName` `a:b`, or a namespace wildcard `a:*`.
    Name(String),
    Error,
}

pub(super) fn tokenize_xpath(path: &str) -> Vec<XpTok> {
    let chars: Vec<char> = path.chars().collect();
    #[cfg(test)]
    tests::TOKENIZED_MAX_CHARS.with(|maximum| maximum.set(maximum.get().max(chars.len())));
    let is_name_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            // #[gamma::skip(assign.add_to_sub, tag = "outofmem", reason = "The tokenizer must advance past whitespace.")]
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The tokenizer must advance past whitespace.")]
            i += 1;
        } else if c == '/' {
            if chars.get(i + 1) == Some(&'/') {
                toks.push(XpTok::DoubleSlash);
                // #[gamma::skip(literal.int_to_zero, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
                i += 2;
            } else {
                toks.push(XpTok::Slash);
                // #[gamma::skip(assign.add_to_sub, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
                i += 1;
            }
        } else if c == ':' {
            if chars.get(i + 1) == Some(&':') {
                toks.push(XpTok::ColonColon);
                // #[gamma::skip(assign.add_to_sub, literal.int_to_zero, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
                i += 2;
            } else {
                toks.push(XpTok::Error);
                // #[gamma::skip(assign.add_to_sub, tag = "outofmem", reason = "Reversing the invalid-colon cursor repeatedly emits error tokens without consuming input.")]
                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
                i += 1;
            }
        } else if c == '@' {
            toks.push(XpTok::At);
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
            i += 1;
        } else if c == '*' {
            toks.push(XpTok::Star);
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
            i += 1;
        } else if c == '.' {
            toks.push(XpTok::Dot);
            // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
            i += 1;
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The following name-character loop consumes the known alphabetic or underscore first character even without this eager increment.")]
            i +=
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "A zero eager increment is recovered by the following name loop, whose predicate admits the known first character.")]
                1;
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
            while i < chars.len() && is_name_char(chars[i]) {
                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The name scan must advance past each matching character.")]
                i += 1;
            }
            let mut name: String = chars[start..i].iter().collect();
            // A contiguous single ':' extends the NCName into a QName (`a:b`) or wildcard (`a:*`);
            // a following '::' is an axis separator and stops the name.
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The inner wildcard and alphabetic checks already reject a second colon, so entering this branch for an axis leaves the cursor and name unchanged.")]
            chars.get(i) == Some(&':')
                && chars.get(
                    // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "The preceding name character is never a colon; the only additionally entered axis case is rejected by both inner extension checks.")]
                    i + 1) !=
                    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Axis and trailing-colon cases that change this lookahead have neither a wildcard nor an alphabetic continuation, so the inner checks leave them unchanged.")]
                    Some(&':')
            {
                if chars.get(i + 1) == Some(&'*') {
                    name.push_str(":*");
                    i += 2;
                } else if chars
                    .get(i + 1)
                    .is_some_and(|&c| c.is_alphabetic() || c == '_')
                {
                    name.push(':');
                    i += 1;
                    let s2 = i;
                    while i < chars.len() && is_name_char(chars[i]) {
                        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The name scan must advance past each matching character.")]
                        i += 1;
                    }
                    name.extend(chars[s2..i].iter());
                }
            }
            toks.push(XpTok::Name(name));
        } else {
            toks.push(XpTok::Error);
            // #[gamma::skip(assign.add_to_sub, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "The tokenizer must consume the input that produced the token or the token list can grow without bound.")]
            i += 1;
        }
    }
    toks
}

fn xpath_path_tokens_ok(toks: &[XpTok], is_field: bool) -> bool {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "No admissible step or name-test pattern contains XpTok::Error, so the complete step scan rejects the same path")]
    toks.contains(&XpTok::Error) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    // A leading `.//` (tokens `.` `//`) is the only descendant abbreviation.
    let rest = if toks.first() == Some(&XpTok::Dot) && toks.get(1) == Some(&XpTok::DoubleSlash) {
        &toks[2..]
    } else {
        toks
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty remainder produces one empty step, which xpath_step_ok rejects")]
    rest.is_empty() {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    // Split the remaining tokens into steps on single `/`. A mid-path `//` needs no rejection of
    // its own: its token stays inside a step, and no admissible step pattern accepts it.
    let mut steps: Vec<&[XpTok]> = Vec::new();
    let mut start = 0;
    for (k, t) in rest.iter().enumerate() {
        if *t == XpTok::Slash {
            steps.push(&rest[start..k]);
            start = k + 1;
        }
    }
    steps.push(&rest[start..]);
    let last = steps.len() - 1;
    steps
        .iter()
        .enumerate()
        .all(|(i, s)| xpath_step_ok(s, is_field && i == last))
}

fn xpath_step_ok(step: &[XpTok], field_last: bool) -> bool {
    match step {
        [XpTok::Dot | XpTok::Star] => true,
        [XpTok::Name(n)] => restricted_name_test_ok(n),
        [XpTok::Name(axis), XpTok::ColonColon, rest @ ..] if axis == "child" => {
            name_test_tokens_ok(rest)
        }
        [XpTok::At, rest @ ..] if field_last => name_test_tokens_ok(rest),
        [XpTok::Name(axis), XpTok::ColonColon, rest @ ..] if field_last && axis == "attribute" => {
            name_test_tokens_ok(rest)
        }
        _ => false,
    }
}

fn name_test_tokens_ok(toks: &[XpTok]) -> bool {
    match toks {
        [XpTok::Star] => true,
        [XpTok::Name(n)] => restricted_name_test_ok(n),
        _ => false,
    }
}

/// `NameTest ::= QName | '*' | NCName ':*'`.
pub(super) fn restricted_name_test_ok(name: &str) -> bool {
    if name == "*" {
        return true;
    }
    if let Some(prefix) = name.strip_suffix(":*") {
        return is_ncname(prefix);
    }
    match name.split_once(':') {
        Some((p, l)) => is_ncname(p) && is_ncname(l),
        None => is_ncname(name),
    }
}

/// A lexical `NCName`: non-empty, first char a letter or `_`, the rest letters/digits/`_`/`-`/`.`
/// (Unicode-aware, so it never rejects legitimate non-ASCII names).
pub(super) fn is_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    if !(first.is_alphabetic() || first == '_') {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Schema-representation checks for an identity constraint (`xs:key` / `xs:unique` / `xs:keyref`):
/// it needs a name, a single selector and at least one field, must live inside an element, only
/// `keyref` carries `refer`, and only `keyref` may carry it (XSD src-identity-constraint; XSTS
/// `IdentityConstraint_w3c/idA020,idA035,idA037`).
pub(super) fn check_identity_constraint(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    local: &str,
    parent_local: Option<&str>,
) {
    if parent_local != Some("element") {
        ctx.error(format!("xs:{local} must appear inside an xs:element"));
    }
    // XSD 1.1 `ref` form: an identity constraint may instead carry a `ref` to a named constraint,
    // in which case it has no name/selector/field/refer of its own — only an optional annotation —
    // and the ref must resolve (XSTS identityConstraint/s2_2_4v01, s2_2_4ii01).
    if let Some(r) = attr(node, "ref") {
        // The `ref` form is an XSD 1.1 addition; in 1.0 an identity constraint has no `ref`.
        if ctx.version() != crate::xsd::schema_options::SchemaVersion::Xsd11 {
            ctx.error(format!("xs:{local} 'ref' is not permitted in XSD 1.0"));
        }
        if node
            .as_element()
            .and_then(|element| element.attribute("name"))
            .map(Cow::into_owned)
            .is_some()
        {
            ctx.error(format!("xs:{local} may not have both 'ref' and 'name'"));
        }
        if xsd_children(node).any(|c| matches!(c.local_name(), Some("selector" | "field"))) {
            ctx.error(format!(
                "an xs:{local} 'ref' must have no selector or field"
            ));
        }
        if node
            .as_element()
            .and_then(|element| element.attribute("refer"))
            .map(Cow::into_owned)
            .is_some()
        {
            ctx.error(format!("an xs:{local} 'ref' must not also have a 'refer'"));
        }
        if !ctx.ref_is_knowable(node, r.trim()) {
            return;
        }
        let key = constraint_reference_key(ctx, node, &r);
        if let Some(c) = resolve_named_constraint(ctx, &key) {
            // The referenced constraint's category must match the referencing element (XSD
            // 3.11.3.5; XSTS identityConstraint/s2_2_4si02, saxonData/Id/id041).
            let ok = matches!(
                (local, &c.kind),
                ("unique", ConstraintKind::Unique)
                    | ("key", ConstraintKind::Key)
                    | ("keyref", ConstraintKind::KeyRef(_))
            );
            if !ok {
                ctx.error(format!(
                    "identity-constraint ref {r:?} names a different category than xs:{local}"
                ));
            }
        } else {
            ctx.error(format!("identity-constraint ref {r:?} does not resolve"));
        }
        return;
    }
    if node
        .as_element()
        .and_then(|element| element.attribute("name"))
        .map(Cow::into_owned)
        .is_none()
    {
        ctx.error(format!("xs:{local} requires a 'name'"));
    }
    let has_refer = node
        .as_element()
        .and_then(|element| element.attribute("refer"))
        .map(Cow::into_owned)
        .is_some();
    if local == "keyref" {
        if !has_refer {
            ctx.error("xs:keyref requires a 'refer'".to_string());
        }
    } else if has_refer {
        ctx.error(format!("xs:{local} must not have a 'refer'"));
    }
    let selectors = xsd_children(node)
        .filter(|&c| c.local_name() == Some("selector"))
        .count();
    let fields = xsd_children(node)
        .filter(|&c| c.local_name() == Some("field"))
        .count();
    if selectors != 1 {
        ctx.error(format!("xs:{local} requires exactly one xs:selector"));
    }
    if fields == 0 {
        ctx.error(format!("xs:{local} requires at least one xs:field"));
    }
    // The selector must precede the fields (content model is (annotation?, selector, field+))
    // (XSTS IdentityConstraint_w3c/idA044).
    if let Some(first) = xsd_children(node).find(|&c| c.local_name() != Some("annotation"))
        && first.local_name() == Some("field")
    {
        ctx.error(format!("xs:{local} selector must precede its fields"));
    }
    // A keyref's field count must match the referenced key/unique's (XSTS
    // IdentityConstraint_w3c/idH013). Resolved only when the reference's namespace is knowable.
    if local == "keyref"
        && let Some(refer) = node
            .as_element()
            .and_then(|element| element.attribute("refer"))
            .map(Cow::into_owned)
        && ctx.ref_is_knowable(node, refer.trim())
        && let Some(key_fields) =
            referenced_key_field_count(ctx, &constraint_reference_key(ctx, node, &refer))
        && key_fields != fields
    {
        ctx.error("xs:keyref field count must match the referenced key".to_string());
    }
}

/// The number of `xs:field` children of the key/unique named `refer`, if found.
pub(super) fn referenced_key_field_count(ctx: &Ctx, refer: &str) -> Option<usize> {
    ctx.ic_index().key_fields.get(refer).copied()
}

pub(super) fn parse_constraints(node: SchemaRef<'_>, ctx: &Ctx) -> Vec<IdentityConstraint> {
    let mut out = Vec::new();
    for child in xsd_children(node) {
        if !matches!(child.local_name(), Some("unique" | "key" | "keyref")) {
            continue;
        }
        // XSD 1.1 `ref` form: `<xs:key ref="c"/>` re-applies the identity constraint named `c`
        // (its category, selector and fields) at this element's scope; it carries no
        // selector/field of its own (XSTS identityConstraint/s2_2_4v01).
        if let Some(r) = attr(child, "ref") {
            let key = constraint_reference_key(ctx, child, &r);
            if let Some(resolved) = resolve_named_constraint(ctx, &key) {
                out.push(resolved);
            }
            continue;
        }
        if let Some(c) = parse_one_constraint(child, ctx) {
            out.push(c);
        }
    }
    out
}

/// Parse a single `xs:unique`/`xs:key`/`xs:keyref` node (in its explicit selector/field form) into
/// an identity constraint, or `None` if it is malformed (no selector).
pub(super) fn parse_one_constraint(child: SchemaRef<'_>, ctx: &Ctx) -> Option<IdentityConstraint> {
    let doc = child.document();
    let kind = match child.local_name().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Both the original empty fallback and xyzzy select the same wildcard match arm returning None; only unique, key and keyref are recognized")]
        "",
    ) {
        "unique" => ConstraintKind::Unique,
        "key" => ConstraintKind::Key,
        "keyref" => ConstraintKind::KeyRef(CompactString::from(constraint_reference_key(
            ctx,
            child,
            &attr(child, "refer").unwrap_or_default(),
        ))),
        _ => return None,
    };
    let selector_node = xsd_children(child).find(|&c| is_xsd(c, "selector"))?;
    let selector = attr(selector_node, "xpath")?;
    let selector_default_ns = resolve_xpath_default_ns(selector_node, ctx);
    let field_nodes: Vec<SchemaRef<'_>> = xsd_children(child)
        .filter(|&c| is_xsd(c, "field"))
        .filter(|&c| attr(c, "xpath").is_some())
        .collect();
    let fields: Vec<Box<str>> = field_nodes
        .iter()
        .filter_map(|&f| attr(f, "xpath"))
        .map(|s| s.as_str().into())
        .collect();
    let field_default_ns: Vec<Option<CompactString>> = field_nodes
        .iter()
        .map(|&f| resolve_xpath_default_ns(f, ctx))
        .collect();
    // Each XPath resolves prefixed name tests with the bindings in scope at its own element, so a
    // prefix that only the selector or a field declares still resolves (XSTS Wild/wild101..104).
    let selector_namespaces = namespaces_in_scope_of(selector_node);
    let field_namespaces = field_nodes
        .iter()
        .map(|&f| {
            let namespaces = namespaces_in_scope_of(f);
            if namespaces == selector_namespaces {
                Arc::clone(&selector_namespaces)
            } else {
                namespaces
            }
        })
        .collect();
    let name = attr(child, "name").unwrap_or_default();
    let key = expanded_key(ctx.effective_ns_of_doc(doc).as_deref(), &name).into();
    Some(IdentityConstraint {
        kind,
        name,
        key,
        selector: selector.as_str().into(),
        fields,
        selector_namespaces,
        field_namespaces,
        selector_default_ns,
        field_default_ns,
    })
}

/// The effective XSD 1.1 `xpathDefaultNamespace` for a `selector`/`field` node: its own attribute,
/// else the `xs:schema` element's, resolving the special tokens (`##local` → no namespace,
/// `##targetNamespace`, `##defaultNamespace` → the in-scope default xmlns) to a namespace URI
/// (XSTS Id/id050, id053, id054).
pub(super) fn resolve_xpath_default_ns(node: SchemaRef<'_>, ctx: &Ctx) -> Option<CompactString> {
    let doc = node.document();
    let raw = attr(node, "xpathDefaultNamespace").or_else(|| {
        doc.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .and_then(|root| attr(root, "xpathDefaultNamespace"))
    });
    match raw.as_deref() {
        None | Some("##local") => None,
        // `##targetNamespace` is the schema's *effective* target namespace — for a chameleon include
        // (no `targetNamespace` of its own) that is the absorbed including namespace, so an XPath in
        // an included assert/constraint sees the same namespace as the instance (XSD §4.2.1; XSTS
        // saxonData/Assert/assert020, assert021).
        Some("##targetNamespace") => ctx.effective_ns_of_doc(doc),
        Some("##defaultNamespace") => node.namespace_for_prefix(None).map(CompactString::from),
        Some(uri) => Some(CompactString::from(uri)),
    }
}

/// Resolve an identity-constraint `ref`/`refer` `QName` to its definition anywhere in the schema
/// (the explicit-form `xs:key`/`xs:unique`/`xs:keyref` with that `name`), for the XSD 1.1 `ref`
/// form (XSTS `identityConstraint/s2_2_4v01`).
pub(super) fn resolve_named_constraint(ctx: &Ctx, name: &str) -> Option<IdentityConstraint> {
    let index = ctx.ic_index();
    for &(i, n) in index.named.get(name)? {
        if let Some(c) = parse_one_constraint(NodeRef::new(ctx.doc(i) as &dyn Navigator, n), ctx) {
            return Some(c);
        }
    }
    None
}

pub(super) fn constraint_reference_key(ctx: &Ctx, node: SchemaRef<'_>, qname: &str) -> String {
    let ns = resolve_ref_namespace(node, qname).or_else(|| {
        if qname.contains(':')
            || node
                .document()
                .root()
                .child_elements()
                .next()
                .is_some_and(|root| attr(root.as_node(), "targetNamespace").is_some())
        {
            None
        } else {
            ctx.effective_ns_of_doc(node.document())
        }
    });
    expanded_key(ns.as_deref(), local_ref(qname.trim()))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::doc_markdown, clippy::unwrap_used, reason = "test code")]

    use super::super::test_support::empty_ctx;
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    std::thread_local! {
        pub(super) static TOKENIZED_MAX_CHARS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_constraint_parsing_keeps_missing_selectors_and_shared_namespace_bindings_distinct()
    {
        for (selector, present) in [
            ("<xs:selector/>", false),
            (r#"<xs:selector xpath="p:a"/>"#, true),
        ] {
            let doc = Document::parse(StringEventReader::from_str(&format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:p="urn:p"><xs:key name="K">{selector}<xs:field xpath="@id"/></xs:key></xs:schema>"#
            ))).unwrap();
            let ctx = empty_ctx(vec![doc]);
            let key = ctx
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
            let parsed = parse_one_constraint(key, &ctx);
            assert_eq!(parsed.is_some(), present);
            if let Some(parsed) = parsed {
                assert!(Arc::ptr_eq(
                    &parsed.selector_namespaces,
                    &parsed.field_namespaces[0]
                ));
            }
        }
    }

    #[test]
    fn campaign_constraint_qnames_adopt_chameleon_namespaces_only_without_a_prefix() {
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"/>"#
        )))
        .unwrap();
        let mut ctx = empty_ctx(vec![doc]);
        ctx.doc_effective_ns[0] = Some("urn:chameleon".into());
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        assert_eq!(
            constraint_reference_key(&ctx, root, "K"),
            expanded_key(Some("urn:chameleon"), "K")
        );
        assert_eq!(
            constraint_reference_key(&ctx, root, "unbound:K"),
            expanded_key(None, "K")
        );
    }

    #[test]
    fn campaign_xpath_unions_validate_every_branch_and_tokenize_prefix_checks_one_path_at_a_time() {
        assert!(restricted_xpath_invalid("a|@not-a-selector", false));
        assert!(!restricted_xpath_invalid("a|b", false));
        let doc = Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:p="urn:p"/>"#
        )))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        TOKENIZED_MAX_CHARS.with(|maximum| maximum.set(0));
        assert!(!xpath_has_undeclared_prefix(root, "p:a|p:b|p:c|p:d"));
        assert_eq!(TOKENIZED_MAX_CHARS.with(Cell::get), 3);
    }

    #[test]
    fn latest_selector_and_field_children_only_admit_annotations() {
        for local in ["selector", "field"] {
            for (child, expected) in [
                ("<xs:annotation/>", Vec::<String>::new()),
                (
                    "<xs:element/>",
                    vec![format!("xs:{local} may only contain an annotation")],
                ),
            ] {
                let xml = schema(&format!(r#"<xs:{local} xpath=".">{child}</xs:{local}>"#));
                let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                let ctx = empty_ctx(vec![doc]);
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
                check_selector_field(node, &ctx, local, Some("key"));
                assert_eq!(&*ctx.errors.borrow(), &expected);
            }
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

    fn errors(body: &str) -> String {
        compile(&schema(body), &no_resolve)
            .err()
            .unwrap_or_default()
    }

    /// A readable rendering of a token stream, so a mismatch says which token differs.
    fn render(toks: &[XpTok]) -> String {
        let parts: Vec<String> = toks
            .iter()
            .map(|t| match t {
                XpTok::Slash => "/".to_string(),
                XpTok::DoubleSlash => "//".to_string(),
                XpTok::ColonColon => "::".to_string(),
                XpTok::At => "@".to_string(),
                XpTok::Dot => ".".to_string(),
                XpTok::Star => "*".to_string(),
                XpTok::Name(n) => format!("N({n})"),
                XpTok::Error => "!".to_string(),
            })
            .collect();
        parts.join(" ")
    }

    fn toks(path: &str) -> String {
        render(&tokenize_xpath(path))
    }

    #[test]
    fn mutation_namespace_wildcards_preserve_following_path_steps() {
        assert_eq!(toks("*/i/@code"), "* / N(i) / @ N(code)");
        assert_eq!(toks("p:*/i/@code"), "N(p:*) / N(i) / @ N(code)");
        assert_eq!(
            toks("child::p:*/child::i"),
            "N(child) :: N(p:*) / N(child) :: N(i)"
        );
        assert_eq!(toks("_α:*/β"), "N(_α:*) / N(β)");
    }

    #[test]
    fn mutation_constraint_reference_and_annotation_diagnostics_are_independent() {
        for (constraint, expected) in [
            (
                "<xs:key ref='xs:missing' refer='xs:k'><xs:selector xpath='i'/><xs:field xpath='@a'/></xs:key>",
                vec![
                    "an xs:key 'ref' must have no selector or field",
                    "an xs:key 'ref' must not also have a 'refer'",
                    "identity-constraint ref \"xs:missing\" does not resolve",
                ],
            ),
            (
                "<xs:key name='k'><xs:annotation/><xs:field xpath='@a'/><xs:selector xpath='i'/></xs:key>",
                vec!["xs:key selector must precede its fields"],
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(&schema(&format!(
                "<xs:element name='r'>{constraint}</xs:element>"
            ))))
            .unwrap();
            let mut ctx = empty_ctx(vec![doc]);
            ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd11);
            let root = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            let element = xsd_children(root).next().unwrap();
            let key = xsd_children(element).next().unwrap();
            check_identity_constraint(key, &ctx, "key", Some("element"));
            assert_eq!(*ctx.errors.borrow(), expected);
        }
    }

    /// The tokenizer's name scanner: an NCName starts with a letter or `_`, a contiguous single
    /// colon extends it into a `QName` or a `prefix:*` wildcard, and `::` ends it as an axis
    /// separator instead.
    #[test]
    fn the_xpath_tokenizer_splits_names_axes_and_wildcards() {
        assert_eq!(
            toks("_a-1.b"),
            "N(_a-1.b)",
            "an NCName may start with an underscore"
        );
        assert_eq!(toks("a:b"), "N(a:b)");
        assert_eq!(toks("a:_b"), "N(a:_b)");
        assert_eq!(toks("a:1b"), "N(a) ! ! N(b)");
        assert_eq!(
            toks("a:*"),
            "N(a:*)",
            "a namespace wildcard is part of the name"
        );
        assert_eq!(toks("child::a"), "N(child) :: N(a)");
        assert_eq!(toks("attribute::*"), "N(attribute) :: *");
        assert_eq!(toks(".//a/@b"), ". // N(a) / @ N(b)");
        assert_eq!(
            toks("a:b:c"),
            "N(a:b) ! N(c)",
            "only the first colon extends the name"
        );
    }

    /// Anything the subset does not admit becomes an error token, one per offending character.
    #[test]
    fn unrecognized_input_becomes_one_error_token_per_character() {
        assert_eq!(toks("%"), "!");
        assert_eq!(toks("%%a"), "! ! N(a)");
        assert_eq!(toks(":a"), "! N(a)", "a bare colon is not a name start");
        assert_eq!(
            toks("  a  "),
            "N(a)",
            "whitespace between tokens is insignificant"
        );
    }

    /// The restricted name test: a `QName`, `*`, or `NCName:*` — and every part must be an NCName.
    #[test]
    fn the_restricted_name_test_admits_only_qnames_and_wildcards() {
        assert!(restricted_name_test_ok("*"));
        assert!(restricted_name_test_ok("a"));
        assert!(restricted_name_test_ok("p:a"));
        assert!(restricted_name_test_ok("p:*"));
        assert!(!restricted_name_test_ok("1bad"));
        assert!(
            !restricted_name_test_ok("p:1bad"),
            "the local part must be an NCName"
        );
        assert!(
            !restricted_name_test_ok("1bad:a"),
            "the prefix must be an NCName too"
        );
        assert!(!restricted_name_test_ok("1bad:*"));
        assert!(!restricted_name_test_ok(""));

        assert!(is_ncname("_x-1.y"));
        assert!(!is_ncname("-x"));
        assert!(!is_ncname(""));
    }

    /// The whole selector/field subset, exercised through the schema.
    #[test]
    fn the_identity_constraint_xpath_subset_is_enforced() {
        let constraint = |selector: &str| {
            errors(&format!(
                r#"<xs:element name="e">
                     <xs:complexType><xs:sequence><xs:element name="i" type="xs:string"/></xs:sequence></xs:complexType>
                     <xs:key name="k"><xs:selector xpath="{selector}"/><xs:field xpath="@a"/></xs:key>
                   </xs:element>"#
            ))
        };
        for bad in ["/i", "i[1]", ".//i//j", "", "@i", "i//j"] {
            let err = constraint(bad);
            assert!(
                err.contains("xs:selector has an invalid XPath"),
                "{bad}: {err}"
            );
        }
        for good in [".//i", "i", "i/j", "child::i", "i|.//i", "*", "."] {
            let err = constraint(good);
            assert!(!err.contains("invalid XPath"), "{good}: {err}");
        }
    }

    /// Every name test in a selector's path is checked for a declared prefix, not just the first.
    #[test]
    fn every_step_of_a_selector_is_checked_for_a_declared_prefix() {
        let err = errors(
            r#"<xs:element name="e">
                 <xs:complexType><xs:sequence><xs:element name="i" type="xs:string"/></xs:sequence></xs:complexType>
                 <xs:key name="k"><xs:selector xpath="i/p:j"/><xs:field xpath="@a"/></xs:key>
               </xs:element>"#,
        );
        assert!(
            err.contains("uses an undeclared namespace prefix"),
            "a prefix in a later step still counts: {err}"
        );
    }

    /// The declaration-shape rules for `xs:key`/`xs:unique`/`xs:keyref`.
    #[test]
    fn identity_constraint_declarations_must_have_their_required_parts() {
        let in_element = |constraint: &str| {
            errors(&format!(
                r#"<xs:element name="e">
                     <xs:complexType><xs:sequence><xs:element name="i" type="xs:string"/></xs:sequence></xs:complexType>
                     {constraint}
                   </xs:element>"#
            ))
        };
        let parts = r#"<xs:selector xpath="i"/><xs:field xpath="."/>"#;

        let err = in_element(&format!("<xs:key>{parts}</xs:key>"));
        assert!(err.contains("xs:key requires a 'name'"), "{err}");

        let err = in_element(&format!(r#"<xs:keyref name="r">{parts}</xs:keyref>"#));
        assert!(err.contains("xs:keyref requires a 'refer'"), "{err}");

        let err = in_element(&format!(
            r#"<xs:key name="k" refer="other">{parts}</xs:key>"#
        ));
        assert!(err.contains("xs:key must not have a 'refer'"), "{err}");

        let err = in_element(r#"<xs:key ref="k" name="n"/>"#);
        assert!(
            err.contains("xs:key may not have both 'ref' and 'name'"),
            "{err}"
        );
    }

    #[test]
    fn one_selector_and_multiple_fields_is_a_valid_constraint_shape() {
        let err = errors(
            r#"<xs:element name="e">
                 <xs:complexType><xs:sequence><xs:element name="i" type="xs:string"/></xs:sequence></xs:complexType>
                 <xs:key name="k">
                   <xs:selector xpath="i"/>
                   <xs:field xpath="@a"/>
                   <xs:field xpath="@b"/>
                 </xs:key>
               </xs:element>"#,
        );
        assert!(
            !err.contains("requires exactly one xs:selector"),
            "the field count must not be mistaken for the selector count: {err}"
        );
    }

    /// A keyref's fields must line up one-for-one with the key it refers to.
    #[test]
    fn a_keyref_must_have_as_many_fields_as_the_key_it_refers_to() {
        let err = errors(
            r#"<xs:element name="e">
                 <xs:complexType><xs:sequence><xs:element name="i" maxOccurs="unbounded">
                   <xs:complexType><xs:attribute name="a" type="xs:string"/><xs:attribute name="b" type="xs:string"/></xs:complexType>
                 </xs:element></xs:sequence></xs:complexType>
                 <xs:key name="k"><xs:selector xpath="i"/><xs:field xpath="@a"/><xs:field xpath="@b"/></xs:key>
                 <xs:keyref name="r" refer="k"><xs:selector xpath="i"/><xs:field xpath="@a"/></xs:keyref>
               </xs:element>"#,
        );
        assert!(
            err.contains("xs:keyref field count must match the referenced key"),
            "{err}"
        );
    }

    /// Only `key`/`unique`/`keyref` children become identity constraints, and the `ref` form
    /// contributes exactly the constraint it names — never also one parsed from its own children.
    #[test]
    fn only_identity_constraint_children_become_constraints() {
        let doc = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:element name="e">
                 <xs:group ref="k"/>
                 <xs:key name="k"><xs:selector xpath="i"/><xs:field xpath="@a"/></xs:key>
               </xs:element>"#,
        )))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        let element = {
            let doc = ctx.doc(0);
            doc.node(doc.document_element_handle().unwrap())
                .expect("source node")
                .child_elements()
                .next()
                .unwrap()
        };
        assert_eq!(
            parse_constraints(element.as_node(), &ctx).len(),
            1,
            "an xs:group reference is not an identity constraint, whatever it names"
        );

        let doc = Document::parse(StringEventReader::from_str(&schema(
            r#"<xs:element name="e">
                 <xs:key ref="k"><xs:selector xpath="j"/><xs:field xpath="@b"/></xs:key>
               </xs:element>
               <xs:element name="f">
                 <xs:key name="k"><xs:selector xpath="i"/><xs:field xpath="@a"/></xs:key>
               </xs:element>"#,
        )))
        .unwrap();
        let ctx = empty_ctx(vec![doc]);
        let element = {
            let doc = ctx.doc(0);
            doc.node(doc.document_element_handle().unwrap())
                .expect("source node")
                .child_elements()
                .next()
                .unwrap()
        };
        let constraints = parse_constraints(element.as_node(), &ctx);
        assert_eq!(
            constraints.len(),
            1,
            "the ref form contributes one constraint"
        );
        assert_eq!(
            &*constraints[0].selector, "i",
            "and it is the referenced constraint, not one parsed from the reference"
        );
    }
}
