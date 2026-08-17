//! Simple/complex element content and attribute assessment.

use super::super::attribute_index::AttributeIndex;
use super::super::attribute_summary::AttributeSummary;
use super::namespace_context_guard::NamespaceContextGuard;
use super::*;
use crate::dom::ElementRef;

#[cfg(test)]
std::thread_local! {
    static SPARSE_ATTRIBUTE_CHECKS: Cell<usize> = const { Cell::new(0) };
    pub(super) static TEXT_NODE_VISITS: Cell<usize> = const { Cell::new(0) };
    static ID_ATTRIBUTE_VISITS: Cell<usize> = const { Cell::new(0) };
    static ABSENT_ATTRIBUTE_CHECKS: Cell<usize> = const { Cell::new(0) };
}

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn check_simple_element(
        &mut self,
        node: NodeRef<'a, N>,
        st: &Arc<SimpleType>,
        default: Option<&EnumerationValue>,
        path: Path<'_>,
    ) {
        if node.child_elements().next().is_some() {
            self.err(
                ValidationErrorCategory::ContentModel,
                path,
                "simple-typed element must not have child elements",
            );
        }
        self.reject_undeclared_attributes(node, None, None, path);
        if is_unrestricted_string(st) {
            return;
        }
        let text = node.string_value();
        // An empty element with a `default`/`fixed` value takes that (schema-validated) value, so it
        // is valid even when the empty string is not a legal value of the type (XSTS
        // ElemDecl/valueConstraint00101, valueConstraint00501).
        let default = default.filter(|_|
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "An empty aggregate character value cannot contain non-whitespace direct text; has_text is necessarily false when text.is_empty().")]
            text.is_empty() && !Self::has_text(node));
        let effective = match default {
            Some(d) => &**d,
            _ => &text,
        };
        let result = {
            let _scope =
                default.map(|d| NamespaceContextGuard::new(&self.schema_namespaces, &d.namespaces));
            self.validate_simple_cached(st, effective, Some(node))
        };
        if let Err(e) = result {
            self.err(ValidationErrorCategory::Value, path, &e);
        }
        // An atomic type without an ID kind contributes no ID or IDREF values.
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The added case is an atomic type with IdKind::None. record_ids and effective_id_kind perform only fixed variant comparisons and return without allocation, validation, work charges, or ID changes.")]
        st.id_kind != IdKind::None || !matches!(st.variety, SimpleVariety::Atomic(_)) {
            self.record_ids(st, effective, path, node);
        }
    }

    #[inline(never)]
    pub(super) fn check_complex_element(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        default: Option<&EnumerationValue>,
        path: Path<'_>,
    ) -> Option<(Arc<SimpleType>, Cow<'a, str>, bool)> {
        self.check_attributes(node, ct, path);
        self.check_complex_content(node, ct, default, path)
    }

    #[inline(never)]
    fn check_complex_content(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        default: Option<&EnumerationValue>,
        path: Path<'_>,
    ) -> Option<(Arc<SimpleType>, Cow<'a, str>, bool)> {
        match &ct.content {
            Content::Empty => {
                if let Some(open) = ct.open_content.as_ref() {
                    self.check_open_only(node, open, path);
                    // Open content is element-only, so only *non-whitespace* text is invalid.
                    if !ct.mixed && Self::has_text(node) {
                        self.err(
                            ValidationErrorCategory::ContentModel,
                            path,
                            "element declared empty but has text content",
                        );
                    }
                } else {
                    if node.child_elements().next().is_some() {
                        self.err(
                            ValidationErrorCategory::ContentModel,
                            path,
                            "element declared empty but has child elements",
                        );
                    }
                    // A non-mixed *empty* content type forbids all character content — including
                    // whitespace (cvc-complex-type 2.1; XSTS saxonData/Open/open012.n3). A mixed
                    // empty type permits character content.
                    if !ct.mixed && Self::has_any_character_content(node) {
                        self.err(
                            ValidationErrorCategory::ContentModel,
                            path,
                            "element declared empty but has character content",
                        );
                    }
                }
            }
            Content::Simple(sr) => {
                if node.child_elements().next().is_some() {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        "simple-content element must not have child elements",
                    );
                }
                let st = self.resolve_simple(sr);
                let text = node.string_value();
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "has_text requires a non-whitespace Text or CData child, which implies node.string_value() is non-empty; when text.is_empty() is true, !has_text(node) is always true")]
                let raw_empty = text.is_empty() && !Self::has_text(node);
                let default = default.filter(|_| raw_empty);
                let effective = default.map_or_else(|| text.as_ref(), |value| &**value);
                let result = {
                    let _scope = default.map(|d| {
                        NamespaceContextGuard::new(&self.schema_namespaces, &d.namespaces)
                    });
                    self.validate_simple_cached(&st, effective, Some(node))
                };
                if let Err(e) = result {
                    self.err(ValidationErrorCategory::Value, path, &e);
                }
                self.record_ids(&st, effective, path, node);
                let effective_owned = match default {
                    Some(value) => Cow::Owned(value.lexical.to_string()),
                    None => text,
                };
                return Some((st, effective_owned, raw_empty));
            }
            Content::Elements(group) => {
                // A content model with no element/wildcard particles (an empty `xs:sequence`/`choice`
                // and no open content) is *empty* content: a non-mixed empty type forbids all
                // character content, whitespace included (cvc-complex-type 2.1; XSTS Open/open012.n3).
                if !ct.mixed && ct.open_content.is_none() && group_is_empty(group) {
                    if Self::has_any_character_content(node) {
                        self.err(
                            ValidationErrorCategory::ContentModel,
                            path,
                            "element declared empty but has character content",
                        );
                    }
                } else if !ct.mixed && Self::has_text(node) {
                    self.err(
                        ValidationErrorCategory::ContentModel,
                        path,
                        "element-only content must not have non-whitespace text",
                    );
                }
                if ct.open_content.is_none()
                    && self.check_direct_element_sequence(node, group, path)
                {
                    return None;
                }
                let automaton = if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Preparation installs root automata only for types without open content; an open-content root lookup returns None before any work or state change.")]
                ct.open_content.is_none() {
                    self.check_content_automaton(node, group, path)
                } else {
                    None
                };
                if automaton == Some(true) {
                    return None;
                }
                let base_decls = self.collect_restriction_base_decls(ct);
                self.check_content_model(
                    node,
                    group,
                    ct.open_content.as_ref(),
                    &base_decls,
                    automaton == Some(false),
                    path,
                );
            }
        }
        None
    }

    fn check_open_only(&mut self, node: NodeRef<'a, N>, open: &OpenContent, path: Path<'_>) {
        for child in node.child_elements() {
            let name = child
                .as_node()
                .local_name()
                .unwrap_or(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The checked child ElementRef has an expanded name, so this fallback is unreachable.")]
                    "",
                )
                .to_string();
            let child_path = Path::Child(&path, &name);
            if self.child_allowed_by_wildcard(&open.wildcard, child.as_node()) {
                self.validate_wildcard_child(
                    &open.wildcard,
                    child.as_node(),
                    &name,
                    child_path,
                    path,
                );
            } else {
                self.err(
                    ValidationErrorCategory::ContentModel,
                    path,
                    &format!("element '{name}' is not allowed here"),
                );
            }
        }
    }

    pub(super) fn has_text(node: NodeRef<'a, N>) -> bool {
        node.children().any(|c| {
            #[cfg(test)]
            TEXT_NODE_VISITS.with(|count| count.set(count.get() + 1));
            matches!(c.kind(), NodeKind::Text | NodeKind::CData)
                && c.node_text().is_some_and(|t| {
                    !t.trim_matches(
                        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The trim pattern is an unordered character membership set.")]
                        [' ', '\t', '\r', '\n'],
                    )
                    .is_empty()
                })
        })
    }

    /// Whether the element has any character content at all, including whitespace-only text (a nilled
    /// element must have none — cvc-elt.3.2.1; XSTS All/all004.n02).
    pub(super) fn has_any_character_content(node: NodeRef<'a, N>) -> bool {
        node.children().any(|c| {
            matches!(c.kind(), NodeKind::Text | NodeKind::CData)
                && c.node_text().is_some_and(|t| !t.is_empty())
        })
    }

    // ---- attributes -------------------------------------------------------

    #[inline(never)]
    pub(super) fn check_attributes(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        path: Path<'_>,
    ) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With one declaration and no wildcard the immediately following bitset path performs the same input-order assessment, absent check, undeclared diagnostics and ID check")]
        ct.attribute_wildcard.is_none() && ct.attributes.len() == 1 {
            self.check_single_declared_attribute(node, ct, path);
            return;
        }
        if ct.attribute_wildcard.is_none() && ct.attributes.len() <= u128::BITS as usize {
            self.check_declared_attributes(node, ct, path);
            return;
        }
        let schema = self.schema;
        let summary = schema.attribute_summary(ct);
        if let Some(summary) = summary {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no actual attributes the sparse or generic path performs the same absent-slot checks in declaration order and cannot add an ID or undeclared-attribute diagnostic")]
            node
                .as_element()
                .into_iter()
                .flat_map(ElementRef::attributes)
                .next()
                .is_none()
            {
                for &slot in &summary.absent {
                    if !self.charge_attribute_work(1) {
                        return;
                    }
                    self.check_absent_attribute(node, &ct.attributes[slot], path);
                }
                return;
            }
            if let Some(index) = schema.attribute_index(ct) {
                self.check_sparse_attributes(node, ct, index, summary, path);
                return;
            }
        }
        let index = self.schema.attribute_index(ct);
        let present = index.map(|index| {
            let mut present = vec![None; ct.attributes.len()];
            for attribute in node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            {
                if let Some(slot) = index.find(
                    &ct.attributes,
                    attribute.namespace_uri(),
                    attribute.local_name().unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="element.attributes yields validated AttributeRef nodes, whose expanded local name is always present; this unwrap_or fallback cannot be used.")]
                        "",
                    ),
                ) {
                    // Match the generic path's first instance occurrence.
                    present[slot].get_or_insert(attribute);
                }
            }
            present
        });
        let charge_per_decl = ct.attributes.len() >= 8;
        for (slot, decl) in ct.attributes.iter().enumerate() {
            if charge_per_decl && !self.charge_attribute_work(1) {
                return;
            }
            let found = present.as_ref().map_or_else(
                || {
                    node.as_element()
                        .into_iter()
                        .flat_map(|element| {
                            element.attributes().map(crate::dom::AttributeRef::as_node)
                        })
                        .find(|&a| {
                            a.namespace_uri() == decl.namespace.as_deref()
                                && a.local_name() == Some(&decl.name)
                        })
                },
                |present| present[slot],
            );
            match found {
                None => self.check_absent_attribute(node, decl, path),
                // A `use="prohibited"` attribute is removed from the {attribute uses}, so a present
                // one is not matched here; it falls through to the attribute wildcard (which may
                // permit it) or is rejected as undeclared below (XSD; XSTS Additional_w3c/addB034).
                Some(_) if decl.prohibited => {}
                Some(a) => self.check_attribute_value(a, decl, path),
            }
        }
        self.reject_undeclared_attributes(node, Some(ct), ct.attribute_wildcard.as_ref(), path);
        // XSD 1.0 forbids an element from carrying more than one attribute whose type is (derived
        // from) xs:ID — including attributes admitted by an `anyAttribute` wildcard (XSD 1.0 §3.4.4;
        // XSTS Attribute_w3c/attZ014a,attZ014b). XSD 1.1 relaxed this limit.
        if !self.schema.xsd11
            && summary.is_none_or(|summary| summary.may_carry_id || ct.attribute_wildcard.is_some())
        {
            self.check_at_most_one_id_attribute(node, ct, path);
        }
    }

    fn check_single_declared_attribute(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        path: Path<'_>,
    ) {
        let decl = &ct.attributes[0];
        let mut present = false;
        for attribute in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            let namespace = attribute.namespace_uri();
            let local = attribute.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Validated attribute nodes always have a local name, so this fallback is unreachable")]
                "",
            );
            if !decl.prohibited && decl.namespace.as_deref() == namespace && decl.name == local {
                present = true;
                self.check_attribute_value(attribute, decl, path);
            } else {
                self.report_undeclared_attribute(namespace, local, path);
            }
        }
        if !present {
            self.check_absent_attribute(node, decl, path);
        }
        if !self.schema.xsd11 && Self::simple_ref_may_be_id(&decl.simple) {
            self.check_at_most_one_id_attribute(node, ct, path);
        }
    }

    fn report_undeclared_attribute(
        &mut self,
        namespace: Option<&str>,
        local: &str,
        path: Path<'_>,
    ) {
        if is_xsi_attribute(namespace, local) {
            return;
        }
        if namespace.is_none() {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                &format!("undeclared attribute '{local}'"),
            );
        } else {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                &format!("attribute '{local}' from a foreign namespace is not allowed"),
            );
        }
    }

    fn charge_attribute_work(&self, cost: u64) -> bool {
        let available = self.validation_work.get();
        if available < cost {
            self.validation_work.set(0);
            self.record_xpath_failure(
                &crate::Error::resource_limit(crate::Position::START)
                    .with_context(VALIDATION_WORK_LIMIT),
            );
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original return value.")]
                false;
        }
        self.validation_work.set(available - cost);
        true
    }

    fn check_sparse_attributes(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        index: &AttributeIndex,
        summary: &AttributeSummary,
        path: Path<'_>,
    ) {
        #[cfg(test)]
        SPARSE_ATTRIBUTE_CHECKS.with(|count| count.set(count.get() + 1));
        let mut matched: SmallVec<[(usize, NodeRef<'a, N>); 8]> = SmallVec::new();
        let mut seen_slots: Option<super::super::secure_collections::Set<usize>> = None;
        for attribute in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            if !self.charge_attribute_work(1) {
                return;
            }
            if let Some(slot) = index.find(
                &ct.attributes,
                attribute.namespace_uri(),
                attribute.local_name().unwrap_or(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The attribute iterator yielded a validated AttributeRef with a present local name.")]
                    "",
                ),
            ) {
                let is_new = if let Some(seen) = seen_slots.as_mut() {
                    seen.insert(slot)
                } else if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Spill threshold switches between linear scan and Set deduplication with identical membership semantics and no observable side effects.")]
                matched.len() == 8 {
                    let mut seen = super::super::secure_collections::set_with_capacity(
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Initial Set capacity is a preallocation hint with no observable effect.")]
                        16,
                    );
                    for &(existing, _) in &matched {
                        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "AttributeIndex rejects duplicate declarations and XML well-formedness forbids duplicate attributes on an element, so every matched slot is already unique.")]
                        seen.insert(existing);
                    }
                    let inserted = seen.insert(slot);
                    // #[gamma::skip(stmt.delete_assign, option.some_to_none, tag = "equivalent", reason = "Leaving seen_slots as None falls back to the equivalent linear membership scan over matched.")]
                    seen_slots = Some(seen);
                    inserted
                } else {
                    !matched.iter().any(|(existing, _)| *existing == slot)
                };
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "AttributeIndex rejects duplicate declarations and XML well-formedness forbids duplicate attributes on an element, so every matched slot is always new.")]
                is_new {
                    matched.push((slot, attribute));
                }
            }
        }
        matched.sort_by_key(|(slot, _)| *slot);
        let (mut present, mut absent) = (0, 0);
        while present < matched.len() || absent < summary.absent.len() {
            if present < matched.len()
                && (absent == summary.absent.len() || matched[present].0 <= summary.absent[absent])
            {
                let (slot, attribute) = matched[present];
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sparse merge must consume each present attribute to terminate.")]
                present +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero cursor increment repeatedly assesses the same present attribute.")]
                    1;
                if absent < summary.absent.len() && summary.absent[absent] == slot {
                    absent += 1;
                }
                if !ct.attributes[slot].prohibited {
                    self.check_attribute_value(attribute, &ct.attributes[slot], path);
                }
            } else {
                if !self.charge_attribute_work(1) {
                    return;
                }
                let slot = summary.absent[absent];
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sparse merge must consume each absent declaration to terminate.")]
                absent +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero cursor increment repeatedly checks the same absent declaration.")]
                    1;
                self.check_absent_attribute(node, &ct.attributes[slot], path);
            }
        }
        self.reject_undeclared_attributes(node, Some(ct), ct.attribute_wildcard.as_ref(), path);
        if !self.schema.xsd11 && (summary.may_carry_id || ct.attribute_wildcard.is_some()) {
            self.check_at_most_one_id_attribute(node, ct, path);
        }
    }

    /// Validate the common no-wildcard case in one pass over the instance attributes. The generic
    /// wildcard path first searches all instance attributes once per declaration and then scans
    /// them again for undeclared names; tracking matched declarations in a bitmap avoids that
    /// duplicate work while retaining the exact absent/default/prohibited behavior.
    fn check_declared_attributes(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        path: Path<'_>,
    ) {
        let mut present = 0_u128;
        let lookup = self.schema.attribute_index(ct);
        for a in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            let ns = a.namespace_uri();
            let local = a.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Validated attribute nodes always have a local name, so this fallback is unreachable")]
                "",
            );
            let found = if let Some(lookup) = lookup {
                lookup
                    .find(&ct.attributes, ns, local)
                    .map(|slot| (slot, &ct.attributes[slot]))
                    .filter(|(_, decl)| !decl.prohibited)
            } else {
                ct.attributes.iter().enumerate().find(|(_, decl)| {
                    #[cfg(test)]
                    super::super::attribute_index::NAME_PROBES
                        .with(|count| count.set(count.get() + 1));
                    !decl.prohibited
                        && decl.namespace.as_deref() == ns
                        && decl.name.as_str() == local
                })
            };
            if let Some((index, decl)) = found {
                present |= 1_u128 << index;
                self.check_attribute_value(a, decl, path);
            } else {
                self.report_undeclared_attribute(ns, local, path);
            }
        }
        let schema = self.schema;
        let summary = schema.attribute_summary(ct);
        if let Some(summary) = summary {
            for &slot in &summary.absent {
                if present & (1_u128 << slot) == 0 {
                    self.check_absent_attribute(node, &ct.attributes[slot], path);
                }
            }
        } else {
            for (slot, decl) in ct.attributes.iter().enumerate() {
                if present & (1_u128 << slot) == 0 {
                    self.check_absent_attribute(node, decl, path);
                }
            }
        }
        if !self.schema.xsd11
            && summary.map_or_else(
                || {
                    ct.attributes
                        .iter()
                        .any(|decl| Self::simple_ref_may_be_id(&decl.simple))
                },
                |summary| summary.may_carry_id,
            )
        {
            self.check_at_most_one_id_attribute(node, ct, path);
        }
    }

    fn check_absent_attribute(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &AttributeDecl,
        path: Path<'_>,
    ) {
        #[cfg(test)]
        ABSENT_ATTRIBUTE_CHECKS.with(|count| count.set(count.get() + 1));
        if decl.required {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                &format!("missing required attribute '{}'", decl.name),
            );
        }
        // An absent attribute with a default/fixed ID/IDREF value contributes that value to ID
        // validation (XSTS idIDREF s3_3_4v26/v28, IdentityConstraint_w3c/idZ012).
        if let Some(dv) = decl.default.as_deref().or(decl.fixed.as_deref()) {
            let st = self.resolve_attribute_simple(decl);
            self.record_ids(&st, dv, path, node);
        }
    }

    fn simple_ref_may_be_id(simple: &SimpleRef) -> bool {
        AttributeSummary::simple_ref_may_be_id(simple)
    }

    pub(super) fn check_at_most_one_id_attribute(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        path: Path<'_>,
    ) {
        let mut id_count = 0_u32;
        let lookup = self.schema.attribute_index(ct);
        for a in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            #[cfg(test)]
            ID_ATTRIBUTE_VISITS.with(|count| count.set(count.get() + 1));
            let ns = a.namespace_uri();
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Reserved-XSI schema checks prevent custom ID declarations in this namespace; builtin XSI controls have non-ID types, so assessing them cannot increase id_count")]
            ns == Some(XSI_NS) {
                // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Reserved-XSI checks preclude custom ID declarations; builtin XSI controls are non-ID, so the remaining lookup cannot increase id_count")]
                continue;
            }
            let local = a.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Validated attribute nodes always have a local name, so this fallback is unreachable")]
                "",
            );
            // The attribute's governing type: its declared use, else the global declaration a
            // strict/lax `anyAttribute` assessed it against. A skip-wildcard/undeclared attribute has
            // no assessed type, so it is not an ID attribute.
            let simple = (if let Some(lookup) = lookup {
                lookup
                    .find(&ct.attributes, ns, local)
                    .map(|slot| &ct.attributes[slot])
                    .filter(|decl| !decl.prohibited)
            } else {
                ct.attributes
                    .iter()
                    .find(|d| !d.prohibited && d.namespace.as_deref() == ns && d.name == local)
            })
            .or_else(|| {
                self.schema
                    .global_attribute_decls
                    .get(&expanded_key(ns, local))
            });
            let Some(decl) = simple else { continue };
            let st = self.resolve_attribute_simple(decl);
            let value = a.node_text().unwrap_or_default();
            if self.effective_id_kind_at(&st, &value, node) == IdKind::Id {
                id_count += 1;
            }
        }
        if id_count > 1 {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                "an element must not have more than one attribute of type xs:ID (XSD 1.0)",
            );
        }
    }

    /// The PSVI annotation for the simple type of `decl`, built once per type reference.
    fn attribute_type_info(&mut self, decl: &AttributeDecl) -> Arc<super::super::TypeInfo> {
        let SimpleRef::Named(n) = &decl.simple else {
            return Arc::clone(self.anonymous_attribute_type.get_or_insert_with(|| {
                Arc::new(super::super::TypeInfo {
                    name: None,
                    namespace: None,
                    kind: super::super::TypeKind::Simple,
                })
            }));
        };
        let key = ptr::from_ref(n) as usize;
        // The annotation is a pure function of the reference spelling and its namespace, so the
        // guard keeps a reused address from returning another declaration's annotation.
        if let Some((name, namespace, info)) = self.attribute_type_cache.get(&key)
            && *name == n.name
            && *namespace == decl.simple_namespace
        {
            return Arc::clone(info);
        }
        let (reference_ns, reference_local) = super::super::schema::reference_parts(n);
        let local = local_of(reference_local);
        let namespace = if let Some(ns) = reference_ns.or(decl.simple_namespace.as_deref()) {
            Some(ns.to_string())
        } else if self
            .schema
            .simple_types_ns
            .contains_key(ExpandedKey::new(None, local).as_str())
        {
            None
        } else if let Some(ns) = self.schema.type_namespaces.get(local) {
            ns.clone()
        } else {
            (!matches!(BuiltIn::resolve(n), BuiltIn::Unsupported)).then(|| XSD_NS.to_string())
        };
        let info = Arc::new(super::super::TypeInfo {
            name: Some(local.to_string()),
            namespace,
            kind: super::super::TypeKind::Simple,
        });
        self.attribute_type_cache.insert(
            key,
            (
                Arc::clone(&n.name),
                decl.simple_namespace.clone(),
                Arc::clone(&info),
            ),
        );
        info
    }

    pub(super) fn check_attribute_value(
        &mut self,
        a: NodeRef<'a, N>,
        decl: &AttributeDecl,
        path: Path<'_>,
    ) {
        if let Some(info) = self.psvi.is_some().then(|| self.attribute_type_info(decl))
            && let Some(psvi) = &mut self.psvi
        {
            psvi.record_attribute(a.handle(), info);
        }
        let value = a.string_value();
        let st = self.resolve_attribute_simple(decl);
        if self.collect_node_types {
            self.record_node_type(a, self.variety_chain(&st));
        }
        let context = a.parent();
        if let Err(e) = self.validate_simple_cached(&st, &value, context) {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                &format!("attribute '{}': {e}", decl.name),
            );
        }
        self.record_ids(&st, &value, path, context.unwrap_or(a));
        if let Some(fixed) = &decl.fixed
            && !is_xsi_type_use(decl)
            && !self.fixed_value_equal(&st, fixed, &value, context, Some(&fixed.namespaces))
        {
            self.err(
                ValidationErrorCategory::Attribute,
                path,
                &format!(
                    "attribute '{}' must equal fixed value {:?}",
                    decl.name, fixed.lexical
                ),
            );
        }
    }
}

fn is_unrestricted_string(st: &SimpleType) -> bool {
    let SimpleVariety::Atomic(BuiltIn::String) = st.variety else {
        return
            // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
            false;
    };
    let facets = &st.facets;
    let unrestricted = (
        // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="Production ID/IDREF atomic models use NCName and their plural forms use List; an admitted Atomic(String) cannot carry an ID kind.")]
        st.id_kind == IdKind::None && facets.enumeration.is_empty()
    ) && facets.patterns.is_empty()
        && facets.length.is_none()
        && facets.min_length.is_none()
        && facets.max_length.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability rejects minInclusive on every string-family primitive before a schema can be assessed.")]
        unrestricted && facets.min_inclusive.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability rejects maxInclusive on every string-family primitive before a schema can be assessed.")]
        unrestricted && facets.max_inclusive.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability rejects minExclusive on every string-family primitive before a schema can be assessed.")]
        unrestricted && facets.min_exclusive.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability rejects maxExclusive on every string-family primitive before a schema can be assessed.")]
        unrestricted && facets.max_exclusive.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability permits totalDigits only on decimal-derived primitives, never Atomic(String).")]
        unrestricted && facets.total_digits.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability permits fractionDigits only on decimal-derived primitives, never Atomic(String).")]
        unrestricted && facets.fraction_digits.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="With every other facet absent and IdKind::None, whitespace normalization cannot make any Atomic(String) lexical value invalid or record IDs. check_simple_element discards the normalized value, and err suppresses duplicate value diagnostics after a recorded operational failure.")]
        unrestricted && facets.white_space.is_none();
    let unrestricted =
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="check_facet_applicability permits explicitTimezone only on temporal primitives, never Atomic(String).")]
        unrestricted && facets.explicit_timezone.is_none();
    unrestricted && facets.assertions.is_empty()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_push_string,
        clippy::assert_is_empty,
        reason = "compact boundary fixtures with explicit verdict assertions"
    )]
    #![expect(clippy::panic, reason = "test code")]
    #![expect(clippy::items_after_statements, reason = "test-local fixtures")]

    use super::*;
    use crate::stream::adapters::StringEventReader;

    fn zero_dec11_wide_attributes(ids: bool) -> Schema {
        use core::fmt::Write as _;
        let mut source = format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="T">"#);
        for i in 0..129 {
            if ids && i < 2 {
                write!(source, "<xs:attribute name='a{i}'><xs:simpleType><xs:union memberTypes='xs:ID xs:int'/></xs:simpleType></xs:attribute>").expect("ID-capable attribute");
            } else {
                write!(source, "<xs:attribute name='a{i}' type='xs:string'/>").expect("attribute");
            }
        }
        source.push_str("</xs:complexType><xs:element name='r' type='T'/></xs:schema>");
        crate::xsd::validate::parse::compile_with_options(
            &source,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10),
        )
        .expect("schema")
    }

    #[test]
    fn zero_dec11_generic_attribute_id_check_uses_summary_and_skips_non_id_scans() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r a0='first' a1='second' a2='' a3='' a4='' a5='' a6='' a7='' a8=''/>",
        ))
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        for ids in [false, true] {
            let schema = zero_dec11_wide_attributes(ids);
            let mut checker = Checker::new(&schema, &document);
            ID_ATTRIBUTE_VISITS.with(|count| count.set(0));
            checker.check_attributes(root, &schema.complex_types["T"], Path::Root("r"));
            assert_eq!(checker.entries.is_empty(), !ids);
            assert_eq!(ID_ATTRIBUTE_VISITS.with(Cell::get), if ids { 9 } else { 0 });
        }
    }

    #[test]
    fn zero_dec11_eight_optional_declarations_do_not_run_absent_attribute_checks() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="a"/><xs:attribute name="b"/><xs:attribute name="c"/><xs:attribute name="d"/><xs:attribute name="e"/><xs:attribute name="f"/><xs:attribute name="g"/><xs:attribute name="h"/></xs:complexType></xs:schema>"#;
        let schema = crate::xsd::validate::parse::compile(source, &|_| None).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .expect("document");
        let mut checker = Checker::new(&schema, &document);
        ABSENT_ATTRIBUTE_CHECKS.with(|count| count.set(0));
        checker.check_attributes(
            document.document_element().expect("root").as_node(),
            &schema.complex_types["T"],
            Path::Root("r"),
        );
        assert!(checker.entries.is_empty());
        assert_eq!(ABSENT_ATTRIBUTE_CHECKS.with(Cell::get), 0);
    }

    #[test]
    fn zero_dec11_thirty_two_declarations_probe_the_hash_index_not_a_linear_prefix() {
        use core::fmt::Write as _;
        let mut source = format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="T">"#);
        for i in 0..32 {
            write!(source, "<xs:attribute name='a{i}' type='xs:string'/>").expect("attribute");
        }
        source.push_str("</xs:complexType></xs:schema>");
        let schema = crate::xsd::validate::parse::compile(&source, &|_| None).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r a31='present'/>"),
        )
        .expect("document");
        let mut checker = Checker::new(&schema, &document);
        super::super::super::attribute_index::NAME_PROBES.with(|count| count.set(0));
        checker.check_attributes(
            document.document_element().expect("root").as_node(),
            &schema.complex_types["T"],
            Path::Root("r"),
        );
        assert!(checker.entries.is_empty());
        let probes = super::super::super::attribute_index::NAME_PROBES.with(Cell::get);
        assert!(
            (1..8).contains(&probes),
            "bounded hash probes, not 32 declaration comparisons: {probes}"
        );
    }

    #[test]
    fn zero_dec11_foreign_same_local_attribute_does_not_satisfy_a_required_use() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="a" use="required"/><xs:attribute name="b"/><xs:attribute name="c"/><xs:attribute name="d"/><xs:attribute name="e"/><xs:attribute name="f"/><xs:attribute name="g"/><xs:attribute name="h"/><xs:anyAttribute processContents="skip"/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:p='urn:foreign' p:a='foreign'/>",
            ),
        )
        .expect("document");
        let mut checker = Checker::new(&schema, &document);
        checker.check_attributes(
            document.document_element().expect("root").as_node(),
            &schema.complex_types["T"],
            Path::Root("r"),
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|message| message.contains("required") && message.contains('a'))
        );
    }

    #[test]
    fn campaign_defaulted_id_attributes_participate_in_document_wide_uniqueness() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="Child"><xs:attribute name="id" type="xs:ID" default="shared"/></xs:complexType><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="child" type="Child" maxOccurs="2"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
        let error =
            crate::xsd::validate::validate_for_test(source, "<r><child/><child/></r>", |_| None)
                .expect_err("duplicate default IDs on distinct elements");
        assert!(error.to_string().contains("duplicate ID"));
    }

    fn indexed_attribute_schema() -> Schema {
        use core::fmt::Write as _;
        let mut source = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:complexType name="T"><xs:attribute name="xyzzy" type="xs:string" use="required"/>"#
        );
        for index in 0..128 {
            write!(source, "<xs:attribute name='a{index}' type='xs:string'/>")
                .expect("format attribute declaration");
        }
        source.push_str("</xs:complexType></xs:schema>");
        super::super::super::parse::compile(&source, &|_| None).expect("indexed attribute schema")
    }

    #[test]
    fn campaign_sparse_attribute_boundary_keeps_small_instances_off_the_dense_vector_path() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use core::fmt::Write as _;

        let schema = indexed_attribute_schema();
        let ct = &schema.complex_types["T"];
        assert_eq!(ct.attributes.len(), 129);
        assert!(schema.attribute_index(ct).is_some());
        assert!(schema.attribute_summary(ct).is_some());
        for count in [1, 8, 9, 18] {
            let mut xml = String::from("<r xyzzy='v'");
            for index in 1..count {
                write!(xml, " a{index}='v'").expect("format instance attribute");
            }
            xml.push_str("/>");
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("instance");
            let root = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .expect("root")
                .as_node();
            let mut checker = Checker::new(&schema, &doc);
            SPARSE_ATTRIBUTE_CHECKS.with(|checks| checks.set(0));
            checker.check_attributes(root, ct, Path::Root("r"));
            assert!(checker.entries.is_empty(), "{:?}", checker.entries);
            assert_eq!(
                SPARSE_ATTRIBUTE_CHECKS.with(Cell::get),
                1,
                "{count} instance attributes"
            );
        }
    }

    #[test]
    fn campaign_missing_external_attribute_name_cannot_satisfy_a_named_declaration() {
        let mut schema = indexed_attribute_schema();
        let ct = Arc::clone(&schema.complex_types["T"]);
        schema.preparation.attribute_summaries.clear();
        assert!(schema.attribute_index(&ct).is_some());
        let doc = crate::xsd::schema_size::mutation_source(22);
        let root = NodeRef::from_position(&doc, 1);
        let mut checker = Checker::new(&schema, &doc);
        checker.check_attributes(root, &ct, Path::Root("schema"));
        assert!(
            checker
                .messages()
                .iter()
                .any(|message| { message.contains("missing required attribute 'xyzzy'") })
        );
    }

    #[test]
    fn campaign_string_shortcut_keeps_structural_errors_and_skips_failed_value_work() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = Schema::new();
        for (xml, errors) in [("<r>text</r>", 0), ("<r bad='x'><c/></r>", 2)] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).expect("instance");
            let root = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .expect("root")
                .as_node();
            let mut checker = Checker::new(&schema, &doc);
            facets::SIMPLE_VALIDATIONS.set(0);
            checker.check_simple_element(
                root,
                &Arc::new(SimpleType::atomic(BuiltIn::String)),
                None,
                Path::Root("r"),
            );
            assert_eq!(checker.entries.len(), errors);
            assert_eq!(facets::SIMPLE_VALIDATIONS.get(), 0);
            checker.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
            let mut restricted = SimpleType::atomic(BuiltIn::String);
            restricted.facets.min_length = Some(1);
            checker.check_simple_element(root, &Arc::new(restricted), None, Path::Root("r"));
            assert_eq!(checker.entries.len(), errors);
            assert_eq!(facets::SIMPLE_VALIDATIONS.get(), 1);
            checker.check_simple_element(
                root,
                &Arc::new(SimpleType::atomic(BuiltIn::String)),
                None,
                Path::Root("r"),
            );
            assert_eq!(facets::SIMPLE_VALIDATIONS.get(), 1);
            assert_eq!(checker.entries.len(), errors);
        }
    }

    #[test]
    fn campaign_attribute_annotations_cache_namespace_changes_and_optional_type_chains() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"><xs:import schemaLocation="none"/><xs:simpleType name="T"><xs:restriction base="xs:token"/></xs:simpleType><xs:complexType name="C"><xs:attribute name="a" type="xs:int"/></xs:complexType></xs:schema>"#;
        let schema = super::super::super::parse::compile(source, &|_| Some(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#.into(),
        )).expect("schema");
        assert_eq!(schema.type_namespaces["T"].as_deref(), Some("urn:other"));
        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r a='2'/>")).expect("instance");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let attribute = root.attribute_nodes().next().expect("attribute");
        let original = &schema.complex_types["C"].attributes[0];
        let mut declaration = original.clone();
        declaration.simple = SimpleRef::Named("T".into());
        declaration.simple_namespace = None;
        let mut checker = Checker::new(&schema, &doc);
        assert_eq!(checker.attribute_type_info(&declaration).namespace, None);
        for namespace in ["urn:one", "urn:two"] {
            declaration.simple_namespace = Some(namespace.into());
            let first = checker.attribute_type_info(&declaration);
            assert_eq!(first.namespace.as_deref(), Some(namespace));
            assert!(Arc::ptr_eq(
                &first,
                &checker.attribute_type_info(&declaration)
            ));
        }
        for collect in [false, true] {
            let mut checker = Checker::new(&schema, &doc);
            checker.collect_node_types = collect;
            checker.check_attribute_value(attribute, original, Path::Root("r"));
            assert!(checker.entries.is_empty());
            if collect {
                let chain = checker
                    .node_types
                    .as_ref()
                    .expect("type collection")
                    .get(&attribute.handle())
                    .expect("attribute chain");
                assert_eq!(chain.first(), Some(&"int"));
            } else {
                assert!(checker.node_types.is_none());
            }
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_attribute_fast_path_retains_input_order_and_top_bit_requiredness() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let mut attributes = String::new();
        for slot in 0..128 {
            let required = if slot == 127 {
                r#" use="required""#
            } else {
                ""
            };
            attributes.push_str(&format!(
                r#"<xs:attribute name="a{slot}" type="xs:int"{required}/>"#
            ));
        }
        let source = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T">{attributes}</xs:complexType></xs:schema>"#
        );
        let schema = super::super::super::parse::compile(&source, &|_| None).unwrap();
        let ct = &schema.complex_types["T"];
        for (xml, messages) in [
            (
                r#"<r a127="bad" a0="bad"/>"#,
                vec!["attribute 'a127'", "attribute 'a0'"],
            ),
            (r#"<r a0="2"/>"#, vec!["a127"]),
        ] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let root = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node();
            let mut checker = Checker::new(&schema, &doc);
            checker.check_attributes(root, ct, Path::Root("r"));
            assert_eq!(checker.entries.len(), messages.len());
            for (finding, message) in checker.entries.iter().zip(messages) {
                assert!(finding.message().contains(message), "{}", finding.message());
            }
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_id_attribute_admission_distinguishes_versions_and_non_id_declarations() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        for (xsd11, datatype, extra, xml, errors) in [
            (false, "xs:ID", "", r#"<r id="x" a="y"/>"#, 2),
            (true, "xs:ID", "", r#"<r id="x" a="y"/>"#, 1),
            (false, "xs:string", "", r#"<r id="x" a="y" b="z"/>"#, 2),
            (
                false,
                "xs:string",
                r#"<xs:attribute name="second" type="xs:string"/>"#,
                r#"<r id="x" a="y" b="z"/>"#,
                2,
            ),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="a" type="xs:ID"/><xs:attribute name="b" type="xs:ID"/><xs:complexType name="T"><xs:attribute name="id" type="{datatype}"/>{extra}</xs:complexType></xs:schema>"#
            );
            let mut schema = super::super::super::parse::compile(&source, &|_| None).unwrap();
            schema.xsd11 = xsd11;
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            let root = doc
                .root()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node();
            let mut checker = Checker::new(&schema, &doc);
            checker.check_attributes(root, &schema.complex_types["T"], Path::Root("r"));
            assert_eq!(
                checker.entries.len(),
                errors,
                "{xsd11}/{datatype}/{extra}: {:?}",
                checker.entries
            );
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_id_count_keeps_attribute_namespaces_distinct_from_global_fallback() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:declared" attributeFormDefault="qualified"><xs:import schemaLocation="other"/><xs:complexType name="T"><xs:attribute name="i" type="xs:ID"/></xs:complexType></xs:schema>"#;
        let schema = super::super::super::parse::compile(source, &|_| Some(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="j" type="xs:ID"/></xs:schema>"#.into())).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:other" p:i="x" j="y"/>"#,
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.check_at_most_one_id_attribute(root, &schema.complex_types["T"], Path::Root("r"));
        assert!(checker.entries.is_empty());
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_unrestricted_string_shortcut_preserves_diagnostics_after_a_recorded_resource_failure()
    {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r>text</r>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        assert!(checker.resource_failed());
        checker.check_simple_element(
            root,
            &Arc::new(SimpleType::atomic(BuiltIn::String)),
            None,
            Path::Root("r"),
        );
        assert!(checker.entries.is_empty());
        let schema = super::super::super::parse::compile(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:simpleType name='Collapsed'><xs:restriction base='xs:string'><xs:whiteSpace value='collapse'/></xs:restriction></xs:simpleType></xs:schema>",
            &|_| None,
        ).expect("schema");
        let mut checker = Checker::new(&schema, &doc);
        checker.record_xpath_failure(&crate::Error::resource_limit(crate::Position::START));
        checker.check_simple_element(
            root,
            schema
                .simple_type_by(None, "Collapsed")
                .expect("collapsed string"),
            None,
            Path::Root("r"),
        );
        assert!(checker.entries.is_empty());
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn gamma_element_content_defaults_work_budget_and_id_guard() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        // charge_attribute_work exact budget boundary and zeroing on failure (L409, L410, L415).
        let empty_schema = Schema::new();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let checker = Checker::new(&empty_schema, &doc);
        checker.validation_work.set(5);
        assert!(checker.charge_attribute_work(5));
        assert_eq!(checker.validation_work.get(), 0);
        assert!(!checker.resource_failed());
        checker.validation_work.set(2);
        assert!(!checker.charge_attribute_work(5));
        assert_eq!(checker.validation_work.get(), 0);
        assert!(checker.resource_failed());

        // Zero-attribute element charges 1 work per absent summary entry (L277).
        let mut s_abs = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="T">
                   <xs:attribute name="a1" type="xs:string" use="required"/>
                   <xs:attribute name="a2" type="xs:string"/>
                   <xs:attribute name="a3" type="xs:string"/>
                   <xs:attribute name="a4" type="xs:string"/>
                   <xs:attribute name="a5" type="xs:string"/>
                   <xs:attribute name="a6" type="xs:string"/>
                   <xs:attribute name="a7" type="xs:string"/>
                   <xs:attribute name="a8" type="xs:string"/>
                   <xs:anyAttribute processContents="lax"/>
                 </xs:complexType>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let doc0 = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        s_abs.preparation = super::super::preparation::Preparation::build(&s_abs, &doc0).unwrap();
        let root0 = doc0
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker0 = Checker::new(&s_abs, &doc0);
        checker0.validation_work.set(1);
        checker0.check_attributes(root0, &s_abs.complex_types["T"], Path::Root("r"));
        assert!(!checker0.resource_failed());
        assert_eq!(checker0.validation_work.get(), 0);

        // Unprepared schema per-decl work charging cutoff at 8 attributes (L311, L313).
        let make_n_attrs = |count: usize, required_idx: Option<usize>| {
            let mut attrs = String::new();
            for i in 0..count {
                let req = if required_idx == Some(i) {
                    r#" use="required""#
                } else {
                    ""
                };
                attrs.push_str(&format!(
                    r#"<xs:attribute name="a{i}" type="xs:string"{req}/>"#
                ));
            }
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T">{attrs}<xs:anyAttribute processContents="skip"/></xs:complexType></xs:schema>"#
            )
        };
        let doc1 = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r a0="x"/>"#)).unwrap();
        let root1 = doc1
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut s7 =
            super::super::super::parse::compile(&make_n_attrs(7, None), &|_| None).unwrap();
        s7.preparation = super::super::Preparation::default();
        let mut c7 = Checker::new(&s7, &doc1);
        c7.validation_work.set(0);
        c7.check_attributes(root1, &s7.complex_types["T"], Path::Root("r"));
        assert!(!c7.resource_failed());

        let mut s8 =
            super::super::super::parse::compile(&make_n_attrs(8, None), &|_| None).unwrap();
        s8.preparation = super::super::Preparation::default();
        let mut c8 = Checker::new(&s8, &doc1);
        c8.validation_work.set(8);
        c8.check_attributes(root1, &s8.complex_types["T"], Path::Root("r"));
        assert!(!c8.resource_failed());
        assert_eq!(c8.validation_work.get(), 0);

        // Sparse path charges 1 per present attribute and 1 per absent summary entry (L438, L485).
        let s32 =
            super::super::super::parse::compile(&make_n_attrs(32, Some(1)), &|_| None).unwrap();
        let mut c32 = Checker::new(&s32, &doc1);
        c32.validation_work.set(2);
        c32.check_attributes(root1, &s32.complex_types["T"], Path::Root("r"));
        assert!(!c32.resource_failed());
        assert_eq!(c32.validation_work.get(), 0);
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn gamma_element_content_prepared_id_attribute_guard() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let make_n_attrs = |count: usize| {
            let mut attrs = String::new();
            for i in 0..count {
                attrs.push_str(&format!(r#"<xs:attribute name="a{i}" type="xs:string"/>"#));
            }
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T">{attrs}<xs:anyAttribute processContents="skip"/></xs:complexType></xs:schema>"#
            )
        };
        let doc1 = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r a0="x"/>"#)).unwrap();
        let root1 = doc1
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();

        // Prepared XSD 1.0 ID-attribute check at L343-345: skips non-ID wide types without
        // wildcard, runs when may_carry_id or wildcard is present, and skips under XSD 1.1.
        let make_wide_attrs = |with_ids: bool| {
            let mut attrs = String::new();
            for i in 0..129 {
                let ty = if with_ids && i < 2 {
                    "xs:ID"
                } else {
                    "xs:string"
                };
                attrs.push_str(&format!(r#"<xs:attribute name="a{i}" type="{ty}"/>"#));
            }
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T">{attrs}</xs:complexType></xs:schema>"#
            )
        };
        let mut s_noid =
            super::super::super::parse::compile(&make_wide_attrs(false), &|_| None).unwrap();
        s_noid.xsd11 = false;
        s_noid.preparation.attributes.clear();
        ID_ATTRIBUTE_VISITS.with(|n| n.set(0));
        let mut cnoid = Checker::new(&s_noid, &doc1);
        cnoid.check_attributes(root1, &s_noid.complex_types["T"], Path::Root("r"));
        assert_eq!(ID_ATTRIBUTE_VISITS.with(Cell::get), 0);

        let mut s_two_id =
            super::super::super::parse::compile(&make_wide_attrs(true), &|_| None).unwrap();
        s_two_id.xsd11 = false;
        s_two_id.preparation.attributes.clear();
        let doc_id =
            ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r a0="a" a1="b"/>"#)).unwrap();
        let root_id = doc_id
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        ID_ATTRIBUTE_VISITS.with(|n| n.set(0));
        let mut cid = Checker::new(&s_two_id, &doc_id);
        cid.check_attributes(root_id, &s_two_id.complex_types["T"], Path::Root("r"));
        assert_eq!(ID_ATTRIBUTE_VISITS.with(Cell::get), 2);
        assert_eq!(cid.entries.len(), 1);

        // XSD 1.1 relaxes the at-most-one ID check.
        s_two_id.xsd11 = true;
        ID_ATTRIBUTE_VISITS.with(|n| n.set(0));
        let mut cid11 = Checker::new(&s_two_id, &doc_id);
        cid11.check_attributes(root_id, &s_two_id.complex_types["T"], Path::Root("r"));
        assert_eq!(ID_ATTRIBUTE_VISITS.with(Cell::get), 0);

        // Prepared non-ID summary with a wildcard still runs the ID check under XSD 1.0.
        let mut s_wild = super::super::super::parse::compile(&make_n_attrs(8), &|_| None).unwrap();
        s_wild.xsd11 = false;
        s_wild.preparation.attributes.clear();
        ID_ATTRIBUTE_VISITS.with(|n| n.set(0));
        let mut cwild = Checker::new(&s_wild, &doc1);
        cwild.check_attributes(root1, &s_wild.complex_types["T"], Path::Root("r"));
        assert_eq!(ID_ATTRIBUTE_VISITS.with(Cell::get), 1);
    }

    #[test]
    fn mutation_direct_sequences_avoid_fallback_storage_but_open_content_keeps_it() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        for open in [false, true] {
            let wildcard = if open {
                r#"<xs:openContent mode="suffix"><xs:any processContents="skip"/></xs:openContent>"#
            } else {
                ""
            };
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>{wildcard}<xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#
            );
            let schema = crate::xsd::validate::parse::compile(&source, &|_| None).expect("schema");
            let TypeRef::Inline(definition) =
                &schema.element_by(None, "r").expect("declaration").type_ref
            else {
                panic!("inline type");
            };
            let TypeDef::Complex(ct) = definition.as_ref() else {
                panic!("complex type");
            };
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/></r>"))
                .expect("instance");
            let root = doc.document_element_handle().expect("root");
            let mut checker = Checker::new(&schema, &doc);
            assert!(
                checker
                    .check_complex_content(
                        NodeRef::new(checker.doc, root.as_node()),
                        ct,
                        None,
                        Path::Root("r")
                    )
                    .is_none()
            );
            assert!(checker.messages().is_empty(), "{:?}", checker.messages());
            assert_eq!(
                checker.flatten_cache.borrow().is_empty(),
                !open,
                "open={open}"
            );
        }
    }

    #[test]
    fn mutation_sparse_attribute_merges_preserve_later_absent_required_slots() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use core::fmt::Write as _;
        let mut source = String::from(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType>"#,
        );
        for slot in 0..32 {
            let required = if slot == 1 { "required" } else { "optional" };
            write!(source, r#"<xs:attribute name="a{slot}" use="{required}"/>"#).expect("string");
        }
        source.push_str("</xs:complexType></xs:element></xs:schema>");
        let schema = crate::xsd::validate::parse::compile(&source, &|_| None).expect("schema");
        let TypeRef::Inline(definition) =
            &schema.element_by(None, "r").expect("declaration").type_ref
        else {
            panic!("inline type");
        };
        let TypeDef::Complex(ct) = definition.as_ref() else {
            panic!("complex type");
        };
        let index = AttributeIndex::new(ct).expect("indexed declarations");
        let summary = AttributeSummary::new(ct).expect("absent declaration summary");
        for (xml, missing) in [("<r a0='x'/>", true), ("<r a0='x' a1='y'/>", false)] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).expect("instance");
            let root = doc.document_element_handle().expect("root");
            let mut checker = Checker::new(&schema, &doc);
            checker.check_sparse_attributes(
                NodeRef::new(checker.doc, root.as_node()),
                ct,
                &index,
                &summary,
                Path::Root("r"),
            );
            assert_eq!(
                checker
                    .messages()
                    .iter()
                    .any(|message| message.contains("missing required attribute 'a1'")),
                missing,
                "{:?}",
                checker.messages()
            );
            assert_eq!(checker.messages().len(), usize::from(missing));
        }
    }

    #[test]
    fn potential_id_detection_covers_inline_builtin_and_user_types() {
        assert!(
            Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Inline(
                Arc::new(SimpleType::atomic(BuiltIn::String))
            ))
        );
        assert!(
            Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Named(
                "ID".into()
            ))
        );
        assert!(
            Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Named(
                "xs:ID".into()
            ))
        );
        assert!(
            Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Named(
                "custom:MaybeId".into()
            ))
        );
        assert!(
            !Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Named(
                "xs:string".into()
            ))
        );
        assert!(
            !Checker::<crate::dom::ReadOnlyDocument>::simple_ref_may_be_id(&SimpleRef::Named(
                "xsd:int".into()
            ))
        );
    }

    /// An attribute type reference that names no schema type takes the namespace recorded for its
    /// local name, else the XSD namespace when it names a built-in, else none.
    #[test]
    fn attribute_type_annotations_fall_back_by_local_name() {
        let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<r/>"))
            .expect("valid instance");
        let mut schema = Schema::new();
        schema
            .type_namespaces
            .insert("T".into(), Some("urn:t".into()));
        let mut checker = Checker::new(&schema, &doc);
        for (simple, namespace) in [
            ("T", Some("urn:t")),
            ("string", Some(XSD_NS)),
            ("Missing", None),
        ] {
            let decl = AttributeDecl {
                name: "a".into(),
                namespace: None,
                simple: SimpleRef::Named(simple.into()),
                simple_namespace: None,
                required: false,
                prohibited: false,
                fixed: None,
                default: None,
                inheritable: false,
            };
            let info = checker.attribute_type_info(&decl);
            assert_eq!(info.name.as_deref(), Some(simple));
            assert_eq!(info.namespace.as_deref(), namespace, "{simple}");
        }
    }

    fn errors_10(xsd: &str, xml: &str) -> String {
        errors_with(xsd, xml, crate::xsd::SchemaVersion::Xsd10)
    }

    fn errors_11(xsd: &str, xml: &str) -> String {
        errors_with(xsd, xml, crate::xsd::SchemaVersion::Xsd11)
    }

    fn errors_with(xsd: &str, xml: &str, version: crate::xsd::SchemaVersion) -> String {
        let schema =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{xsd}</xs:schema>"#);
        match crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&schema))
            .map_err(crate::xsd::CompilationError::from)
            .and_then(|document| {
                crate::xsd::Schema::compile_with_options(
                    document,
                    crate::xsd::SchemaOptions::default().with_version(version),
                )
            })
            .map(|step| match step {
                crate::CompilationStep::Complete(schema) => schema,
                crate::CompilationStep::Document(_) => panic!("test schema has no references"),
            })
            .map_err(crate::xsd::test_xsd_error::TestXsdError::Schema)
            .and_then(|schema| {
                let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xml))
                    .map_err(crate::xsd::test_xsd_error::TestXsdError::Parse)?;
                schema
                    .validate(&doc)
                    .expect("assessment completed")
                    .into_result()
                    .map_err(crate::xsd::test_xsd_error::TestXsdError::Invalid)
            }) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        }
    }

    /// Children admitted only by `xs:openContent` on an otherwise empty type are still assessed
    /// against the wildcard's `processContents`.
    #[test]
    fn open_content_children_are_assessed_not_merely_counted() {
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:openContent mode="interleave">
                           <xs:any processContents="strict"/>
                         </xs:openContent>
                       </xs:complexType>
                     </xs:element>
                     <xs:element name="known" type="xs:int"/>"#;
        assert!(
            errors_11(xsd, "<root><known>1</known></root>").is_empty(),
            "a declared child that satisfies its type is valid"
        );
        assert!(
            errors_11(xsd, "<root><known>x</known></root>").contains("known"),
            "a declared child admitted by open content is still type-checked"
        );
        assert!(
            errors_11(xsd, "<root><stranger/></root>")
                .contains("has no declaration for strict wildcard"),
            "an undeclared child under a strict open-content wildcard is rejected"
        );
    }

    /// A `use="prohibited"` attribute that is nevertheless present is not validated against its own
    /// declaration; it falls through to the attribute wildcard.
    #[test]
    fn a_present_prohibited_attribute_is_not_validated_against_its_declaration() {
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:attribute name="a" type="xs:int" use="prohibited"/>
                         <xs:anyAttribute processContents="skip"/>
                       </xs:complexType>
                     </xs:element>"#;
        assert!(
            errors_11(xsd, r#"<root a="not-an-int"/>"#).is_empty(),
            "a prohibited attribute is left to the wildcard, not checked against xs:int"
        );
    }

    /// XSD 1.0 allows at most one `xs:ID` attribute per element. The check must run on the
    /// no-wildcard fast path, must consider *each* declaration's own type, and must skip only the
    /// attributes it cannot type.
    #[test]
    fn at_most_one_id_attribute_is_enforced_in_xsd_10() {
        // The ID-ness of `a`/`b` is only decided by the instance value (a union whose first member
        // is xs:ID), so the schema-level "at most one xs:ID attribute" check cannot see it. `n` is
        // declared first and is not ID-able, so matching an instance attribute to the *right*
        // declaration matters.
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:attribute name="n" type="xs:string"/>
                         <xs:attribute name="a">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                         <xs:attribute name="b">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                       </xs:complexType>
                     </xs:element>"#;
        let one = errors_10(xsd, r#"<root a="i1" b="7"/>"#);
        assert!(one.is_empty(), "one ID-valued attribute is fine: {one}");
        assert!(
            errors_10(xsd, r#"<root a="i1" b="i2"/>"#)
                .contains("more than one attribute of type xs:ID"),
            "two ID-valued attributes are an XSD 1.0 error"
        );
        assert!(
            errors_11(xsd, r#"<root a="i1" b="i2"/>"#).is_empty(),
            "XSD 1.1 lifted the limit"
        );

        // A type with no ID-able attribute at all never reaches the scan.
        let plain = r#"<xs:element name="root">
                         <xs:complexType>
                           <xs:attribute name="a" type="xs:string"/>
                         </xs:complexType>
                       </xs:element>"#;
        assert_eq!(errors_10(plain, r#"<root a="x"/>"#), "");
    }

    /// Attributes the element's type cannot classify (here: admitted by a `skip` wildcard) are
    /// skipped individually — the scan continues past them to later ID attributes.
    #[test]
    fn untypeable_attributes_do_not_stop_the_id_scan() {
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:attribute name="a">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                         <xs:attribute name="b">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                         <xs:anyAttribute processContents="skip"/>
                       </xs:complexType>
                     </xs:element>"#;
        assert!(
            errors_10(xsd, r#"<root x="v" a="i1" b="i2"/>"#)
                .contains("more than one attribute of type xs:ID"),
            "an undeclared wildcard attribute must not end the scan"
        );
    }

    /// Attributes in the XSI namespace are skipped by the ID scan, which nevertheless continues
    /// past them to the attributes that follow.
    #[test]
    fn xsi_attributes_are_skipped_by_the_id_scan_without_ending_it() {
        let xsd = r#"<xs:complexType name="T">
                       <xs:attribute name="a">
                         <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                       </xs:attribute>
                       <xs:attribute name="b">
                         <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                       </xs:attribute>
                     </xs:complexType>
                     <xs:element name="root" type="T"/>"#;
        const XSI: &str = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
        let single = errors_10(xsd, &format!(r#"<root {XSI} xsi:type="T" a="i1" b="7"/>"#));
        assert!(
            single.is_empty(),
            "one ID-valued attribute is fine: {single}"
        );
        assert!(
            errors_10(xsd, &format!(r#"<root {XSI} xsi:type="T" a="i1" b="i2"/>"#))
                .contains("more than one attribute of type xs:ID"),
            "skipping a leading XSI attribute must not stop the scan reaching later ones"
        );
    }
    /// The ID scan matches an instance attribute to the declaration that actually names it, and a
    /// `use="prohibited"` declaration never governs the attribute that slipped past it.
    #[test]
    fn the_id_scan_ignores_prohibited_declarations_and_matches_by_name() {
        let xsd = r#"<xs:element name="root">
                       <xs:complexType>
                         <xs:attribute name="p" use="prohibited">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                         <xs:attribute name="a">
                           <xs:simpleType><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
                         </xs:attribute>
                         <xs:anyAttribute processContents="skip"/>
                       </xs:complexType>
                     </xs:element>"#;
        let e = errors_10(xsd, r#"<root p="i0" a="i1"/>"#);
        assert!(
            e.is_empty(),
            "a prohibited declaration must not type the attribute that the wildcard admitted: {e}"
        );
    }

    #[expect(
        clippy::too_many_lines,
        reason = "unit test covering attribute validation branches"
    )]
    #[test]
    fn attribute_checks_cover_budget_limits_dense_index_fallback_and_duplicate_slots() {
        use crate::dom::{
            DocumentIdentity, NodeAccessError, NodeHandle, NodeProvider, ReadOnlyDocument,
            SourceDocument,
        };
        use crate::model::{ExpandedName, NodeKind, QName};

        let mut schema = indexed_attribute_schema();
        let ct = Arc::clone(&schema.complex_types["T"]);

        // Empty-element absent-attribute budget exhaustion.
        let empty = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("empty");
        let empty_root = empty.document_element().expect("root").as_node();
        let mut checker = Checker::new(&schema, &empty);
        checker.validation_work.set(0);
        checker.check_attributes(empty_root, &ct, Path::Root("r"));
        assert!(checker.resource_failed());

        // Sparse-attribute absent-slot merge budget exhaustion (1 unit spent on present `a0`).
        let partial =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r a0='v'/>")).expect("partial");
        let partial_root = partial.document_element().expect("root").as_node();
        let mut checker = Checker::new(&schema, &partial);
        checker.validation_work.set(1);
        checker.check_attributes(partial_root, &ct, Path::Root("r"));
        assert!(checker.resource_failed());

        // Sparse-attribute duplicate-slot deduplication via a custom NodeProvider.
        struct DuplicateAttrProvider {
            identity: DocumentIdentity,
        }
        impl DuplicateAttrProvider {
            fn handle(&self, index: u32) -> NodeHandle {
                self.identity.handle(index).expect("handle")
            }
            fn index(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
                self.identity.resolve(node, 5)
            }
        }
        impl NodeProvider for DuplicateAttrProvider {
            fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
                for index in 0..5 {
                    visitor(self.handle(index));
                }
            }
            fn root_handle(&self) -> NodeHandle {
                self.handle(0)
            }
            fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
                Ok(match self.index(node)? {
                    0 => NodeKind::Document,
                    1 => NodeKind::Element,
                    _ => NodeKind::Attribute,
                })
            }
            fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
                Ok(match self.index(node)? {
                    0 => None,
                    1 => Some(self.handle(0)),
                    _ => Some(self.handle(1)),
                })
            }
            fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
                Ok((self.index(node)? == 0).then(|| self.handle(1)))
            }
            fn next_sibling(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn prev_sibling(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn first_attribute(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                Ok((self.index(node)? == 1).then(|| self.handle(2)))
            }
            fn next_attribute(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                Ok(match self.index(node)? {
                    2 => Some(self.handle(3)),
                    3 => Some(self.handle(4)),
                    _ => None,
                })
            }
            fn first_namespace(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn next_namespace(
                &self,
                node: NodeHandle,
            ) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
                Ok(match self.index(node)? {
                    1 => Some(QName::local("r")),
                    2 => Some(QName::local("xyzzy")),
                    3 | 4 => Some(QName::local("a0")),
                    _ => None,
                })
            }
            fn expanded_name(
                &self,
                node: NodeHandle,
            ) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
                Ok(match self.index(node)? {
                    1 => Some(ExpandedName::new(None, "r")),
                    2 => Some(ExpandedName::new(None, "xyzzy")),
                    3 | 4 => Some(ExpandedName::new(None, "a0")),
                    _ => None,
                })
            }
            fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
                Ok(match self.index(node)? {
                    2..=4 => Cow::Borrowed("v"),
                    _ => Cow::Borrowed(""),
                })
            }
            fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn namespace_node_name(
                &self,
                node: NodeHandle,
            ) -> Result<Option<&str>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
            fn namespace_binding(
                &self,
                node: NodeHandle,
            ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
                self.index(node)?;
                Ok(None)
            }
        }
        let dup_doc = SourceDocument::new(DuplicateAttrProvider {
            identity: DocumentIdentity::new().expect("identity"),
        })
        .expect("duplicate-attribute source document");
        let dup_root = NodeRef::from_position(&dup_doc, 1);
        let mut checker = Checker::new(&schema, &dup_doc);
        checker.check_attributes(dup_root, &ct, Path::Root("r"));
        assert!(checker.entries.is_empty(), "{:?}", checker.entries);

        // Dense-index fallback path when summary is absent, including both matched and unmatched attrs.
        schema.preparation.attribute_summaries.clear();
        let populated = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xyzzy='v' a0='v' extra='u'/>",
        ))
        .expect("populated");
        let populated_root = populated.document_element().expect("root").as_node();
        let mut checker = Checker::new(&schema, &populated);
        checker.check_attributes(populated_root, &ct, Path::Root("r"));
        assert_eq!(checker.entries.len(), 1);
        assert!(checker.entries[0].message().contains("extra"));

        // Per-declaration budget exhaustion on an 8-attribute wildcard complex type.
        use crate::xsd::validate::parse::compile;
        let wide_wildcard = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="W">
                   <xs:attribute name="a0"/><xs:attribute name="a1"/><xs:attribute name="a2"/><xs:attribute name="a3"/>
                   <xs:attribute name="a4"/><xs:attribute name="a5"/><xs:attribute name="a6"/><xs:attribute name="a7"/>
                   <xs:anyAttribute processContents="skip"/>
                 </xs:complexType>
               </xs:schema>"#,
            &|_| None,
        )
        .expect("wildcard schema");
        let mut checker = Checker::new(&wide_wildcard, &partial);
        checker.validation_work.set(0);
        checker.check_attributes(
            partial_root,
            &wide_wildcard.complex_types["W"],
            Path::Root("r"),
        );
        assert!(checker.resource_failed());
    }
}
