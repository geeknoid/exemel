//! Element fixed/default, nil, and abstract-type constraints.

use super::namespace_context_guard::NamespaceContextGuard;
use super::*;
use crate::xpath::SharedNamespaces;

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    /// Fixed-value equality that resolves a **union** to its members.
    ///
    /// Each value takes its actual value from its *first* valid member type, so the two are equal
    /// only when they select the same member and are value-equal under it: `fixed="1"` and `true`
    /// both select `xs:boolean`, and `fixed="1.0"` and `1.000` both select `xs:float`, but
    /// `fixed="1.0"` selects `xs:double` while `1` selects the earlier `xs:boolean`, so those
    /// differ. Lists compare their items recursively. Atomic types compare canonical values, with
    /// the prefixes of `fixed` resolved in `namespaces` when it is given
    /// (XSTS `SimpleType_w3c`/stE050, stE054, stE055).
    pub(super) fn fixed_value_equal(
        &self,
        st: &SimpleType,
        fixed: &str,
        actual: &str,
        context: Option<NodeRef<'_, N>>,
        namespaces: Option<&SharedNamespaces>,
    ) -> bool {
        match &st.variety {
            SimpleVariety::List(item) => {
                let item = self.resolve_simple(item);
                let mut expected = split_xml_whitespace(fixed);
                let mut actual = split_xml_whitespace(actual);
                loop {
                    match (expected.next(), actual.next()) {
                        (None, None) => break true,
                        (Some(expected), Some(actual))
                            if self.fixed_value_equal(
                                &item, expected, actual, context, namespaces,
                            ) => {}
                        _ => {
                            break
                        // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "The bool default is exactly false.")]
                        false;
                        }
                    }
                }
            }
            SimpleVariety::Union(members) => {
                let first_valid = |v: &str| {
                    members.iter().position(|m| {
                        self.validate_simple_cached(&self.resolve_simple(m), v, context)
                            .is_ok()
                    })
                };
                let fi = {
                    let _scope = namespaces
                        .map(|ns| NamespaceContextGuard::new(&self.schema_namespaces, ns));
                    first_valid(fixed)
                };
                let (Some(fi), Some(ai)) = (fi, first_valid(actual)) else {
                    return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                };
                fi == ai
                    && self.fixed_value_equal(
                        &self.resolve_simple(&members[fi]),
                        fixed,
                        actual,
                        context,
                        namespaces,
                    )
            }
            SimpleVariety::Atomic(_) if
            // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "Without namespace bindings both branches normalize identically; canonical_atomic delegates to canonical_atomic_in_namespaces with None.")]
            namespaces.is_none() => {
                value_equal(st, fixed, actual, context, self.doc)
            }
            SimpleVariety::Atomic(base) => {
                let ws = effective_white_space(st);
                let fixed = apply_white_space(ws, fixed);
                let actual = apply_white_space(ws, actual);
                facets::canonical_atomic_in_namespaces(*base, &fixed, context, self.doc, namespaces)
                    == canonical_atomic(*base, &actual, context, self.doc)
            }
        }
    }

    pub(super) fn check_fixed(&mut self, node: NodeRef<'a, N>, decl: &ElementDecl, path: Path<'_>) {
        let Some(fixed) = &decl.fixed else {
            return;
        };
        match self.resolve_type(&decl.type_ref) {
            ResolvedType::Simple(st) => {
                let text = node.string_value();
                // An empty element takes the fixed value directly, so it need not (and cannot)
                // equal it.
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An empty concatenated string value cannot contain a non-whitespace text child, so has_text is necessarily false")]
                text.is_empty() && !Self::has_text(node) {
                    return;
                }
                if !self.fixed_value_equal(&st, fixed, &text, Some(node), Some(&fixed.namespaces)) {
                    self.err(
                        ValidationErrorCategory::Value,
                        path,
                        &format!("value must equal fixed value {:?}", fixed.lexical),
                    );
                }
            }
            // A fixed value on a mixed complex type: the element must have no element children and
            // its character content must equal the fixed value (an empty element takes the value)
            // (XSD cvc-elt.5.2.2.2.2; XSTS ComplexType_w3c/ctZ013c/d/e).
            ResolvedType::Complex(ct) if ct.mixed => {
                if node.child_elements().next().is_some() {
                    self.err(
                        ValidationErrorCategory::Value,
                        path,
                        &format!(
                            "an element fixed to {:?} must have no child elements",
                            fixed.lexical
                        ),
                    );
                    return;
                }
                let text = node.string_value();
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An empty concatenated string value cannot contain a non-whitespace text child, so has_text is necessarily false")]
                text.is_empty() && !Self::has_text(node) {
                    return;
                }
                let collapse = |s: &str| collapse_whitespace(s);
                if collapse(&text) != collapse(fixed) {
                    self.err(
                        ValidationErrorCategory::Value,
                        path,
                        &format!("value must equal fixed value {:?}", fixed.lexical),
                    );
                }
            }
            ResolvedType::Complex(_) => {}
        }
    }

    pub(super) fn check_complex_fixed(
        &mut self,
        node: NodeRef<'a, N>,
        simple_content: Option<(&Arc<SimpleType>, &str)>,
        decl: &ElementDecl,
        path: Path<'_>,
    ) {
        if let Some((st, text)) = simple_content {
            if decl.fixed.is_none() {
                return;
            }
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An empty aggregate string has no non-whitespace text child. The omitted read-only scan has no validation side effects or budget charges.")]
            text.is_empty() && !Self::has_text(node) {
                return;
            }
            self.check_fixed_value(st, text, decl.fixed.as_ref(), Some(node), path);
        } else {
            self.check_fixed(node, decl, path);
        }
    }

    fn check_fixed_value(
        &mut self,
        st: &SimpleType,
        value: &str,
        fixed: Option<&EnumerationValue>,
        context: Option<NodeRef<'_, N>>,
        path: Path<'_>,
    ) {
        if let Some(fixed) = fixed
            && !self.fixed_value_equal(st, fixed, value, context, Some(&fixed.namespaces))
        {
            self.err(
                ValidationErrorCategory::Value,
                path,
                &format!("value must equal fixed value {:?}", fixed.lexical),
            );
        }
    }

    pub(super) fn is_nil(node: NodeRef<'a, N>) -> bool {
        matches!(Self::xsi_nil_value(node).as_deref(), Some("true" | "1"))
    }

    #[inline(never)]
    #[cold]
    pub(super) fn report_bad_xsi_nil(&mut self, node: NodeRef<'a, N>, path: Path<'_>) {
        let nil = Self::xsi_nil_value(node).unwrap_or_default();
        self.err(
            ValidationErrorCategory::Type,
            path,
            &format!("xsi:nil value {nil:?} is not a valid xs:boolean"),
        );
    }

    /// An abstract element must not appear directly; only its substitution-group members may.
    #[inline(never)]
    #[cold]
    pub(super) fn report_abstract_element(&mut self, name: &str, path: Path<'_>) {
        self.err(
            ValidationErrorCategory::Type,
            path,
            &format!("element '{name}' is abstract and cannot appear in an instance"),
        );
    }

    /// The `xsi:nil` attribute's value after `xs:boolean`'s `collapse` whitespace normalization.
    /// `xsi:nil` is declared as `xs:boolean`, so `" true "` denotes `true` — comparing the raw
    /// attribute text made such an element non-nilled (and therefore wrongly invalid).
    #[inline(never)]
    fn xsi_nil_value(node: NodeRef<'a, N>) -> Option<String> {
        let a = node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find(|&a| a.namespace_uri() == Some(XSI_NS) && a.local_name() == Some("nil"))?;
        let raw =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The selected xsi:nil Attribute always has node text, including an empty value.")]
        a.node_text()?;
        Some(apply_white_space(WhiteSpace::Collapse, raw.as_ref()).into_owned())
    }

    /// Validate a nilled element (`xsi:nil="true"`).
    ///
    /// Kept out of [`Self::check_element_inner`] (and never inlined) so its locals do not enlarge
    /// the stack frame of the function that recurses once per element nesting level.
    #[inline(never)]
    pub(super) fn check_nilled_element(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        path: Path<'_>,
    ) {
        // A nilled element must be empty of content, but its attributes are still validated
        // against its type (XSD cvc-elt.3.2; XSTS ElemDecl/typeDef01201, typeDef01202). "Empty"
        // is strict — even whitespace-only character content is disallowed (a nilled element has
        // *no* character or element information item children — XSTS All/all004.n02).
        if node.child_elements().next().is_some() || Self::has_any_character_content(node) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "an xsi:nil element must be empty",
            );
        }
        // A nilled element must not have a fixed value constraint (cvc-elt.3.2.2; XSTS
        // Additional_w3c/addB065).
        if decl.fixed.is_some() {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "a nilled element must not have a fixed value constraint",
            );
        }
        // cvc-elt.4 & XSD 1.1 §3.3.4.3: conditional type assignment, xs:error rejection,
        // xsi:type derivation, complex-type xs:assert, and identity constraints still apply on a
        // nilled element.
        let alternative = self.select_alternative_type(node, decl, path);
        if self.resource_failed() {
            return;
        }
        let type_ref = alternative.unwrap_or(&decl.type_ref);
        let implicit_any = decl.implicit_any_type && alternative.is_none();
        if !self.schema.type_reference_resolves(type_ref) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "selected type has an unresolved schema reference",
            );
            return;
        }
        if is_xsd_error_ref(type_ref) {
            let message = if alternative.is_some() {
                "conditional type assignment selected xs:error"
            } else {
                "element type is xs:error"
            };
            self.err(ValidationErrorCategory::Type, path, message);
            return;
        }
        let ty = if let Some(name) = Self::xsi_type(node) {
            self.check_xsi_type_for_ref(node, decl, type_ref, implicit_any, &name, path)
        } else if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Mutating the implicit_any nilled-element branch timed out during mutation testing.")]
        implicit_any {
            ResolvedType::Complex(self.ur_any_type())
        } else {
            let ty = self.resolve_type(type_ref);
            if let ResolvedType::Complex(ct) = &ty
                && ct.is_abstract
            {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    "element has an abstract type but no xsi:type was supplied",
                );
            }
            ty
        };
        if self.resource_failed() {
            return;
        }
        if matches!(
            &ty,
            ResolvedType::Simple(st) if matches!(st.variety, SimpleVariety::Atomic(BuiltIn::Error))
        ) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "element type is xs:error",
            );
            return;
        }
        if self.active_identity_scopes > 0 {
            self.assessed_elements
                .insert(node.handle(), (ty.clone(), None));
        }
        let psvi_type_ref = (!implicit_any).then_some(type_ref);
        match ty {
            ResolvedType::Simple(st) => {
                self.record_element_psvi(node, psvi_type_ref, super::super::TypeKind::Simple);
                if self.collect_node_types {
                    self.record_node_type(node, self.variety_chain(&st));
                }
                self.reject_undeclared_attributes(node, None, None, path);
            }
            ResolvedType::Complex(ct) => {
                self.record_element_psvi(node, psvi_type_ref, super::super::TypeKind::Complex);
                if self.collect_node_types {
                    self.record_node_type(node, self.complex_content_chain(&ct));
                }
                self.check_attributes(node, &ct, path);
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "check_asserts checks self.resource_failed() as its first statement and returns immediately, and the following constraint check also guards on !self.resource_failed().")]
                self.resource_failed() {
                    return;
                }
                self.check_asserts(node, &ct, None, path);
            }
        }
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "check_identity_constraints loops over constraints (no-op when empty) and immediately returns if self.resource_failed() is true on the first iteration.")]
        !self.resource_failed() && !decl.constraints.is_empty() {
            self.check_identity_constraints(node, &decl.constraints, path);
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::items_after_statements, reason = "test-local fixtures")]

    use super::*;
    use crate::xsd::validate::validate_for_test as validate;

    #[test]
    fn processing_dec11_nil_lookup_ignores_non_xsi_namespaces() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        for (attributes, expected) in [
            ("nil='true'", None),
            ("p:nil='true'", None),
            ("nil='true' xsi:nil=' false '", Some("false")),
            ("p:nil='false' xsi:nil=' true '", Some("true")),
        ] {
            let xml = format!("<r xmlns:xsi='{XSI_NS}' xmlns:p='urn:other' {attributes}/>");
            let document =
                ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("document");
            let node = document.document_element().expect("root").as_node();
            assert_eq!(
                Checker::<ReadOnlyDocument>::xsi_nil_value(node).as_deref(),
                expected,
                "{attributes}"
            );
        }
    }

    #[test]
    fn campaign_complex_fixed_checks_whitespace_values_but_absent_constraints_do_not_scan_children()
    {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" fixed="x"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType></xs:element></xs:schema>"#;
        let schema = super::super::super::parse::compile(source, &|_| None).expect("schema");
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r> </r>"),
        )
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let st = Arc::new(SimpleType::atomic(BuiltIn::String));
        let mut checker = Checker::new(&schema, &doc);
        checker.check_complex_fixed(
            root,
            Some((&st, " ")),
            schema.element_by(None, "r").expect("declaration"),
            Path::Root("r"),
        );
        assert_eq!(checker.entries.len(), 1);
        assert!(checker.entries[0].message().contains("fixed"));
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(&format!(
                "<r>{}</r>",
                "<!--comment-->".repeat(128)
            )),
        )
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut declaration = schema.element_by(None, "r").expect("declaration").clone();
        declaration.fixed = None;
        let mut checker = Checker::new(&schema, &doc);
        super::super::element_content::TEXT_NODE_VISITS.with(|count| count.set(0));
        checker.check_complex_fixed(root, Some((&st, "")), &declaration, Path::Root("r"));
        assert_eq!(checker.entries.len(), 0);
        assert_eq!(
            super::super::element_content::TEXT_NODE_VISITS.with(Cell::get),
            0
        );
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_fixed_value_waiver_ignores_empty_text_but_checks_nonempty_text() {
        use crate::dom::Document;
        use crate::stream::adapters::StringEventReader;
        for body in [
            r#"<xs:element name="root" type="xs:string" fixed="a"/>"#,
            r#"<xs:element name="root" fixed="a"><xs:complexType mixed="true"/></xs:element>"#,
        ] {
            let xml = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#
            );
            let schema = super::super::super::parse::compile(&xml, &|_| None).unwrap();
            for text in [None, Some(""), Some("b")] {
                let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
                if let Some(text) = text {
                    let root = doc.document_element().unwrap().handle();
                    doc.edit_element(root).unwrap().append_text(text).unwrap();
                }
                let root = doc
                    .root()
                    .as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node();
                let mut checker = Checker::new(&schema, &doc);
                checker.check_fixed(
                    root,
                    schema.element_by(None, "root").unwrap(),
                    Path::Root("root"),
                );
                assert_eq!(
                    checker.entries.len(),
                    usize::from(text == Some("b")),
                    "{body}"
                );
            }
        }
    }

    fn errors(xsd: &str, xml: &str) -> String {
        let schema =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{xsd}</xs:schema>"#);
        match validate(&schema, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn fixed_values_without_namespaces_compare_atomic_values() {
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<root/>"),
        )
        .expect("the instance parses");
        let root = NodeRef::new(
            &doc,
            doc.document_element_handle()
                .expect("the instance has a root")
                .as_node(),
        );
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let decimal = SimpleType::atomic(BuiltIn::Decimal);
        assert!(checker.fixed_value_equal(&decimal, " 1.0 ", "01", Some(root), None));
        assert!(!checker.fixed_value_equal(&decimal, "1.0", "1.5", Some(root), None));
    }

    #[test]
    fn nilled_element_cta_implicit_any_resource_identity_and_node_type_paths() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let nil_xml = |extra: &str| {
            format!(
                r#"<r xmlns:xsi="{XSI_NS}" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:nil="true" {extra}/>"#
            )
        };
        let xsd11 =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11);

        // L260: resource failure during CTA stops before unresolved-type check.
        let mut cta_schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r" nillable="true" type="xs:string">
                   <xs:alternative test="true()" type="xs:string"/>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
            xsd11.clone(),
        )
        .expect("schema");
        let mut bad_decl = cta_schema.element_by(None, "r").expect("r").clone();
        bad_decl.type_ref = TypeRef::named_local("UnresolvedMissing");
        cta_schema.validation_work_limit = 0;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&nil_xml(""))).expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&cta_schema, &doc);
        checker.check_nilled_element(root, &bad_decl, Path::Root("r"));
        assert!(
            checker
                .entries
                .iter()
                .all(|e| e.category() == ValidationErrorCategory::ResourceLimit),
            "{:?}",
            checker.entries
        );

        // L264: implicit_any element with CTA alternative uses the selected type (not ur_any_type).
        let alt_schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="NeedAttr"><xs:attribute name="req" type="xs:string" use="required"/></xs:complexType>
                 <xs:element name="r" nillable="true">
                   <xs:alternative test="true()" type="NeedAttr"/>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
            xsd11.clone(),
        )
        .expect("schema");
        let mut checker = Checker::new(&alt_schema, &doc);
        checker.check_nilled_element(
            root,
            alt_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert!(
            checker.entries.iter().any(|e| e.message().contains("req")),
            "{:?}",
            checker.entries
        );

        // L273, L274, L275: CTA selecting xs:error emits the CTA-specific diagnostic.
        let err_cta_schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r" nillable="true">
                   <xs:alternative test="true()" type="xs:error"/>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
            xsd11,
        )
        .expect("schema");
        let mut checker = Checker::new(&err_cta_schema, &doc);
        checker.check_nilled_element(
            root,
            err_cta_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert!(
            checker.entries.iter().any(|e| e
                .message()
                .contains("conditional type assignment selected xs:error")),
            "{:?}",
            checker.entries
        );
    }

    #[test]
    fn nilled_element_implicit_any_xsi_resource_identity_and_node_type_paths() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let nil_xml = |extra: &str| {
            format!(
                r#"<r xmlns:xsi="{XSI_NS}" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:nil="true" {extra}/>"#
            )
        };

        // L284: implicit_any nilled element without CTA permits arbitrary attributes via ur_any_type.
        let any_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" nillable="true"/></xs:schema>"#,
            &|_| None,
        )
        .expect("schema");
        let attr_doc =
            ReadOnlyDocument::parse(StringEventReader::from_str(&nil_xml(r#"extra="1""#)))
                .expect("doc");
        let attr_root = attr_doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&any_schema, &attr_doc);
        checker.check_nilled_element(
            attr_root,
            any_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert!(checker.entries.is_empty(), "{:?}", checker.entries);

        // L299: resource failure during xsi:type stops before assessed_elements recording.
        let mut union_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:simpleType name="U"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>
                 <xs:element name="r" type="U" nillable="true"/>
               </xs:schema>"#,
            &|_| None,
        )
        .expect("schema");
        let xsi_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&nil_xml(
            r#"xsi:type="xs:int" extra="1""#,
        )))
        .expect("doc");
        let xsi_root = xsi_doc.document_element().expect("root").as_node();

        union_schema.validation_work_limit = 0;
        let mut checker = Checker::new(&union_schema, &xsi_doc);
        checker.active_identity_scopes = 1;
        checker.check_nilled_element(
            xsi_root,
            union_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert!(checker.assessed_elements.is_empty());
        assert!(
            checker
                .entries
                .iter()
                .all(|e| e.category() == ValidationErrorCategory::ResourceLimit),
            "{:?}",
            checker.entries
        );

        // L313-314 & L321-322 & L328-329: assessed_elements & node_types recording on Simple and Complex nilled elements.
        let sc_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="s" type="xs:string" nillable="true"/>
                 <xs:element name="c" nillable="true"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .expect("schema");
        for (name, collect, active_scopes) in [
            ("s", false, 0usize),
            ("s", true, 1usize),
            ("c", false, 0usize),
            ("c", true, 1usize),
        ] {
            let xml = format!(r#"<{name} xmlns:xsi="{XSI_NS}" xsi:nil="true"/>"#);
            let d = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("doc");
            let r = d.document_element().expect("root").as_node();
            let mut checker = Checker::new(&sc_schema, &d);
            checker.collect_node_types = collect;
            checker.active_identity_scopes = active_scopes;
            checker.check_nilled_element(
                r,
                sc_schema.element_by(None, name).expect("decl"),
                Path::Root(name),
            );
            assert_eq!(
                checker.assessed_elements.contains_key(&r.handle()),
                active_scopes > 0
            );
            assert_eq!(
                checker
                    .node_types
                    .as_ref()
                    .is_some_and(|nt| nt.get(&r.handle()).is_some()),
                collect
            );
        }
    }

    #[test]
    fn nilled_element_skips_xsi_type_when_resource_already_failed() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let union_schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:simpleType name="U"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>
                 <xs:element name="r" type="U" nillable="true"/>
               </xs:schema>"#,
            &|_| None,
        )
        .expect("schema");
        let xml = format!(
            r#"<r xmlns:xsi="{XSI_NS}" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:nil="true" xsi:type="xs:int"/>"#
        );
        let xsi_doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("doc");
        let xsi_root = xsi_doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&union_schema, &xsi_doc);
        checker.validation_work.set(100);
        checker
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        checker.check_nilled_element(
            xsi_root,
            union_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert_eq!(checker.validation_work.get(), 100);
    }

    /// A `fixed` element value is only waived for a *genuinely empty* element; content that merely
    /// differs from the fixed value must still be rejected, for both a simple type and a mixed
    /// complex type.
    #[test]
    fn fixed_value_waiver_needs_both_empty_text_and_no_text_node() {
        let simple = r#"<xs:element name="root" type="xs:string" fixed="a"/>"#;
        assert!(
            errors(simple, "<root/>").is_empty(),
            "an empty element takes its fixed value"
        );
        assert_eq!(errors(simple, "<root>a</root>"), "");
        assert!(
            errors(simple, "<root>b</root>").contains(r#"value must equal fixed value "a""#),
            "a simple-typed element whose text differs from `fixed` must be rejected"
        );
        // Whitespace-only content is *not* an empty element: `string_value` is non-empty while
        // `has_text` (which trims) is false, so only requiring both conditions rejects it.
        assert!(
            errors(simple, "<root>   </root>").contains(r#"value must equal fixed value "a""#),
            "whitespace-only content must still be compared against `fixed`"
        );

        let mixed =
            r#"<xs:element name="root" fixed="a"><xs:complexType mixed="true"/></xs:element>"#;
        assert!(
            errors(mixed, "<root/>").is_empty(),
            "an empty mixed element takes its fixed value"
        );
        assert_eq!(errors(mixed, "<root>a</root>"), "");
        assert!(
            errors(mixed, "<root>b</root>").contains(r#"value must equal fixed value "a""#),
            "a mixed element whose character content differs from `fixed` must be rejected"
        );
        assert!(
            errors(mixed, "<root>   </root>").contains(r#"value must equal fixed value "a""#),
            "whitespace-only mixed content must still be compared against `fixed`"
        );
    }

    /// `xsi:nil` is recognised only by *both* the XSI namespace and the local name `nil`: an
    /// unqualified `nil` attribute is an ordinary attribute.
    #[test]
    fn xsi_nil_requires_the_xsi_namespace_and_the_nil_local_name() {
        let xsd = r#"<xs:element name="root" nillable="true">
                       <xs:complexType mixed="true">
                         <xs:attribute name="nil" type="xs:string"/>
                         <xs:attribute name="other" type="xs:string"/>
                       </xs:complexType>
                     </xs:element>"#;
        assert!(
            errors(xsd, r#"<root nil="true">text</root>"#).is_empty(),
            "an unqualified nil attribute must not nil the element"
        );
        assert!(
            errors(xsd, r#"<root other="true">text</root>"#).is_empty(),
            "an unrelated attribute must not nil the element"
        );
        let nilled = errors(
            xsd,
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true">text</root>"#,
        );
        assert!(
            nilled.contains("an xsi:nil element must be empty"),
            "a genuinely nilled element with content must be rejected; got {nilled:?}"
        );
    }

    /// A nilled element carrying a `fixed` value constraint is reported with its own diagnostic,
    /// and an abstract declared type with no `xsi:type` is reported with its own.
    #[test]
    fn nilled_element_diagnostics_name_their_own_constraint() {
        let xsd = r#"<xs:element name="root" type="xs:string" nillable="true" fixed="a"/>"#;
        let e = errors(
            xsd,
            r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
        );
        assert!(
            e.contains("a nilled element must not have a fixed value constraint"),
            "expected the fixed-on-nilled diagnostic; got {e:?}"
        );

        let abstract_xsd = r#"<xs:complexType name="Abs" abstract="true"><xs:sequence/></xs:complexType>
                              <xs:complexType name="Con"><xs:complexContent>
                                <xs:extension base="Abs"><xs:sequence/></xs:extension>
                              </xs:complexContent></xs:complexType>
                              <xs:element name="root" type="Abs" nillable="true"/>"#;
        const XSI: &str = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
        let e = errors(abstract_xsd, &format!(r#"<root {XSI} xsi:nil="true"/>"#));
        assert!(
            e.contains("element has an abstract type but no xsi:type was supplied"),
            "a nilled element with an abstract declared type must say so; got {e:?}"
        );
        assert!(
            errors(
                abstract_xsd,
                &format!(r#"<root {XSI} xsi:nil="true" xsi:type="Con"/>"#)
            )
            .is_empty(),
            "supplying a concrete xsi:type resolves it"
        );
    }

    /// An identity-constraint field is treated as nilled only for a *genuine* `xsi:nil`; another
    /// attribute in the XSI namespace whose value happens to read as `true` must not nil it.
    #[test]
    fn identity_field_nil_tagging_needs_the_xsi_nil_attribute_itself() {
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:sequence>
                           <xs:element name="a" type="xs:decimal"/>
                           <xs:element name="b" type="xs:string"/>
                         </xs:sequence>
                       </xs:complexType>
                       <xs:unique name="u">
                         <xs:selector xpath="a|b"/>
                         <xs:field xpath="."/>
                       </xs:unique>
                     </xs:element>"#;
        const XSI: &str = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
        // `a` and `b` hold the same lexical value but belong to different value spaces, so their
        // identity-constraint keys differ. Mis-reading either XSI attribute as `xsi:nil` would
        // collapse both onto the single value-less "nilled" key and report a duplicate.
        let e = errors(
            xsd,
            &format!(
                r#"<root {XSI}><a xsi:noNamespaceSchemaLocation="true">1</a><b xsi:noNamespaceSchemaLocation="true">1</b></root>"#
            ),
        );
        assert!(
            e.is_empty(),
            "a non-nil XSI attribute must not nil an identity-constraint field; got {e:?}"
        );
    }

    #[test]
    fn nilled_element_checks_unresolved_reference_and_resource_limit_exits() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::model::{
            DerivationSet, ElementDecl, ReferenceId, SimpleRef, SimpleType, SimpleVariety,
            TypeAlternative, TypeRef,
        };
        use crate::xsd::validate::parse::compile;
        use core::fmt::Write as _;

        let nil_xml =
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(nil_xml)).expect("doc");
        let root = doc.document_element().expect("root").as_node();

        // 1. Unresolved type reference on a nilled element.
        let mut schema = Schema::new();
        schema.has_unresolved_types = true;
        let unresolved_decl = ElementDecl {
            name: "r".into(),
            namespace: None,
            type_ref: TypeRef::Named {
                ns: None,
                local: "Missing".into(),
                linked: ReferenceId::default(),
            },
            nillable: true,
            is_abstract: false,
            recursive: false,
            reference: false,
            implicit_any_type: false,
            default: None,
            fixed: None,
            block: DerivationSet::default(),
            constraints: Vec::new(),
            substitution_group: Vec::new(),
            alternatives: Vec::new(),
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.check_nilled_element(root, &unresolved_decl, Path::Root("r"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|m| m.contains("unresolved schema reference"))
        );

        // 2. Resource failure during conditional type assignment on a nilled element.
        let mut zero_schema = Schema::new();
        zero_schema.xsd11 = true;
        zero_schema.validation_work_limit = 0;
        let mut alt_decl = unresolved_decl.clone();
        alt_decl.type_ref = TypeRef::Named {
            ns: Some(XSD_NS.into()),
            local: "string".into(),
            linked: ReferenceId::default(),
        };
        alt_decl.alternatives.push(TypeAlternative {
            test: Some("true()".into()),
            type_ref: alt_decl.type_ref.clone(),
            namespaces: Arc::default(),
            default_ns: None,
        });
        let mut checker = Checker::new(&zero_schema, &doc);
        checker.check_nilled_element(root, &alt_decl, Path::Root("r"));
        assert!(checker.resource_failed());

        // 3. Resource failure during xsi:type checking on a nilled element.
        let xsi_xml = r#"<r xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true" xsi:type="xs:int"/>"#;
        let xsi_doc = ReadOnlyDocument::parse(StringEventReader::from_str(xsi_xml)).expect("doc");
        let xsi_root = xsi_doc.document_element().expect("root").as_node();
        let mut union_schema = Schema::new();
        union_schema.simple_types.insert(
            "U".into(),
            Arc::new(SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Named("xs:int".into())]),
                ..SimpleType::atomic(BuiltIn::String)
            }),
        );
        let mut union_decl = unresolved_decl.clone();
        union_decl.type_ref = TypeRef::Named {
            ns: None,
            local: "U".into(),
            linked: ReferenceId::default(),
        };
        let mut checker = Checker::new(&union_schema, &xsi_doc);
        checker.validation_work.set(0);
        checker.check_nilled_element(xsi_root, &union_decl, Path::Root("r"));
        assert!(checker.resource_failed());

        // 4. Resource failure during check_attributes on a nilled complex-type element.
        let mut wide_src = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="Wide"><xs:attribute name="req" type="xs:string" use="required"/>"#
        );
        for i in 0..128 {
            write!(wide_src, "<xs:attribute name='a{i}' type='xs:string'/>").expect("attr");
        }
        wide_src.push_str(
            "</xs:complexType><xs:element name='r' type='Wide' nillable='true'/></xs:schema>",
        );
        let wide_schema = compile(&wide_src, &|_| None).expect("wide schema");
        let wide_decl = wide_schema.element_by(None, "r").expect("r");
        let mut checker = Checker::new(&wide_schema, &doc);
        checker.validation_work.set(0);
        checker.check_nilled_element(root, wide_decl, Path::Root("r"));
        assert!(checker.resource_failed());
    }
}
