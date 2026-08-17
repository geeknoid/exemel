//! XSD namespace helpers and schema-versioning attribute handling.

use super::*;
use crate::NodeKind;
use core::iter;

pub(super) fn is_xsd(node: SchemaRef<'_>, local: &str) -> bool {
    node.namespace_uri() == Some(XSD_NS) && node.local_name() == Some(local)
}

/// Scans a schema document's top-level children for its `xs:defaultOpenContent`. Callers should
/// prefer [`Ctx::default_open_content_node`], which caches this per document.
pub(super) fn find_default_open_content(doc: &dyn Navigator) -> Option<SchemaRef<'_>> {
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)?;
    xsd_children(root).find(|&c| is_xsd(c, "defaultOpenContent"))
}

pub(super) fn xsd_children(node: SchemaRef<'_>) -> impl Iterator<Item = SchemaRef<'_>> + '_ {
    let node_excluded = vc_excluded(node);
    node.child_elements()
        .filter(move |child| {
            !node_excluded && child.namespace_uri() == Some(XSD_NS) && !vc_excluded(child.as_node())
        })
        .map(crate::dom::ElementRef::as_node)
}

/// The XSD 1.1 conditional-inclusion (versioning) namespace.
pub(super) const VC_NS: &str = "http://www.w3.org/2007/XMLSchema-versioning";

/// XSD 1.1 conditional inclusion (§4.2.1 "Conditional inclusion"): a schema element carrying
/// `vc:minVersion`/`maxVersion`/`typeAvailable`/`typeUnavailable`/`facetAvailable`/`facetUnavailable`
/// is *effective* only when **every** such condition holds for this processor (which supports XSD
/// 1.1); otherwise the element — and its whole subtree — is pruned before any structural check, so
/// e.g. a hypothetical future construct guarded by `vc:minVersion="5.0"` is simply ignored (XSTS
/// saxonData/VC/vc003, vc011). Availability is decided over the built-in XSD types/facets exemel
/// knows; a `QName` that is not a known built-in counts as unavailable.
pub(super) fn vc_excluded(node: SchemaRef<'_>) -> bool {
    // XSD 1.0 sources are filtered against 1.0 before loading and hide the already-evaluated guards.
    // Remaining guards belong to the XSD 1.1 view.
    vc_excluded_versioned(node, 1.1)
}

/// Like [`vc_excluded`] but decides conditional inclusion against the processor version `supported`
/// (`1.0` or `1.1`), so an XSD 1.0 compile prunes a construct guarded by `vc:minVersion="1.1"` or
/// `vc:facetAvailable="xs:assertion"` (a 1.1-only facet) — XSTS saxonData/VC/vc001, vc024.
pub(super) fn vc_excluded_versioned(node: SchemaRef<'_>, supported: f64) -> bool {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When VC_NS is absent from the document interner no attribute can use it, so the complete attribute scan also returns false")]
    !uses_vc_namespace(node) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    for a in node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
    {
        if a.namespace_uri() != Some(VC_NS) {
            continue;
        }
        let val = a.string_value();
        let excluded = match a.local_name() {
            // minVersion: effective iff supported >= value; maxVersion: iff supported < value.
            Some("minVersion") => val.trim().parse::<f64>().is_ok_and(|v| supported < v),
            Some("maxVersion") => val.trim().parse::<f64>().is_ok_and(|v| supported >= v),
            // typeAvailable: effective iff all listed types available; typeUnavailable: iff at least
            // one is unavailable (so excluded iff all are available).
            Some("typeAvailable") => !val
                .split_whitespace()
                .all(|q| vc_qname_is(node, q, false, supported)),
            Some("typeUnavailable") => val
                .split_whitespace()
                .all(|q| vc_qname_is(node, q, false, supported)),
            Some("facetAvailable") => !val
                .split_whitespace()
                .all(|q| vc_qname_is(node, q, true, supported)),
            Some("facetUnavailable") => val
                .split_whitespace()
                .all(|q| vc_qname_is(node, q, true, supported)),
            _ => false,
        };
        if excluded {
            return true;
        }
    }
    false
}

/// Whether the source of `node` interns the versioning namespace.
///
/// Every name in that namespace refers to its interned URI, so `false` rules out any `vc:` attribute.
// #[gamma::skip(fn_value.bool_true, tag="equivalent", reason="This only bypasses the no-versioning-name fast path; all downstream tests still require attributes in the interned VC namespace, which cannot match if that URI is absent.")]
fn uses_vc_namespace(node: SchemaRef<'_>) -> bool {
    crate::dom::NodeSource::interner(node.document())
        .get(VC_NS)
        .is_some()
}

/// Whether a versioning `QName` names a built-in XSD type (`facet == false`) or a known XSD facet
/// (`facet == true`): the prefix must resolve to the XSD namespace and the local name must be one
/// exemel recognizes.
pub(super) fn vc_qname_is(node: SchemaRef<'_>, qname: &str, facet: bool, supported: f64) -> bool {
    let (prefix, local) = split_qname(qname);
    if node.namespace_for_prefix(prefix) != Some(XSD_NS) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    if facet {
        // `assertion` and `explicitTimezone` are XSD 1.1-only facets: unavailable to a 1.0 processor.
        if supported < 1.1 && matches!(local, "assertion" | "explicitTimezone") {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
        is_facet(local)
    } else {
        if local == "anyType" {
            return true;
        }
        if local == "error" {
            return supported >= 1.1;
        }
        // `anyAtomicType`, `dateTimeStamp`, `dayTimeDuration`, `yearMonthDuration` are 1.1-only types.
        if supported < 1.1
            && matches!(
                local,
                "anyAtomicType" | "dateTimeStamp" | "dayTimeDuration" | "yearMonthDuration"
            )
        {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
        !matches!(
            BuiltIn::resolve(local),
            BuiltIn::Unsupported | BuiltIn::Error
        )
    }
}

pub(super) fn attr(node: SchemaRef<'_>, name: &str) -> Option<CompactString> {
    node.as_element()?.attribute(name).map(|value| {
        let value = value.as_ref();
        CompactString::from(
            if matches!(
                name,
                "use"
                    | "form"
                    | "elementFormDefault"
                    | "attributeFormDefault"
                    | "processContents"
                    | "minOccurs"
                    | "maxOccurs"
            ) {
                value.trim_matches(
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The trim pattern is an unordered character membership set.")]
                    [' ', '\t', '\r', '\n'],
                )
            } else {
                value
            },
        )
    })
}

pub(super) fn local_ref(name: &str) -> &str {
    local_name(name)
}

/// A structural fingerprint of a schema document: its `targetNamespace` plus every element's local
/// name and `name`/`ref`/`type`/`base` attributes in reverse-sibling depth-first order. Two documents with the same
/// signature are treated as the same document when assembling the schema (so a circular reference
/// back to the main document does not load and double-count it). Distinct files with identical
/// content share a signature — harmless here: it only ever *under*-counts, never rejecting a valid
/// schema.
pub(super) fn document_signature(doc: &dyn Navigator) -> String {
    let mut signature = String::new();
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "default_after still performs the complete signature-building visit; its discarded result cannot affect the populated string.")]
    visit_signature(doc, |part| {
        signature.push_str(part);
        true
    });
    signature
}

pub(super) fn document_signature_matches(doc: &dyn Navigator, mut signature: &str) -> bool {
    visit_signature(doc, |part| {
        if let Some(rest) = signature.strip_prefix(part) {
            signature = rest;
            true
        } else {
            false
        }
    }) && signature.is_empty()
}

fn visit_signature(doc: &dyn Navigator, mut visit: impl FnMut(&str) -> bool) -> bool {
    let Some(root) = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return true;
    };
    if let Some(namespace) = attr(root, "targetNamespace")
        && !visit(&namespace)
    {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    let mut node = root;
    // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "The traversal loop exits only through function-level returns; its never-produced expression value cannot be negated")]
    loop {
        if !visit("\u{1}")
            || !visit(node.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The traversal starts at an element and moves only to element children or element siblings, which always have a local name")]
                "",
            ))
        {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
        for a in ["name", "ref", "type", "base"] {
            if let Some(value) = attr(node, a)
                && (!visit("\u{2}") || !visit(&value))
            {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                    false;
            }
        }
        if let Some(child) = node.child_elements().last() {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting the child descent repeatedly revisits the same signature node")]
            node = child.as_node();
            continue;
        }
        // Every visited node descends from `root`, so the climb reaches it.
        let Some(sibling) = iter::successors(Some(node), |n| n.parent())
            .take_while(|&n| n != root)
            .find_map(|n| {
                iter::successors(n.prev_sibling(), |s| s.prev_sibling())
                    .find(|s| s.kind() == NodeKind::Element)
            })
        else {
            return true;
        };
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting sibling advancement repeatedly revisits the same signature subtree")]
        node = sibling;
    }
}

/// XSD 1.1 conditional-inclusion (§4.2.1) attribute values must be well-formed even though this
/// processor supports 1.1 and therefore includes the guarded element: `vc:minVersion`/`maxVersion`
/// are `xs:decimal`, and `vc:typeAvailable`/`typeUnavailable`/`facetAvailable`/`facetUnavailable`
/// are whitespace-separated lists of `QName`s whose prefixes must be in scope (XSTS
/// saxonData/VC/vc901, vc904, vc905).
pub(super) fn check_vc_attributes(node: SchemaRef<'_>, ctx: &Ctx) {
    // Conditional-inclusion (`vc:`) attribute values are validated only under XSD 1.1, which
    // recognizes the versioning namespace; under XSD 1.0 they are ignored foreign-namespace
    // attributes and impose no constraint (XSTS saxonData/VC/vc902 is valid in 1.0). An excluded
    // element's subtree is pruned, so its guards are not evaluated.
    if (
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Without the VC URI in the interner no attribute can have that expanded namespace, so the complete attribute loop contributes no diagnostics")]
        ctx.version() != crate::xsd::schema_options::SchemaVersion::Xsd11
            || !uses_vc_namespace(node)
    ) || vc_excluded(node)
    {
        return;
    }
    for a in node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
    {
        if a.namespace_uri() != Some(VC_NS) {
            continue;
        }
        let val = a.string_value();
        match a.local_name() {
            Some(name @ ("minVersion" | "maxVersion")) => {
                if BuiltIn::Decimal.validate_lexical(val.trim()).is_err() {
                    ctx.error(format!(
                        "vc:{name} value {:?} is not a valid decimal",
                        val.trim()
                    ));
                }
            }
            Some(
                name
                @ ("typeAvailable" | "typeUnavailable" | "facetAvailable" | "facetUnavailable"),
            ) => {
                for token in val.split_whitespace() {
                    if BuiltIn::QName.validate_lexical(token).is_err() {
                        ctx.error(format!("vc:{name} value {token:?} is not a valid QName"));
                    } else if let Some((prefix, _)) = token.split_once(':')
                        && !prefix.is_empty()
                        && prefix != "xml"
                        && node.namespace_for_prefix(Some(prefix)).is_none()
                    {
                        ctx.error(format!(
                            "vc:{name} uses undeclared namespace prefix {prefix:?}"
                        ));
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn campaign_token_attributes_trim_all_xml_whitespace_without_admitting_foreign_elements() {
        for reference in ["&#9;", "&#13;", "&#10;"] {
            let doc = parse(&format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:f="urn:foreign"><f:element/><xs:element use="{reference}required{reference}" id="{reference}kept{reference}"/></xs:schema>"#
            ));
            let doc: &dyn Navigator = &doc;
            let root = doc.root().child_elements().next().unwrap().as_node();
            let foreign = root.child_elements().next().unwrap().as_node();
            let children = xsd_children(root).collect::<Vec<_>>();
            assert_eq!(children.len(), 1);
            assert!(!is_xsd(foreign, "element"));
            assert_eq!(attr(children[0], "use").as_deref(), Some("required"));
            assert_ne!(attr(children[0], "id").as_deref(), Some("kept"));
        }
    }

    #[test]
    fn campaign_version_guards_ignore_foreign_attributes_but_reject_unbound_qname_prefixes() {
        let document = parse(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}" minVersion="bad" vc:typeUnavailable="p:int"/>"#
        ));
        let mut ctx = super::super::test_support::empty_ctx(vec![document]);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd11);
        let node = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        check_vc_attributes(node, &ctx);
        let errors = ctx.errors.borrow();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("undeclared namespace prefix"));
    }

    #[test]
    fn campaign_xml_qname_prefix_is_reserved_even_when_a_provider_undeclares_it() {
        let source = crate::xsd::schema_size::mutation_source(24);
        let mut ctx = super::super::test_support::empty_ctx(Vec::new());
        ctx.docs.push(Box::new(source));
        ctx.doc_effective_ns.push(None);
        ctx.options = ctx.options.with_version(crate::xsd::SchemaVersion::Xsd11);
        let node = ctx.doc(0).root().child_elements().next().unwrap().as_node();
        assert!(node.namespace_for_prefix(Some("xml")).is_none());
        check_vc_attributes(node, &ctx);
        assert!(ctx.errors.borrow().is_empty(), "{:?}", ctx.errors.borrow());
    }

    #[test]
    fn latest_vc_validation_skips_ignored_versions_and_excluded_nodes() {
        for (attributes, version, errors) in [
            (
                r#"vc:minVersion="bad""#,
                crate::xsd::SchemaVersion::Xsd10,
                0,
            ),
            (
                r#"vc:minVersion="2" vc:typeAvailable="p:bad""#,
                crate::xsd::SchemaVersion::Xsd11,
                0,
            ),
            (
                r#"vc:minVersion="bad""#,
                crate::xsd::SchemaVersion::Xsd11,
                1,
            ),
        ] {
            let document = parse(&format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}" {attributes}/>"#
            ));
            let mut ctx = super::super::test_support::empty_ctx(vec![document]);
            ctx.options = ctx.options.with_version(version);
            let node = ctx.doc(0).root().child_elements().next().unwrap().as_node();
            check_vc_attributes(node, &ctx);
            assert_eq!(ctx.errors.borrow().len(), errors);
        }
    }

    // coverage:off -- test resolver refuses all locations; these fixtures have no external links.
    fn no_resolve(_: &str) -> Option<String> {
        None
    }
    // coverage:on

    fn parse(xml: &str) -> Document {
        Document::parse(StringEventReader::from_str(xml)).unwrap()
    }

    #[test]
    fn latest_availability_guards_distinguish_versions_types_and_facets() {
        for (attribute, value, version, excluded) in [
            ("typeAvailable", "xs:int", 1.1, false),
            ("typeAvailable", "xs:dateTimeStamp", 1.0, true),
            ("typeAvailable", "xs:dateTimeStamp", 1.1, false),
            ("typeUnavailable", "xs:dateTimeStamp", 1.0, false),
            ("typeUnavailable", "xs:dateTimeStamp", 1.1, true),
            ("facetAvailable", "xs:explicitTimezone", 1.0, true),
            ("facetAvailable", "xs:explicitTimezone", 1.1, false),
            ("facetUnavailable", "xs:explicitTimezone", 1.0, false),
            ("facetUnavailable", "xs:explicitTimezone", 1.1, true),
            ("facetAvailable", "xs:minLength unknown", 1.1, true),
            ("typeUnavailable", "xs:int unknown", 1.1, false),
            ("facetUnavailable", "xs:minLength unknown", 1.1, false),
            ("facetUnavailable", "xs:minLength", 1.1, true),
            ("typeAvailable", "other:int", 1.1, true),
            ("facetAvailable", "other:minLength", 1.1, true),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}" xmlns:other="urn:other"><xs:element name="r" vc:{attribute}="{value}"/></xs:schema>"#
            );
            let doc = parse(&source);
            assert_eq!(
                vc_excluded_versioned(
                    NodeRef::new(&doc as &dyn Navigator, child(&doc, 0)),
                    version
                ),
                excluded,
                "{attribute}={value}, {version}"
            );
        }
        let doc = parse(&format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="urn:t"><xs:element name="a" type="xs:string"/><xs:element name="b"><xs:complexType><xs:sequence><xs:element ref="a"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#
        ));
        let signature = document_signature(&doc);
        assert!(document_signature_matches(&doc, &signature));
        assert!(!document_signature_matches(&doc, ""));
        assert!(!document_signature_matches(
            &doc,
            &format!("{signature}extra")
        ));
        let mut parts = Vec::new();
        assert!(visit_signature(&doc, |part| {
            parts.push(part.to_string());
            true
        }));
        assert_eq!(
            parts,
            [
                "urn:t",
                "\u{1}",
                "schema",
                "\u{1}",
                "element",
                "\u{2}",
                "b",
                "\u{1}",
                "complexType",
                "\u{1}",
                "sequence",
                "\u{1}",
                "element",
                "\u{2}",
                "a",
                "\u{1}",
                "element",
                "\u{2}",
                "a",
                "\u{2}",
                "xs:string",
            ]
        );
    }

    /// The `n`th child element of the document element.
    fn child(doc: &dyn Navigator, n: usize) -> NodeHandle {
        doc.node(doc.document_element_handle().unwrap())
            .expect("retained source position")
            .child_elements()
            .nth(n)
            .unwrap()
            .as_node()
            .handle()
    }

    /// Conditional inclusion looks only at attributes in the versioning namespace: a same-named
    /// attribute in any other namespace is an ordinary foreign attribute and prunes nothing.
    #[test]
    fn only_versioning_namespace_attributes_decide_conditional_inclusion() {
        let doc = parse(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"
                          xmlns:other="urn:other">
              <xs:element name="foreign" other:maxVersion="1.0"/>
              <xs:element name="atmax" vc:maxVersion="1.1"/>
              <xs:element name="atmin" vc:minVersion="1.1"/>
              <xs:element name="unversioned"/>
            </xs:schema>"#,
        );
        let (foreign, atmax, atmin) = (child(&doc, 0), child(&doc, 1), child(&doc, 2));

        assert!(
            !vc_excluded(NodeRef::new(&doc as &dyn Navigator, foreign)),
            "an `other:maxVersion` is not a versioning guard"
        );
        assert!(
            vc_excluded(NodeRef::new(&doc as &dyn Navigator, atmax)),
            "maxVersion is exclusive: a 1.1 processor prunes vc:maxVersion=\"1.1\""
        );
        assert!(
            !vc_excluded(NodeRef::new(&doc as &dyn Navigator, atmin)),
            "minVersion is inclusive: a 1.1 processor keeps vc:minVersion=\"1.1\""
        );

        assert!(
            !vc_excluded_versioned(NodeRef::new(&doc as &dyn Navigator, atmax), 1.0),
            "a 1.0 processor is below the maximum, so the element stays"
        );
        assert!(
            vc_excluded_versioned(NodeRef::new(&doc as &dyn Navigator, atmin), 1.0),
            "a 1.0 processor is below the minimum, so the element is pruned"
        );

        // The pruning is visible through the child walk the parser actually uses.
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let kept: Vec<&str> = xsd_children(NodeRef::new(&doc as &dyn Navigator, root))
            .filter_map(|c| attr(c, "name"))
            .map(|n| match n.as_str() {
                "foreign" => "foreign",
                "atmax" => "atmax",
                "atmin" => "atmin",
                _ => {
                    assert_eq!(n, "unversioned");
                    "unversioned"
                }
            })
            .collect();
        assert_eq!(kept, ["foreign", "atmin", "unversioned"]);
    }

    /// An empty `vc:typeAvailable` lists no types, so every one of them is trivially available and
    /// the element is kept.
    #[test]
    fn an_empty_availability_list_excludes_nothing() {
        let doc = parse(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
              <xs:element name="a" vc:typeAvailable=""/>
              <xs:element name="b" vc:typeUnavailable=""/>
            </xs:schema>"#,
        );
        assert!(!vc_excluded(NodeRef::new(
            &doc as &dyn Navigator,
            child(&doc, 0)
        )));
        assert!(
            vc_excluded(NodeRef::new(&doc as &dyn Navigator, child(&doc, 1))),
            "`typeUnavailable` with nothing unavailable is vacuously satisfied, so it prunes"
        );
    }

    /// A versioning `QName` names a built-in only when its prefix resolves to the XSD namespace,
    /// and the 1.1-only names are unavailable to a 1.0 processor but available to a 1.1 one.
    #[test]
    fn availability_is_decided_by_namespace_and_processor_version() {
        let doc = parse(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:other="urn:other">
              <xs:element name="e"/>
            </xs:schema>"#,
        );
        let e = child(&doc, 0);

        assert!(
            !vc_qname_is(
                NodeRef::new(&doc as &dyn Navigator, e),
                "other:string",
                false,
                1.1
            ),
            "`string` in a foreign namespace is not the XSD built-in"
        );
        assert!(
            !vc_qname_is(
                NodeRef::new(&doc as &dyn Navigator, e),
                "string",
                false,
                1.1
            ),
            "no default namespace is in scope"
        );
        assert!(vc_qname_is(
            NodeRef::new(&doc as &dyn Navigator, e),
            "xs:string",
            false,
            1.1
        ));
        assert!(!vc_qname_is(
            NodeRef::new(&doc as &dyn Navigator, e),
            "xs:noSuchType",
            false,
            1.1
        ));

        for name in [
            "anyAtomicType",
            "dateTimeStamp",
            "dayTimeDuration",
            "yearMonthDuration",
        ] {
            let q = format!("xs:{name}");
            assert!(
                vc_qname_is(NodeRef::new(&doc as &dyn Navigator, e), &q, false, 1.1),
                "{name} exists in 1.1"
            );
            assert!(
                !vc_qname_is(NodeRef::new(&doc as &dyn Navigator, e), &q, false, 1.0),
                "{name} is 1.1-only"
            );
        }
        assert!(
            vc_qname_is(
                NodeRef::new(&doc as &dyn Navigator, e),
                "xs:string",
                false,
                1.0
            ),
            "a 1.0 processor still has the 1.0 built-ins"
        );

        assert!(!vc_qname_is(
            NodeRef::new(&doc as &dyn Navigator, e),
            "other:minLength",
            true,
            1.1
        ));
        assert!(vc_qname_is(
            NodeRef::new(&doc as &dyn Navigator, e),
            "xs:minLength",
            true,
            1.0
        ));
        for name in ["assertion", "explicitTimezone"] {
            let q = format!("xs:{name}");
            assert!(
                vc_qname_is(NodeRef::new(&doc as &dyn Navigator, e), &q, true, 1.1),
                "{name} exists in 1.1"
            );
            assert!(
                !vc_qname_is(NodeRef::new(&doc as &dyn Navigator, e), &q, true, 1.0),
                "{name} is a 1.1-only facet"
            );
        }
    }

    /// `vc:` attribute values are only checked in the versioning namespace, and the diagnostic
    /// quotes the value that was actually written.
    #[test]
    fn versioning_attribute_values_are_checked_only_in_the_versioning_namespace() {
        let ok = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:other="urn:other">
              <xs:element name="e" other:minVersion="not-a-decimal" other:typeAvailable="nope:q"/>
            </xs:schema>"#,
            &no_resolve,
        );
        assert!(
            ok.is_ok(),
            "foreign attributes impose no versioning constraint: {ok:?}"
        );

        let err = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
              <xs:element name="e" vc:minVersion=""/>
            </xs:schema>"#,
            &no_resolve,
        )
        .unwrap_err();
        assert!(
            err.contains(r#"vc:minVersion value "" is not a valid decimal"#),
            "the empty value is reported verbatim: {err}"
        );
    }

    /// The signature must separate what it concatenates, and must carry the target namespace, each
    /// element's name, and each of the four identifying attributes.
    #[test]
    fn the_document_signature_distinguishes_every_component_it_records() {
        let sig = |xml: &str| document_signature(&parse(xml));

        assert_eq!(
            document_signature(&Document::new().unwrap()),
            "",
            "no document element, no signature"
        );

        assert_ne!(
            sig(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a"/>"#
            ),
            sig(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"/>"#
            ),
            "the target namespace is part of the signature"
        );

        assert_ne!(
            sig("<r><a/></r>"),
            sig("<r><b/></r>"),
            "element local names are part of the signature"
        );

        // Same concatenated text, different shape: only the element separator tells them apart.
        assert_ne!(
            sig("<r><ab/></r>"),
            sig("<r><a><b/></a></r>"),
            "elements must be separated so a nested pair is not the same as one longer name"
        );

        for a in ["name", "ref", "type", "base"] {
            let one = format!("<r><e {a}=\"x\"/></r>");
            let two = format!("<r><e {a}=\"y\"/></r>");
            assert_ne!(
                sig(&one),
                sig(&two),
                "the `{a}` attribute is part of the signature"
            );
            assert_ne!(
                sig(&one),
                sig("<r><e/></r>"),
                "a missing `{a}` differs from a present one"
            );
        }

        // Same concatenated values, different attributes: only the value separator tells them apart.
        assert_ne!(
            sig(r#"<r><e name="ab"/></r>"#),
            sig(r#"<r><e name="a" ref="b"/></r>"#),
            "attribute values must be separated from one another"
        );
    }

    #[test]
    fn signature_matching_preserves_traversal_and_compares_the_complete_signature() {
        let documents = vec![
            parse(
                r#"<r targetNamespace="urn:a"><a name="A"><c base="C"/></a><!--ignored--><b ref="B" type="T"/></r>"#,
            ),
            parse(
                r#"<r targetNamespace="urn:a"><b ref="B" type="T"/><a name="A"><c base="C"/></a></r>"#,
            ),
            parse(
                r#"<r targetNamespace="urn:b"><a name="A"><c base="C"/></a><b ref="B" type="T"/></r>"#,
            ),
            parse(
                r#"<r targetNamespace="urn:a"><a name="A"><c base="Changed"/></a><b ref="B" type="T"/></r>"#,
            ),
            parse("<r/>"),
            Document::new().unwrap(),
        ];
        assert_eq!(
            document_signature(&documents[0]),
            "urn:a\u{1}r\u{1}b\u{2}B\u{2}T\u{1}a\u{2}A\u{1}c\u{2}C"
        );
        for expected in &documents {
            let signature = document_signature(expected);
            for document in &documents {
                assert_eq!(
                    document_signature_matches(document, &signature),
                    document_signature(document) == signature
                );
            }
            assert!(!document_signature_matches(
                expected,
                &format!("{signature}extra")
            ));
            if !signature.is_empty() {
                assert!(!document_signature_matches(
                    expected,
                    &signature[..signature.len() - 1]
                ));
            }
        }
    }
}
