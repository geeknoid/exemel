//! Wildcard (`xs:any`/`xs:anyAttribute`) matching against instance content and attributes.

use super::super::expanded_key::ExpandedKey;
use super::super::is_xsi_attribute;
use super::super::model::{
    ComplexType, DerivationSet, ElementDecl, Group, NotQName, OpenContent, ProcessContents,
    TypeRef, Wildcard, WildcardNs,
};
use super::super::schema::Schema;
use super::super::schema::expanded_key;
use super::{Checker, Path, ValidationErrorCategory};
use crate::dom::NodeRef;
use crate::dom::{Navigator, NodeHandle};
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

/// Whether a wildcard permits an attribute/element in namespace `ns`.
pub(super) fn wildcard_allows(w: &Wildcard, ns: Option<&str>, target_ns: Option<&str>) -> bool {
    match &w.namespace {
        WildcardNs::Any => true,
        WildcardNs::Other => ns.is_some() && ns != target_ns,
        WildcardNs::List(list) => list.iter().any(|allowed| allowed.as_deref() == ns),
        WildcardNs::NotList(list) => !list.iter().any(|blocked| blocked.as_deref() == ns),
    }
}

/// Which kind of declaration an element/attribute wildcard is matching, for resolving
/// `notQName="##defined"` (a global element vs a global attribute).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WildKind {
    Element,
    Attribute,
}

pub(super) fn wildcard_allows_key(
    w: &Wildcard,
    key: &str,
    schema: &Schema,
    kind: WildKind,
    siblings: &BTreeSet<String>,
) -> bool {
    let ns = key
        .rsplit_once('\u{1f}')
        .and_then(|(ns, _)| (!ns.is_empty()).then_some(ns));
    if !wildcard_allows(w, ns, schema.target_namespace.as_deref()) {
        return false;
    }
    for blocked in &w.not_qnames {
        match blocked {
            NotQName::QName(qname) if qname == key => return false,
            NotQName::Defined => {
                let defined = match kind {
                    WildKind::Element => schema.element_by_key(key).is_some(),
                    WildKind::Attribute => schema.global_attributes.contains(key),
                };
                if defined {
                    return false;
                }
            }
            NotQName::DefinedSibling if siblings.contains(key) => return false,
            _ => {}
        }
    }
    true
}

pub(super) fn wildcards_overlap(a: &Wildcard, b: &Wildcard, schema: &Schema) -> bool {
    use WildcardNs::{Any, List, NotList, Other};
    match (&a.namespace, &b.namespace) {
        // `##any`, two `##other`s, and any pairing that involves at least one `notNamespace` (which
        // admits infinitely many namespaces) against a non-`List` all intersect non-emptily.
        (Any, _) | (_, Any) | (Other | NotList(_), Other | NotList(_)) => true,
        (List(list), Other) | (Other, List(list)) => list
            .iter()
            .any(|ns| ns.is_some() && ns.as_deref() != schema.target_namespace.as_deref()),
        (List(a), List(b)) => a.iter().any(|ns| b.contains(ns)),
        // `List(l)` (only the named namespaces) overlaps `notNamespace(n)` (every namespace except
        // those in `n`) iff some listed namespace is *not* excluded — so `##local` (List[absent])
        // and `notNamespace="##local"` (NotList[absent]) are disjoint (XSTS Wild/wild049,wild050).
        (List(l), NotList(n)) | (NotList(n), List(l)) => l.iter().any(|ns| !n.contains(ns)),
    }
}

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn reject_undeclared_attributes(
        &mut self,
        node: NodeRef<'a, N>,
        declared: Option<&ComplexType>,
        wildcard: Option<&Wildcard>,
        path: Path<'_>,
    ) {
        // `##definedSibling` cannot exclude anything on this path: an attribute whose expanded name
        // matches a sibling declaration is accepted by the `allowed` match below and never reaches
        // the wildcard, so the exclusion set is always empty here.
        const NO_SIBLINGS: &BTreeSet<String> = &BTreeSet::new();
        let Some(element) = node
            .as_element()
            .filter(|element| element.first_attribute().is_some())
        else {
            return;
        };
        let siblings = NO_SIBLINGS;
        let mut problems: Vec<String> = Vec::new();
        for a in element.attributes().map(crate::dom::AttributeRef::as_node) {
            let ns = a.namespace_uri();
            let local = a.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Validated AttributeRef nodes always supply a nonempty local name, so this fallback is unreachable")]
                "",
            );
            if is_xsi_attribute(ns, local) {
                continue;
            }
            if declared.is_some_and(|ct| {
                if let Some(index) = self.schema.attribute_index(ct) {
                    index
                        .find(&ct.attributes, ns, local)
                        .is_some_and(|slot| !ct.attributes[slot].prohibited)
                } else {
                    ct.attributes.iter().any(|decl| {
                        !decl.prohibited && decl.namespace.as_deref() == ns && decl.name == local
                    })
                }
            }) {
                continue;
            }
            // A no-namespace attribute may be permitted by an anyAttribute wildcard; a
            // foreign-namespace attribute is permitted only by a wildcard. The wildcard's
            // `notQName` exclusions (accumulated across attribute-group intersection) apply too.
            if let Some(w) = wildcard {
                let key = ExpandedKey::new(ns, local);
                if wildcard_allows_key(w, &key, self.schema, WildKind::Attribute, siblings) {
                    // A skip wildcard does not ·assess· the attribute, so it has no typed value
                    // (an identity-constraint field selecting it is invalid; XSTS idZ015).
                    if w.process == ProcessContents::Skip {
                        self.skipped_attributes
                            .insert(a.handle(), ProcessContents::Skip);
                    } else if w.process == ProcessContents::Strict
                        && !self.schema.global_attributes.contains(key.as_str())
                    {
                        // A `strict` attribute wildcard requires the matched attribute to resolve to
                        // a global attribute declaration (XSTS ComplexType_w3c/ctL020).
                        problems.push(format!(
                            "attribute '{local}' matched by a strict wildcard has no global declaration"
                        ));
                    } else if let Some(decl) = {
                        let schema = self.schema;
                        schema.global_attribute_decls.get(key.as_str())
                    } {
                        // `strict`/`lax`: ·assess· the matched attribute against its global
                        // declaration (XSTS DataTypes_w3c/dateTime013, duration028).
                        self.check_attribute_value(a, decl, path);
                    } else {
                        // A strict match has a global declaration, so this wildcard is lax.
                        self.skipped_attributes
                            .insert(a.handle(), ProcessContents::Lax);
                    }
                    continue;
                }
            }
            if ns.is_none() {
                problems.push(format!("undeclared attribute '{local}'"));
            } else {
                problems.push(format!(
                    "attribute '{local}' from a foreign namespace is not allowed"
                ));
            }
        }
        for p in problems {
            self.err(ValidationErrorCategory::Attribute, path, &p);
        }
    }

    pub(super) fn child_allowed_by_wildcard(&self, w: &Wildcard, child: NodeRef<'a, N>) -> bool {
        let local = child.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="Every caller passes a child collected by child_elements, or an assigned content-model child derived from that same element-only sequence. An element always has a local name, so this fallback is unreachable.")]
            "",
        );
        self.key_allowed_by_wildcard(w, &ExpandedKey::new(child.namespace_uri(), local))
    }

    /// Whether an element child whose expanded-name key is `key` is allowed by `w`.
    fn key_allowed_by_wildcard(&self, w: &Wildcard, key: &str) -> bool {
        wildcard_allows_key(w, key, self.schema, WildKind::Element, self.sibling_names())
    }

    /// The governing type of an element that matched a content wildcard, as a named reference: the
    /// `xsi:type` override if present and in scope, else the type of the matching global element
    /// declaration. Returns `None` when there is no governing type or it is an inline (unnamed)
    /// type, in which case the tighter-EDC derivation check is skipped.
    pub(super) fn wildcard_governing_type(
        &self,
        child: NodeRef<'a, N>,
        key: &str,
    ) -> Option<TypeRef> {
        if let Some(xsi) = Self::xsi_type(child).filter(|x| self.qname_type_in_scope(child, x)) {
            return Some(Self::xsi_type_reference(child, &xsi));
        }
        match &self.schema.element_by_key(key)?.type_ref {
            reference @ TypeRef::Named { .. } => Some(reference.clone()),
            TypeRef::Inline(_) => None,
        }
    }

    pub(super) fn validate_wildcard_child(
        &mut self,
        w: &Wildcard,
        child: NodeRef<'a, N>,
        name: &str,
        child_path: Path<'_>,
        path: Path<'_>,
    ) {
        let key = expanded_key(child.namespace_uri(), name);
        match w.process {
            ProcessContents::Skip => {
                self.skipped_subtrees.insert(child.handle());
            }
            ProcessContents::Lax => {
                // Copied out of `self` so the declaration's borrow is the schema's rather than this
                // call's, since assessment needs `&mut self`.
                let schema = self.schema;
                if let Some(global) = schema.element_by_key(&key) {
                    self.check_element(child, global, child_path);
                } else {
                    // Lax assessment without a declaration uses anyType, whose lax wildcards
                    // still assess declared descendants and attributes. An xsi:type is checked
                    // by the ordinary element path, including unknown and abstract types.
                    if Self::xsi_type(child).is_none() {
                        self.lax_elements.insert(child.handle());
                    }
                    let decl = ElementDecl {
                        name: CompactString::from(name),
                        namespace: child.namespace_uri().map(Arc::from),
                        type_ref: TypeRef::Inline(Box::new(
                            super::super::model::TypeDef::Complex(self.ur_any_type()),
                        )),
                        implicit_any_type: true,
                        nillable: false,
                        is_abstract: false,
                        fixed: None,
                        default: None,
                        substitution_group: Vec::new(),
                        block: DerivationSet::default(),
                        constraints: Vec::new(),
                        alternatives: Vec::new(),
                        reference:
                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This transient lax declaration is assessed directly, not stored as a particle; its reference flag is never read.")]
                        false,
                        recursive:
                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This transient lax declaration is assessed directly, not stored as a particle; its recursive flag is never read.")]
                        false,
                    };
                    self.check_element(child, &decl, child_path);
                }
            }
            ProcessContents::Strict => {
                let schema = self.schema;
                if let Some(global) = schema.element_by_key(&key) {
                    self.check_element(child, global, child_path);
                } else if let Some(xsi) =
                    Self::xsi_type(child).filter(|x| self.qname_type_in_scope(child, x))
                {
                    // A strict-wildcard element with no declaration but an `xsi:type` that resolves is
                    // strictly assessed against that type (XSD cvc-assess-elt; XSTS
                    // Additional_w3c/addB116, test75092).
                    let decl = ElementDecl {
                        name: CompactString::from(name),
                        namespace: child.namespace_uri().map(Arc::from),
                        type_ref: Self::xsi_type_reference(child, &xsi),
                        // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="This declaration exists only after a resolvable xsi:type was found on the same immutable child. Assessment and PSVI therefore always use that explicit xsi:type, irrespective of the implicit marker; its blocking set is empty and the skipped reference check repeats the already-proven resolution.")]
                        implicit_any_type: false,
                        nillable: false,
                        is_abstract: false,
                        fixed: None,
                        default: None,
                        substitution_group: Vec::new(),
                        block: DerivationSet::default(),
                        constraints: Vec::new(),
                        alternatives: Vec::new(),
                        reference:
                        // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="This strict-wildcard synthetic declaration is passed directly to check_element, never stored as a content-model particle. Only a particle's own reference flag is read by flattening or substitution matching.")]
                        false,
                        recursive:
                        // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="This strict-wildcard synthetic declaration is assessed directly and is never a particle placeholder. Recursive matching reads flags on child particles, not this declaration's recursive flag.")]
                        false,
                    };
                    self.check_element(child, &decl, child_path);
                } else {
                    self.err(
                        ValidationErrorCategory::MissingDeclaration,
                        path,
                        &format!("element '{name}' has no declaration for strict wildcard"),
                    );
                }
            }
        }
    }

    pub(super) fn open_content_structural_match(
        &self,
        group: &Group,
        children: &[(NodeHandle, &str, CompactString)],
        open: &OpenContent,
    ) -> bool {
        let mut out = Vec::with_capacity(children.len());
        self.assign_open_content(group, children, open, &mut out)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assert_is_empty,
        reason = "skip wildcard must produce no assessment findings"
    )]
    #[test]
    fn campaign_lax_undeclared_children_with_xsi_controls_are_not_marked_untyped_or_nillable() {
        let schema = Schema::new();
        for (attributes, text, errors) in [
            (
                "xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='false'",
                "",
                1,
            ),
            (
                "xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xmlns:xs='http://www.w3.org/2001/XMLSchema' xsi:type='xs:int'",
                "1",
                0,
            ),
        ] {
            let xml = format!("<r {attributes}>{text}</r>");
            let doc = crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(&xml),
            )
            .expect("document");
            let root = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .expect("root")
                .as_node();
            let mut checker = Checker::new(&schema, &doc);
            let wildcard = Wildcard {
                namespace: WildcardNs::Any,
                process: ProcessContents::Lax,
                not_qnames: Vec::new(),
            };
            checker.validate_wildcard_child(&wildcard, root, "r", Path::Root("r"), Path::Root("r"));
            assert_eq!(checker.entries.len(), errors);
            if text == "1" {
                assert!(!checker.lax_elements.contains(&root.handle()));
            }
        }
    }
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_skip_wildcard_never_assesses_globals_and_keeps_all_attribute_handles() {
        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::parse::compile;
        let schema = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="a" type="xs:int"/><xs:attribute name="b" type="xs:int"/></xs:schema>"#, &|_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str(r#"<r a="bad" b="bad"/>"#)).unwrap();
        let node = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        let wildcard = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        checker.reject_undeclared_attributes(node, None, Some(&wildcard), Path::Root("r"));
        assert!(checker.entries.is_empty());
        assert_eq!(checker.skipped_attributes.len(), 2);
    }

    #[test]
    fn mutant_wildcards_overlap_list_list_and_condition() {
        let schema = Schema::new();
        let list_a = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:a".to_string())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let list_b = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:b".to_string())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert!(
            !wildcards_overlap(&list_a, &list_b, &schema),
            "two disjoint List wildcards must not overlap"
        );
        let list_c = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:a".to_string()), Some("urn:c".to_string())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert!(
            wildcards_overlap(&list_a, &list_c, &schema),
            "two List wildcards sharing urn:a must overlap"
        );
    }

    #[test]
    fn wildcard_overlap_obeys_other_and_not_namespace_sets() {
        let mut schema = Schema::new();
        schema.target_namespace = Some("urn:t".into());
        let other = Wildcard {
            namespace: WildcardNs::Other,
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let target_and_local = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:t".into()), None]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert!(!wildcards_overlap(&target_and_local, &other, &schema));

        let listed = Wildcard {
            namespace: WildcardNs::List(vec![Some("urn:a".into()), Some("urn:b".into())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        let not_a = Wildcard {
            namespace: WildcardNs::NotList(vec![Some("urn:a".into())]),
            process: ProcessContents::Skip,
            not_qnames: Vec::new(),
        };
        assert!(wildcards_overlap(&listed, &not_a, &schema));
    }

    /// The declaration synthesised for a strict-wildcard element that carries an `xsi:type` is not
    /// nillable, so `xsi:nil` on such an element is still rejected.
    #[test]
    fn strict_wildcard_xsi_type_declaration_is_not_nillable() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                       <xs:complexType name="T"><xs:sequence/></xs:complexType>
                       <xs:element name="root">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:any processContents="strict"/>
                           </xs:sequence>
                         </xs:complexType>
                       </xs:element>
                     </xs:schema>"#;
        let ok = crate::xsd::validate::validate_for_test(
            xsd,
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><w xsi:type="T"/></root>"#,
            |_| None,
        );
        assert!(
            ok.is_ok(),
            "a strict wildcard child with a resolvable xsi:type is valid: {ok:?}"
        );

        let nilled = crate::xsd::validate::validate_for_test(
            xsd,
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><w xsi:type="T" xsi:nil="true"/></root>"#,
            |_| None,
        );
        let msg = nilled
            .expect_err("xsi:nil on a non-nillable declaration is invalid")
            .to_string();
        assert!(
            msg.contains("xsi:nil is not allowed on a non-nillable element"),
            "expected the non-nillable diagnostic; got {msg:?}"
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn lax_wildcard_records_undeclared_child_without_xsi_type() {
        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::parse::compile;

        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r><unknown/></r>")).unwrap();
        let child = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        let wildcard = Wildcard {
            namespace: WildcardNs::Any,
            process: ProcessContents::Lax,
            not_qnames: Vec::new(),
        };
        checker.validate_wildcard_child(
            &wildcard,
            child,
            "unknown",
            Path::Root("unknown"),
            Path::Root("unknown"),
        );
        assert!(checker.entries.is_empty());
        assert!(checker.lax_elements.contains(&child.handle()));
    }
}
