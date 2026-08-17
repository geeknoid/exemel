//! Element assessment, assertions, alternatives, and PSVI recording.

use super::*;

#[cfg(test)]
std::thread_local! {
    static INHERITED_CONTEXT_BINDINGS: Cell<usize> = const { Cell::new(0) };
}

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn check_element(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        path: Path<'_>,
    ) {
        if self.resource_failed() {
            return;
        }
        if !decl.implicit_any_type && !self.schema.type_reference_resolves(&decl.type_ref) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "element type has an unresolved schema reference",
            );
            return;
        }
        if self.depth == 0 && self.check_plain_recursive_tree(node, decl, path) {
            return;
        }
        // Stack-exhaustion guard: validation recurses one native frame per element level, so a
        // pathologically deep instance (notably an externally-built DOM that bypassed the reader's
        // `max_depth`) is turned into an error rather than an unrecoverable stack overflow.
        if self.depth >= MAX_NATIVE_VALIDATION_DEPTH {
            self.err(
                ValidationErrorCategory::ResourceLimit,
                path,
                "maximum element nesting depth exceeded during validation",
            );
            return;
        }
        self.depth += 1;
        let has_constraints = !decl.constraints.is_empty();
        if has_constraints {
            self.active_identity_scopes += 1;
        }
        self.check_element_inner(node, decl, path);
        if has_constraints {
            self.active_identity_scopes -= 1;
            if self.active_identity_scopes == 0 {
                self.assessed_elements.clear();
            }
        }
        self.depth -= 1;
    }

    /// Validate the common self-recursive tree shape without native recursion.
    ///
    /// Recursive element declarations are represented by lightweight placeholders in their own
    /// content model. Routing such a declaration through the ordinary element/content-model call
    /// chain retains several sizeable debug-build frames per level and can exhaust the small stack
    /// used by Windows' test threads before the general depth guard is reached. This fast path is
    /// deliberately narrow: a plain complex type containing only repetitions of itself, with no
    /// attributes, assertions, value constraints, alternatives, or open content.
    #[expect(
        clippy::too_many_lines,
        reason = "branch-local mutation annotations preserve recursive admission guards"
    )]
    fn check_plain_recursive_tree(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        path: Path<'_>,
    ) -> bool {
        if decl.fixed.is_some() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        }
        if decl.nillable
            || decl.is_abstract
            || decl.default.is_some()
            || !decl.constraints.is_empty()
            || !decl.alternatives.is_empty()
        {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        }
        let ResolvedType::Complex(ct) = self.resolve_type(&decl.type_ref) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        };
        if !ct.attributes.is_empty()
            || ct.attribute_wildcard.is_some()
            || ct.mixed
            || ct.is_abstract
            || !ct.assertions.is_empty()
            || ct.open_content.is_some()
        {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        }
        let Content::Elements(group) = &ct.content else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        };
        let [particle] = group.particles.as_slice() else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        };
        if group.compositor != Compositor::Sequence {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        }
        let Term::Element(child_decl) = &particle.term else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        };
        if !(child_decl.recursive || child_decl.reference)
            || child_decl.name != decl.name
            || child_decl.namespace != decl.namespace
        {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                false;
        }

        let mut pending = vec![(node, 0_usize)];
        let mut assessed = Vec::new();
        while let Some((current, depth)) = pending.pop() {
            if depth >= MAX_VALIDATION_DEPTH {
                self.err(
                    ValidationErrorCategory::ResourceLimit,
                    path,
                    "maximum element nesting depth exceeded during validation",
                );
                return true;
            }
            if current
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .next()
                .is_some()
                || Self::has_text(current)
            {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                    false;
            }
            let children: Vec<_> = current
                .child_elements()
                .map(crate::dom::ElementRef::as_node)
                .collect();
            let count = u32::try_from(children.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Each child has a distinct NonMaxU32 node identity, so a valid document's child count always fits u32 and this fallback is unreachable")]
                u32::MAX,
            );
            if count < particle.min_occurs || !particle.max_occurs.allows(count) {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                    false;
            }
            if children.iter().any(|&child| {
                child.namespace_uri() != child_decl.namespace.as_deref()
                    || child.local_name() != Some(child_decl.name.as_str())
            }) {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly the existing false return value.")]
                    false;
            }
            assessed.push(current);
            pending.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }

        for assessed_node in assessed {
            self.record_element_psvi(
                assessed_node,
                Some(&decl.type_ref),
                super::super::TypeKind::Complex,
            );
        }
        true
    }

    #[expect(
        clippy::too_many_lines,
        reason = "nil, type, content, and resource checks require this assessment order"
    )]
    pub(super) fn check_element_inner(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        path: Path<'_>,
    ) {
        // This function recurses once per element nesting level, so it deliberately holds no large
        // locals: the `xsi:nil` inspection collapses to a one-byte `NilState` and every diagnostic
        // that needs a formatted message lives in a separate `#[inline(never)]` helper.
        let (nil, xsi_type) = Self::xsi_controls(node);
        // The mere presence of an xsi:nil attribute (regardless of its value) requires the element
        // to be nillable (XSD cvc-elt.3.1; XSTS ElemDecl/nillable00201m2).
        if !decl.nillable && nil != NilState::Absent {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "xsi:nil is not allowed on a non-nillable element",
            );
            return;
        }
        // `xsi:nil` is declared as `xs:boolean`; a value outside its lexical space is invalid.
        if nil == NilState::Invalid {
            self.report_bad_xsi_nil(node, path);
            return;
        }
        // An abstract element must not appear directly; only its substitution-group members may.
        // cvc-elt.2 is checked *before* the nil short-circuit below: only cvc-elt.5 (type-based
        // ·assessment· of the content) is skipped for a nilled element, not the declaration and
        // xsi:type checks.
        if decl.is_abstract {
            self.report_abstract_element(&decl.name, path);
            return;
        }
        if nil == NilState::True {
            self.check_nilled_element(node, decl, path);
            return;
        }
        // Per XSD 1.1 cvc-elt.4.3, conditional type assignment selects the governing type
        // before any xsi:type override is validated against it.
        let alternative = self
            .select_alternative_type(node, decl, path)
            .map(|reference| {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Borrowing or cloning the immutable selected type reference yields the same type and assessment.")]
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Borrowing or cloning the immutable selected type reference yields the same type and assessment.")]
                // #[gamma::skip(cond.negate, tag = "equivalent", reason = "This condition chooses only Cow ownership of the same immutable type reference.")]
                reference_links::enabled() {
                    Cow::Borrowed(reference)
                } else {
                    Cow::Owned(reference.clone())
                }
            });
        if self.resource_failed() {
            return;
        }
        let type_ref = alternative.as_deref().unwrap_or(&decl.type_ref);
        let implicit_any = decl.implicit_any_type && alternative.is_none();
        if !self.schema.type_reference_resolves(type_ref) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "selected type has an unresolved schema reference",
            );
            return;
        }
        if alternative.is_some() && is_xsd_error_ref(type_ref) {
            // A conditional type assignment that selects `xs:error` (the empty type) makes the
            // element invalid — nothing is a valid instance of xs:error, even when xsi:type is
            // present (XSD 1.1 §3.16.7.3; XSTS CTA/cta0010 default alternative).
            self.err(
                ValidationErrorCategory::Type,
                path,
                "conditional type assignment selected xs:error",
            );
            return;
        }
        let psvi_type_ref = (!implicit_any).then_some(type_ref);
        let ty = if let Some(name) = xsi_type {
            self.check_xsi_type_for_ref(node, decl, type_ref, implicit_any, &name, path)
        } else if let Some(type_ref) = alternative.as_deref() {
            self.resolve_type(type_ref)
        } else if decl.implicit_any_type {
            // An element declaration with no `type`, `simpleType`, or `complexType` has the ur-type
            // `xs:anyType`, which permits any content (XSD Element Declaration {type definition}
            // default). The stand-in simple type stored in `type_ref` is only a marker.
            ResolvedType::Complex(self.ur_any_type())
        } else {
            let ty = self.resolve_type(&decl.type_ref);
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
        if self.active_identity_scopes > 0 {
            let default = decl.default.clone().or_else(|| decl.fixed.clone());
            self.assessed_elements
                .insert(node.handle(), (ty.clone(), default));
        }
        match ty {
            ResolvedType::Simple(st) => {
                self.record_element_psvi(node, psvi_type_ref, super::super::TypeKind::Simple);
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When no assertion needs type chains the additional private map is never consulted; PSVI is recorded separately and no validation work is charged here.")]
                self.collect_node_types {
                    self.record_node_type(node, self.variety_chain(&st));
                }
                let vc = decl.default.as_ref().or(decl.fixed.as_ref());
                self.check_simple_element(node, &st, vc, path);
                if self.resource_failed() {
                    return;
                }
                self.check_fixed(node, decl, path);
            }
            ResolvedType::Complex(ct) => {
                self.record_element_psvi(node, psvi_type_ref, super::super::TypeKind::Complex);
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When no assertion needs type chains the additional private map is never consulted; PSVI is recorded separately and type-chain construction charges no validation work.")]
                self.collect_node_types {
                    self.record_node_type(node, self.complex_content_chain(&ct));
                }
                // Contribute this element's `inheritable` attributes to the inherited-attribute set
                // seen by descendants' assertions / conditional type assignment, then restore it so
                // this element's own assertions see only its ancestors' inherited attributes.
                let depth = self.inherited_attrs.len();
                let mut defaulted =
                    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "An unnecessary default push only initializes or prunes unused storage; declarations without missing inheritable defaults add no live nodes and charge no work.")]
                    false;
                let contributed = self.inheritable_attr_nodes(node, &ct, &mut defaulted);
                self.inherited_attrs.extend(contributed);
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The extra push when no inheritable default is missing adds no live node; it only initializes or prunes unused storage without charging work.")]
                defaulted {
                    self.push_inherited_defaults(node, &ct, path);
                }
                let default = decl.default.as_ref().or(decl.fixed.as_ref());
                let simple_content = self.check_complex_element(node, &ct, default, path);
                self.inherited_attrs.truncate(depth);
                if self.resource_failed() {
                    return;
                }
                let simple_value = simple_content
                    .as_ref()
                    .map(|(st, effective, _)| (st, effective.as_ref()));
                self.check_asserts(node, &ct, simple_value, path);
                let fixed_value = simple_content.as_ref().map(|(st, effective, raw_empty)| {
                    (st, if *raw_empty { "" } else { effective.as_ref() })
                });
                self.check_complex_fixed(node, fixed_value, decl, path);
            }
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "check_identity_constraints iterates the supplied slice directly; an empty slice performs no work or state changes.")]
        !decl.constraints.is_empty() {
            self.check_identity_constraints(node, &decl.constraints, path);
        }
    }

    /// Reuse a schema-owned plan, or compile an ad-hoc expression in this checker.
    /// Malformed expressions remain errors at their instance assessment sites.
    pub(super) fn compiled_xpath(&self, expr: &str) -> Option<Arc<XPath>> {
        if let Some(xp) = self.schema.preparation.xpaths.get(expr) {
            return xp.clone();
        }
        if let Some(xp) = self.xpath_cache.borrow().get(expr) {
            return Some(Arc::clone(xp));
        }
        let xp = Arc::new(XPath::compile(expr).ok()?);
        self.xpath_cache
            .borrow_mut()
            .insert(Box::from(expr), Arc::clone(&xp));
        Some(xp)
    }

    pub(super) fn check_asserts(
        &mut self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        simple_content: Option<(&Arc<SimpleType>, &str)>,
        path: Path<'_>,
    ) {
        if self.resource_failed() || ct.assertions.is_empty() {
            return;
        }
        // XSD 1.1 binds `$value` in every assertion: to the element's simple content value for a
        // simpleContent type, or to the empty sequence for complex (element) content — so
        // `empty($value)` holds there (§3.13.4.2; XSTS Assert/assert010 vs assert019).
        let (value_binding, value_chain) = if let Some((st, raw)) = simple_content {
            // A list-valued simple content binds `$value` to the *sequence* of its items (so
            // `count($value)` / `every $x in data($value) …` see each member), matching the
            // simpleType assertion rule; other varieties bind the single value (XSD 1.1 §3.13.4.2;
            // XSTS ibmData assert/assert_035).
            let normalized = apply_white_space(effective_white_space(st), raw);
            let binding = if matches!(st.variety, SimpleVariety::List(_)) {
                Value::Seq(
                    split_xml_whitespace(&normalized)
                        .map(|t| Value::Str(t.to_string()))
                        .collect(),
                )
            } else {
                Value::Str(normalized.into_owned())
            };
            (binding, Some(self.variety_chain(st)))
        } else {
            (Value::Seq(Vec::new()), None)
        };
        let value_binding = Arc::new(value_binding);
        let mut base_context = None;
        for assertion in &ct.assertions {
            if self.resource_failed() {
                return;
            }
            let Some(xp) = self.compiled_xpath(&assertion.test) else {
                self.err(
                    ValidationErrorCategory::Assertion,
                    path,
                    "invalid xs:assert XPath",
                );
                continue;
            };
            match self
                .xpath_budget
                .charge_work(1)
                .and_then(|()| self.xpath_budget.charge_clone(&value_binding))
            {
                Ok(()) => {}
                Err(error) => {
                    self.err(
                        ValidationErrorCategory::ResourceLimit,
                        path,
                        &format!("xs:assert XPath failed: {error}"),
                    );
                    return;
                }
            }
            let (base, with_defaults) = base_context.get_or_insert_with(|| {
                let mut context = self
                    .xpath_context()
                    .with_shared_variable("value", Arc::clone(&value_binding))
                    .with_context_root(node.handle());
                // Descendants stay typed, but the assertion root is untyped and subtree-confined.
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When collection is disabled node_types remains None, so explicitly marking the root untyped gives the same untyped XPath context as the default")]
                self.collect_node_types {
                    if let Some(types) = &self.node_types {
                        context = context.with_node_types(Arc::clone(types));
                    }
                    context = context.with_untyped_node(node.handle());
                }
                if let Some(chain) = &value_chain {
                    context = context.with_value_type(Arc::clone(chain));
                }
                let mut with_defaults = false;
                if !self.inherited_attrs.is_empty() {
                    let inherited = self.effective_inherited_attrs();
                    with_defaults = self.inherits_defaults(&inherited);
                    #[cfg(test)]
                    INHERITED_CONTEXT_BINDINGS.with(|count| count.set(count.get() + 1));
                    context = context.with_inherited_attributes(inherited);
                }
                (context, with_defaults)
            });
            let with_defaults = *with_defaults;
            let mut cx = base.clone().with_shared_namespaces(&assertion.namespaces);
            if let Some(ns) = &assertion.default_ns {
                cx = cx.with_default_element_namespace(ns);
            }
            let value =
                if with_defaults && let Some(value) = self.evaluate_with_defaults(&xp, node, &cx) {
                    value
                } else {
                    xp.evaluate_with(node, &cx)
                };
            match value {
                Ok(value) if value.to_boolean() => {}
                Ok(_) => self.err(
                    ValidationErrorCategory::Assertion,
                    path,
                    "xs:assert test evaluated to false",
                ),
                Err(e) => self.err(
                    Self::xpath_error_category(&e, ValidationErrorCategory::Assertion),
                    path,
                    &format!("xs:assert XPath failed: {e}"),
                ),
            }
        }
    }

    /// The XSD 1.1 `[inherited attributes]` visible to the element currently being assessed.
    ///
    /// [`Self::inherited_attrs`] is an append-only stack in ancestor order, outermost first, which
    /// is what makes the `truncate` restore in the caller cheap. It is not the inherited set on its
    /// own: §3.3.5.6 clause 2 excludes a potentially-inherited attribute when *a descendant of its
    /// owner element* contributes one with the same expanded name, so where an inheritable
    /// attribute is re-specified further down the ancestor chain the nearest ancestor's value is
    /// the one that applies. Scanning from the top of the stack and keeping the first occurrence of
    /// each expanded name resolves that; the result is put back in ancestor order.
    fn effective_inherited_attrs(&self) -> Vec<NodeHandle> {
        let mut out: Vec<NodeHandle> = Vec::with_capacity(self.inherited_attrs.len());
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Both the hash-set and linear-scan branches deduplicate inherited attributes in identical order with zero work charges or side effects.")]
        self.inherited_attrs.len() > 16 {
            let mut names = set_with_capacity(self.inherited_attrs.len());
            out.extend(
                self.inherited_attrs
                    .iter()
                    .rev()
                    .copied()
                    .filter(|&handle| names.insert(self.inherited_attr_name(handle))),
            );
        } else {
            for &a in self.inherited_attrs.iter().rev() {
                let name = self.inherited_attr_name(a);
                let overridden = out.iter().any(|&k| self.inherited_attr_name(k) == name);
                if !overridden {
                    out.push(a);
                }
            }
        }
        out.reverse();
        out
    }

    /// The namespace and local name of inherited attribute `handle`.
    fn inherited_attr_name(&self, handle: NodeHandle) -> (Option<&str>, Option<&str>) {
        if let Some(added) = self
            .inherited_defaults
            .as_deref()
            .and_then(|defaults| defaults.get(handle))
        {
            return (added.namespace.as_deref(), Some(added.local.as_str()));
        }
        let attribute = NodeRef::new(self.doc, handle);
        (attribute.namespace_uri(), attribute.local_name())
    }

    /// Whether the inherited attributes `inherited` hold a defaulted attribute, which only
    /// [`Self::evaluate_with_defaults`] can resolve.
    // #[gamma::skip(fn_value.bool_true, tag="equivalent", reason="An unnecessary evaluate_with_defaults attempt either returns None and uses the original navigator, or uses a view that forwards all native handles unchanged. With no added inherited handle neither branch changes the expression or its XPath work charges.")]
    fn inherits_defaults(&self, inherited: &[NodeHandle]) -> bool {
        self.inherited_defaults
            .as_deref()
            .is_some_and(|defaults| defaults.any_added(inherited))
    }

    /// Evaluate `xp` on `node` in a view of the instance that has the defaulted attributes in the
    /// inherited attributes of `cx` as nodes, or `None` before the first defaulted attribute.
    #[cold]
    #[inline(never)]
    fn evaluate_with_defaults(
        &self,
        xp: &XPath,
        node: NodeRef<'a, N>,
        cx: &Context,
    ) -> Option<crate::Result<Value>> {
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Both callers enter only when inherits_defaults returned true: an added inherited handle proves defaults, its identity, and its initialized name table exist, so both Option propagations succeed.")]
        let view = self.inherited_defaults.as_deref()?.view(self.doc)?;
        #[cfg(test)]
        tests::PROJECTED_EVALUATIONS.with(|count| count.set(count.get() + 1));
        Some(xp.evaluate_with(NodeRef::new(view.as_navigator(), node.handle()), cx))
    }

    /// Add the inheritable attributes that `ct` defaults on `node` to the inherited set.
    #[cold]
    #[inline(never)]
    fn push_inherited_defaults(&mut self, node: NodeRef<'a, N>, ct: &ComplexType, path: Path<'_>) {
        let defaults = self.inherited_defaults.get_or_insert_default();
        defaults.retain_live(&self.inherited_attrs);
        for declaration in ct.attributes.iter().filter(|decl| decl.inheritable) {
            let Some(value) = Self::default_value(declaration) else {
                continue;
            };
            if Self::specified_attribute(node, declaration).is_some() {
                continue;
            }
            match defaults.push(
                node,
                declaration.namespace.as_ref(),
                &declaration.name,
                value,
            ) {
                Ok(handle) => self.inherited_attrs.push(handle),
                Err(error) => {
                    self.err(
                        ValidationErrorCategory::ResourceLimit,
                        path,
                        &format!("inherited attribute failed: {error}"),
                    );
                    break;
                }
            }
        }
    }

    /// The attribute nodes on `node` whose governing declaration is `inheritable="true"` — the
    /// attributes this element contributes to the XSD 1.1 inherited-attribute set for its
    /// descendants (§3.3.5.6). The governing declaration is the type's attribute use or, for an
    /// attribute a `strict`/`lax` `anyAttribute` admits, the global declaration it is assessed
    /// against.
    ///
    /// Sets `defaulted` when `node` omits an inheritable attribute use that has a default or fixed
    /// value, which [`Self::push_inherited_defaults`] adds to that set.
    pub(super) fn inheritable_attr_nodes(
        &self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        defaulted: &mut bool,
    ) -> Vec<NodeHandle> {
        let wildcard = ct
            .attribute_wildcard
            .as_ref()
            .filter(|w| self.schema.xsd11 && w.process != ProcessContents::Skip);
        let mut out =
        // #[gamma::skip(match_arm.never_matches, tag="equivalent", reason="For the empty declaration slice the fallback filters an empty iterator, reserves zero elements and sets no default flag. It produces the identical empty vector; wildcard collection after the match is unchanged.")]
        match ct.attributes.as_slice() {
            [] => Vec::new(),
            // #[gamma::skip(match_guard.always_false, tag="equivalent", reason="A sole non-inheritable declaration is excluded by both the summary's inheritable slots and the fallback inheritable filter, producing the same empty vector without setting defaulted.")]
            [decl] if !decl.inheritable => Vec::new(),
            _ => {
                if let Some(summary) = self.schema.attribute_summary(ct) {
                    Self::collect_inheritable_attr_nodes(
                        node,
                        summary.inheritable.iter().map(|&slot| &ct.attributes[slot]),
                        defaulted,
                    )
                } else {
                    Self::collect_inheritable_attr_nodes(
                        node,
                        ct.attributes.iter().filter(|decl| decl.inheritable),
                        defaulted,
                    )
                }
            }
        };
        if let Some(wildcard) = wildcard {
            self.collect_wildcard_inheritable_attr_nodes(node, ct, wildcard, &mut out);
        }
        out
    }

    fn collect_wildcard_inheritable_attr_nodes(
        &self,
        node: NodeRef<'a, N>,
        ct: &ComplexType,
        wildcard: &Wildcard,
        out: &mut Vec<NodeHandle>,
    ) {
        // An attribute matching a sibling declaration is governed by that declaration and never
        // reaches the wildcard, so `##definedSibling` excludes nothing here.
        const NO_SIBLINGS: &BTreeSet<String> = &BTreeSet::new();
        let lookup = self.schema.attribute_index(ct);
        let attributes = node
            .as_element()
            .into_iter()
            .flat_map(crate::dom::ElementRef::attributes);
        for a in attributes.map(crate::dom::AttributeRef::as_node) {
            let ns = a.namespace_uri();
            let local = a.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "The checked AttributeRef has an expanded name, so this fallback is unreachable.")]
                "",
            );
            let declared = if let Some(lookup) = lookup {
                lookup
                    .find(&ct.attributes, ns, local)
                    .is_some_and(|slot| !ct.attributes[slot].prohibited)
            } else {
                ct.attributes
                    .iter()
                    .any(|d| !d.prohibited && d.namespace.as_deref() == ns && d.name == local)
            };
            if declared || is_xsi_attribute(ns, local) {
                continue;
            }
            let key = ExpandedKey::new(ns, local);
            if super::wildcards::wildcard_allows_key(
                wildcard,
                &key,
                self.schema,
                super::wildcards::WildKind::Attribute,
                NO_SIBLINGS,
            ) && self
                .schema
                .global_attribute_decls
                .get(key.as_str())
                .is_some_and(|decl| decl.inheritable)
            {
                out.push(a.handle());
            }
        }
    }

    fn collect_inheritable_attr_nodes<'d>(
        node: NodeRef<'a, N>,
        declarations: impl Iterator<Item = &'d AttributeDecl>,
        defaulted: &mut bool,
    ) -> Vec<NodeHandle> {
        let mut out = Vec::with_capacity(declarations.size_hint().0);
        for decl in declarations {
            if let Some(a) = Self::specified_attribute(node, decl) {
                out.push(a.handle());
            } else if Self::default_value(decl).is_some() {
                *defaulted = true;
            }
        }
        out
    }

    /// The attribute on `node` that `decl` names.
    fn specified_attribute(node: NodeRef<'a, N>, decl: &AttributeDecl) -> Option<NodeRef<'a, N>> {
        node.as_element()?
            .attributes()
            .map(crate::dom::AttributeRef::as_node)
            .find(|&a| {
                a.namespace_uri() == decl.namespace.as_deref() && a.local_name() == Some(&decl.name)
            })
    }

    /// The value that attribute use `decl` supplies when its attribute is absent.
    fn default_value(decl: &AttributeDecl) -> Option<&str> {
        if decl.prohibited {
            return None;
        }
        decl.default.as_deref().or(decl.fixed.as_deref())
    }

    pub(super) fn select_alternative_type<'d>(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &'d ElementDecl,
        path: Path<'_>,
    ) -> Option<&'d TypeRef> {
        for alt in &decl.alternatives {
            let matches = match &alt.test {
                None => true,
                Some(test) => {
                    // A well-formed `test` that raises a *dynamic* error at evaluation (e.g.
                    // `xs:int(@a)` on a non-integer value) means the alternative simply does not
                    // select — per XSD 1.1 §3.4.3 the ·actual value· is ·absent· — and is NOT a
                    // validation error (XSTS ibmData typeAlternatives/s3_12v07). A *malformed* test
                    // (compile error) is an alternative error, as before.
                    if let Some(xp) = self.compiled_xpath(test) {
                        if let Err(error) = self.xpath_budget.charge_work(1) {
                            self.err(
                                ValidationErrorCategory::ResourceLimit,
                                path,
                                &format!("xs:alternative XPath failed: {error}"),
                            );
                            return None;
                        }
                        let mut cx = self.xpath_context().with_shared_namespaces(&alt.namespaces);
                        if let Some(ns) = &alt.default_ns {
                            cx = cx.with_default_element_namespace(ns);
                        }
                        let mut with_defaults = false;
                        if !self.inherited_attrs.is_empty() {
                            let inherited = self.effective_inherited_attrs();
                            with_defaults = self.inherits_defaults(&inherited);
                            #[cfg(test)]
                            INHERITED_CONTEXT_BINDINGS.with(|count| count.set(count.get() + 1));
                            cx = cx.with_inherited_attributes(inherited);
                        }
                        let value = if with_defaults
                            && let Some(value) = self.evaluate_with_defaults(&xp, node, &cx)
                        {
                            value
                        } else {
                            xp.evaluate_with(node, &cx)
                        };
                        match value {
                            Ok(value) => value.to_boolean(),
                            Err(error)
                                if error.category() == crate::ErrorCategory::ResourceLimit =>
                            {
                                self.err(
                                    ValidationErrorCategory::ResourceLimit,
                                    path,
                                    &format!("xs:alternative XPath failed: {error}"),
                                );
                                return None;
                            }
                            Err(_) => false,
                        }
                    } else {
                        self.err(
                            ValidationErrorCategory::Assertion,
                            path,
                            "invalid xs:alternative XPath",
                        );
                        false
                    }
                }
            };
            if matches {
                return Some(&alt.type_ref);
            }
        }
        None
    }

    /// Record the PSVI type annotation for an element node (no-op unless PSVI recording is on).
    pub(super) fn record_element_psvi(
        &mut self,
        node: NodeRef<'a, N>,
        type_ref: Option<&TypeRef>,
        kind: super::super::TypeKind,
    ) {
        let Some(psvi) = self.psvi.as_mut() else {
            return;
        };
        let xsi = Self::xsi_type(node);
        let (name, namespace) = if let Some(xt) = xsi.as_deref() {
            let (prefix, local) = match xt.split_once(':') {
                Some((prefix, local)) => (Some(prefix), local),
                None => (None, xt),
            };
            (Some(local), node.namespace_for_prefix(prefix))
        } else {
            match type_ref {
                Some(TypeRef::Named { ns, .. })
                    if ns.as_deref() == Some(super::super::schema::ANONYMOUS_TYPE_NS) =>
                {
                    (None, None)
                }
                Some(TypeRef::Named { ns, local, .. }) => (
                    Some(local.as_str()),
                    ns.as_deref().filter(|ns| !ns.is_empty()),
                ),
                Some(TypeRef::Inline(_)) => (None, None),
                None => (Some("anyType"), Some(XSD_NS)),
            }
        };
        let info = self
            .element_type_memo
            .get_or_insert_with(TypeInfoMemo::default)
            .get(name, namespace, kind);
        psvi.record_element(node.handle(), info);
    }

    /// The PSVI type derivation chain (atomic type local names, most-derived first, built-in
    /// ancestors appended) of a simple type, for `instance of`. An atomic type yields its built-in
    /// derivation chain (so a value of `xs:int` also matches `xs:integer`/`xs:decimal`); a list or
    /// union value is not a single named atomic and is treated as `untypedAtomic`.
    pub(super) fn variety_chain(&self, st: &SimpleType) -> TypeChain {
        match &st.variety {
            SimpleVariety::Atomic(bi) => self.type_chain(Some(*bi)),
            _ => self.type_chain(None),
        }
    }

    /// The shared derivation chain of the atomic built-in `key`, or of `untypedAtomic` for `None`.
    fn type_chain(&self, key: Option<BuiltIn>) -> TypeChain {
        if let Some(chain) = self.type_chains.borrow().get(&key) {
            return Arc::clone(chain);
        }
        let chain: TypeChain = match key {
            Some(mut b) => {
                let mut chain = Vec::new();
                loop {
                    chain.push(b.xsd_name());
                    match builtin_base(b) {
                        Some(parent) => b = parent,
                        None => {
                            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "There is no builtin base left to advance to.")]
                            // #[gamma::skip(loop.delete_break, tag="outofmem", reason="Without termination the unchanged root built-in is appended indefinitely.")]
                            break;
                        }
                    }
                }
                chain.into()
            }
            None => TypeChain::from(["untypedAtomic"]),
        };
        self.type_chains
            .borrow_mut()
            .insert(key, Arc::clone(&chain));
        chain
    }

    /// The PSVI type derivation chain for an element of complex type: the simple-content type's
    /// chain for `simpleContent`, else `["untypedAtomic"]` for element/mixed content (which atomizes
    /// to untyped).
    pub(super) fn complex_content_chain(&self, ct: &ComplexType) -> TypeChain {
        if let Content::Simple(sr) = &ct.content {
            self.variety_chain(&self.resolve_simple(sr))
        } else {
            self.type_chain(None)
        }
    }

    /// Record a node's PSVI type derivation chain for `instance of`. Callers check
    /// [`Self::collect_node_types`] first, so that they build no chain when no assertion needs it.
    pub(super) fn record_node_type(&mut self, node: NodeRef<'a, N>, chain: TypeChain) {
        // Uncontended in practice: the `Arc` is only shared for the duration of an assertion's
        // evaluation, and nothing is recorded during one.
        Arc::make_mut(self.node_types.get_or_insert_default()).insert(node.handle(), chain);
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::doc_markdown, clippy::panic, reason = "test code")]

    use super::*;
    use crate::dom::DocumentLoadOptions;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::dom::{NodeSource as _, NodeStorage};
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::validate::model::{Assertion, OpenContentMode, TypeAlternative};
    use crate::xsd::validate::validate_for_test as validate;
    use core::cmp::Ordering;
    use core::iter;
    use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    std::thread_local! {
        pub(super) static PROJECTED_EVALUATIONS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn zero_dec11_prohibited_inheritable_defaults_do_not_create_nodes_or_flags() {
        let schema = Schema::new();
        let document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .expect("document");
        let root = document.document_element().expect("root").as_node();
        let mut prohibited = inherited_attribute("a", None, Some("forbidden"));
        prohibited.prohibited = true;
        let ct = ComplexType {
            attributes: vec![prohibited],
            ..super::super::ur_any_type()
        };
        let mut defaulted = false;
        assert_eq!(
            Checker::collect_inheritable_attr_nodes(root, ct.attributes.iter(), &mut defaulted)
                .as_slice(),
            []
        );
        assert!(!defaulted);
        let mut checker = Checker::new(&schema, &document);
        checker.push_inherited_defaults(root, &ct, Path::Root("r"));
        assert_eq!(checker.inherited_attrs.as_slice(), []);
    }

    #[test]
    fn element_validation_identity_scopes_resource_guards_and_error_type_paths() {
        // L44-51 & L299: active_identity_scopes push/pop and assessed_elements population/clearing.
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="plain" type="xs:string"/>
          <xs:element name="scoped">
            <xs:complexType><xs:sequence><xs:element name="item" type="xs:string"/></xs:sequence></xs:complexType>
            <xs:key name="k"><xs:selector xpath="item"/><xs:field xpath="."/></xs:key>
          </xs:element>
        </xs:schema>"#;
        let schema = super::super::super::parse::compile(xsd, &|_| None).expect("schema");

        // Unconstrained element leaves active_identity_scopes == 0 and does not insert into assessed_elements.
        let doc = Document::parse(StringEventReader::from_str("<plain>ok</plain>")).expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.check_element(
            root,
            schema.element_by(None, "plain").expect("decl"),
            Path::Root("plain"),
        );
        assert_eq!(checker.active_identity_scopes, 0);
        assert!(checker.assessed_elements.is_empty());

        // Constrained root increments/decrements active_identity_scopes and clears assessed_elements at 0.
        let doc = Document::parse(StringEventReader::from_str(
            "<scoped><item>1</item></scoped>",
        ))
        .expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.check_element(
            root,
            schema.element_by(None, "scoped").expect("decl"),
            Path::Root("scoped"),
        );
        assert_eq!(checker.active_identity_scopes, 0);
        assert!(checker.assessed_elements.is_empty());

        // Nested constrained element inside an outer active identity scope keeps assessed_elements populated.
        let mut checker = Checker::new(&schema, &doc);
        checker.active_identity_scopes = 1;
        checker.check_element(
            root,
            schema.element_by(None, "scoped").expect("decl"),
            Path::Root("scoped"),
        );
        assert_eq!(checker.active_identity_scopes, 1);
        assert!(!checker.assessed_elements.is_empty());
    }

    #[test]
    fn element_validation_resource_guards_and_error_type_paths() {
        // L249: resource failure during CTA stops before unresolved-type check.
        let cta_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r" type="xs:string">
            <xs:alternative test="true()" type="xs:string"/>
          </xs:element>
        </xs:schema>"#;
        let mut cta_schema = super::super::super::parse::compile_with_options(
            cta_xsd,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .expect("cta schema");
        let mut bad_decl = cta_schema.element_by(None, "r").expect("r").clone();
        bad_decl.type_ref = TypeRef::named_local("UnresolvedMissing");
        cta_schema.validation_work_limit = 0;
        let doc = Document::parse(StringEventReader::from_str("<r>ok</r>")).expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&cta_schema, &doc);
        checker.check_element_inner(root, &bad_decl, Path::Root("r"));
        assert!(
            checker
                .entries
                .iter()
                .all(|e| e.category() == ValidationErrorCategory::ResourceLimit),
            "{:?}",
            checker.entries
        );

        // L262: direct xs:error (without CTA alternative) must not report CTA-selected message.
        let err_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:error"/></xs:schema>"#;
        let err_schema = super::super::super::parse::compile_with_options(
            err_xsd,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .expect("err schema");
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("doc");
        let root = doc.document_element().expect("root").as_node();
        let mut checker = Checker::new(&err_schema, &doc);
        checker.check_element_inner(
            root,
            err_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert!(
            !checker
                .entries
                .iter()
                .any(|e| e.message().contains("conditional type assignment")),
            "{:?}",
            checker.entries
        );

        // L296: resource failure during xsi:type check returns before assessed_elements recording.
        let xsi_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="U"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>
          <xs:element name="r" type="U"/>
        </xs:schema>"#;
        let mut xsi_schema = super::super::super::parse::compile(xsi_xsd, &|_| None).expect("xsi");
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:int">not-an-int</r>"#,
        ))
        .expect("doc");
        let root = doc.document_element().expect("root").as_node();

        // L249: pre-existing resource failure stops before xsi:type work is charged.
        let mut checker_l249 = Checker::new(&xsi_schema, &doc);
        checker_l249.validation_work.set(100);
        checker_l249
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        checker_l249.check_element_inner(
            root,
            xsi_schema.element_by(None, "r").expect("r"),
            Path::Root("r"),
        );
        assert_eq!(checker_l249.validation_work.get(), 100);

        xsi_schema.validation_work_limit = 0;
        let mut checker = Checker::new(&xsi_schema, &doc);
        checker.active_identity_scopes = 1;
        checker.check_element_inner(
            root,
            xsi_schema.element_by(None, "r").expect("r"),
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
    }

    #[test]
    fn zero_dec11_xsi_controls_do_not_allocate_inheritable_wildcard_lookup_keys() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:anyAttribute processContents="lax"/></xs:complexType></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="false" xsi:type="T" xsi:noNamespaceSchemaLocation="schema.xsd"/>"#,
        )).expect("document");
        let checker = Checker::new(&schema, &document);
        assert!(matches!(
            ExpandedKey::new(Some(XSI_NS), "noNamespaceSchemaLocation"),
            ExpandedKey::Spilled(_)
        ));
        super::super::super::expanded_key::KEY_SPILLS.with(|count| count.set(0));
        let attrs = checker.inheritable_attr_nodes(
            document.document_element().expect("root").as_node(),
            &schema.complex_types["T"],
            &mut false,
        );
        assert_eq!(attrs.as_slice(), []);
        assert_eq!(
            super::super::super::expanded_key::KEY_SPILLS.with(Cell::get),
            0
        );
    }

    #[test]
    fn dec10_late_wildcard_inheritance_skips_declared_attributes_without_ending_the_scan() {
        let schema = super::super::super::parse::compile_with_options(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:t' targetNamespace='urn:t'><xs:attribute name='declared' inheritable='true'/><xs:attribute name='other' inheritable='true'/><xs:complexType name='T'><xs:attribute ref='t:declared'/><xs:anyAttribute processContents='lax'/></xs:complexType></xs:schema>",
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        ).expect("schema");
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:t='urn:t' t:declared='one' t:other='two'/>",
        ))
        .expect("instance");
        let root = document.document_element().expect("root").as_node();
        let expected: Vec<_> = root.attribute_nodes().map(NodeRef::handle).collect();
        let checker = Checker::new(&schema, &document);
        assert_eq!(
            checker.inheritable_attr_nodes(root, &schema.complex_types["T"], &mut false),
            expected,
        );
    }

    #[test]
    fn dec10_late_wildcard_inheritance_distinguishes_same_local_names_in_other_namespaces() {
        for wildcard in ["##any", "##local"] {
            let schema = super::super::super::parse::compile_with_options(
                &format!("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:t'><xs:attribute name='a' inheritable='true'/><xs:complexType name='T'><xs:attribute name='a'/><xs:anyAttribute namespace='{wildcard}' processContents='lax'/></xs:complexType></xs:schema>"),
                &|_| None,
                crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
            ).expect("schema");
            let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:t='urn:t' a='local' t:a='foreign'/>",
            ))
            .expect("instance");
            let root = document.document_element().expect("root").as_node();
            let checker = Checker::new(&schema, &document);
            let inherited =
                checker.inheritable_attr_nodes(root, &schema.complex_types["T"], &mut false);
            let values: Vec<_> = inherited
                .iter()
                .map(|&handle| NodeRef::new(&document, handle).string_value().into_owned())
                .collect();
            assert_eq!(
                values,
                if wildcard == "##any" {
                    vec!["foreign"]
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn campaign_empty_inheritance_avoids_shared_context_bindings_and_ignores_stale_default_nodes() {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.push_inherited_defaults(
            root,
            &ComplexType {
                attributes: vec![inherited_attribute("a", None, Some("stale"))],
                ..super::super::ur_any_type()
            },
            Path::Root("r"),
        );
        checker.inherited_attrs.clear();
        let ct = ComplexType {
            assertions: vec![Assertion {
                test: "empty(@a)".into(),
                namespaces: Arc::default(),
                default_ns: None,
            }],
            ..super::super::ur_any_type()
        };
        INHERITED_CONTEXT_BINDINGS.with(|count| count.set(0));
        PROJECTED_EVALUATIONS.with(|count| count.set(0));
        checker.check_asserts(root, &ct, None, Path::Root("r"));
        assert_eq!(checker.entries.len(), 0);
        assert_eq!(INHERITED_CONTEXT_BINDINGS.with(Cell::get), 0);
        assert_eq!(PROJECTED_EVALUATIONS.with(Cell::get), 0);
        let mut declaration = ElementDecl {
            name: "r".into(),
            namespace: None,
            type_ref: TypeRef::named_local("string"),
            implicit_any_type: false,
            nillable: false,
            is_abstract: false,
            block: super::super::super::model::DerivationSet::default(),
            default: None,
            fixed: None,
            substitution_group: Vec::new(),
            constraints: Vec::new(),
            alternatives: Vec::new(),
            reference: false,
            recursive: false,
        };
        declaration.alternatives.push(TypeAlternative {
            test: Some("empty(@a)".into()),
            type_ref: TypeRef::named_local("int"),
            namespaces: Arc::default(),
            default_ns: None,
        });
        assert!(
            checker
                .select_alternative_type(root, &declaration, Path::Root("r"))
                .is_some()
        );
        assert_eq!(INHERITED_CONTEXT_BINDINGS.with(Cell::get), 0);
        assert_eq!(PROJECTED_EVALUATIONS.with(Cell::get), 0);
    }

    #[test]
    fn campaign_element_resource_guards_stop_before_additional_provider_reads() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let doc = Document::parse(StringEventReader::from_str("<e>value</e>")).expect("document");
        let provider = ResourceNavigator {
            document: &doc,
            reads: AtomicUsize::new(0),
        };
        let root = NodeRef::new(
            &provider,
            doc.document_element_handle().expect("root").as_node(),
        );
        provider.reads.store(0, AtomicOrdering::Relaxed);
        let _controls = Checker::xsi_controls(root);
        let control_reads = provider.reads.swap(0, AtomicOrdering::Relaxed);
        let decl = schema.element_by(None, "e").expect("declaration");
        for inner in [false, true] {
            let mut checker = Checker::new(&schema, &provider);
            checker.err(
                ValidationErrorCategory::ResourceLimit,
                Path::Root("e"),
                "prior",
            );
            provider.reads.store(0, AtomicOrdering::Relaxed);
            if inner {
                checker.check_element_inner(root, decl, Path::Root("e"));
            } else {
                checker.check_element(root, decl, Path::Root("e"));
            }
            assert_eq!(
                provider.reads.load(AtomicOrdering::Relaxed),
                if inner { control_reads } else { 0 }
            );
        }
    }

    #[test]
    fn campaign_assertion_evaluation_exhaustion_does_not_prepare_later_expressions() {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let assertion = |test: &str| Assertion {
            test: test.into(),
            namespaces: Arc::default(),
            default_ns: None,
        };
        let ct = ComplexType {
            assertions: vec![assertion("count(1 to 1000) = 1000"), assertion("false()")],
            ..super::super::ur_any_type()
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.validation_work.set(3);
        checker.check_asserts(root, &ct, None, Path::Root("r"));
        assert!(checker.resource_failed());
        assert!(!checker.xpath_cache.borrow().contains_key("false()"));
    }

    fn inherited_attribute(
        name: &str,
        namespace: Option<&str>,
        default: Option<&str>,
    ) -> AttributeDecl {
        AttributeDecl {
            name: name.into(),
            namespace: namespace.map(Arc::from),
            simple_namespace: None,
            simple: SimpleRef::Named("xs:string".into()),
            required: false,
            fixed: None,
            prohibited: false,
            default: default.map(Into::into),
            inheritable: true,
        }
    }

    #[test]
    fn campaign_inherited_attributes_keep_nearest_values_and_ancestor_order() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r old='1' same='outer'><c middle='2' same='inner'/></r>",
        ))
        .expect("document");
        let root = doc.root().as_node().child_elements().next().expect("root");
        let child = root.as_node().child_elements().next().expect("child");
        let attributes = root
            .attributes()
            .chain(child.attributes())
            .map(|attribute| attribute.as_node().handle())
            .collect::<Vec<_>>();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.inherited_attrs = attributes.clone();
        assert_eq!(
            checker.effective_inherited_attrs(),
            vec![attributes[0], attributes[2], attributes[3]]
        );
    }

    #[test]
    fn wide_inherited_attribute_sets_keep_namespace_identity_and_nearest_values() {
        use core::fmt::Write as _;

        let mut xml =
            String::from("<r xmlns:p='urn:p' xmlns:q='urn:q' p:same='outer' q:same='other'");
        for index in 0..32 {
            write!(xml, " n{index}='value'").expect("fixture");
        }
        xml.push_str("><c p:same='inner'/></r>");
        let doc = Document::parse(StringEventReader::from_str(&xml)).expect("document");
        let root = doc.root().as_node().child_elements().next().expect("root");
        let child = root.as_node().child_elements().next().expect("child");
        let attributes: Vec<_> = root
            .attributes()
            .chain(child.attributes())
            .map(|attribute| attribute.as_node().handle())
            .collect();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.inherited_attrs = attributes.clone();
        assert_eq!(checker.effective_inherited_attrs(), attributes[1..]);
    }

    #[test]
    fn campaign_inherited_defaults_skip_missing_defaults_without_skipping_later_uses_and_prune_dead_nodes()
     {
        let schema = Schema::new();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let ct = ComplexType {
            attributes: vec![
                inherited_attribute("absent", None, None),
                inherited_attribute("present", None, Some("value")),
            ],
            ..super::super::ur_any_type()
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.push_inherited_defaults(root, &ct, Path::Root("r"));
        assert_eq!(checker.inherited_attrs.len(), 1);
        let first = checker.inherited_attrs[0];
        checker.inherited_attrs.clear();
        checker.push_inherited_defaults(root, &ct, Path::Root("r"));
        assert_eq!(
            checker.inherited_attrs,
            vec![first],
            "the dead stack entry is reused, not retained"
        );
        let mut defaulted = false;
        let missing = Checker::collect_inheritable_attr_nodes(
            root,
            iter::once(&ct.attributes[0]),
            &mut defaulted,
        );
        assert_eq!(missing.len(), 0);
        assert!(!defaulted);
    }

    #[test]
    fn campaign_specified_attributes_require_an_element_and_an_exact_expanded_name() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:right' xmlns:q='urn:wrong' q:a='wrong' p:a='right'/>",
        ))
        .expect("document");
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let declaration = inherited_attribute("a", Some("urn:right"), None);
        let found = Checker::specified_attribute(root, &declaration).expect("right attribute");
        assert_eq!(found.string_value(), "right");
        assert!(Checker::specified_attribute(doc.root().as_node(), &declaration).is_none());
        for key in [None, Some(BuiltIn::Int)] {
            let first = checker.type_chain(key);
            assert!(Arc::ptr_eq(&first, &checker.type_chain(key)));
        }
    }

    #[test]
    fn campaign_wildcard_inheritance_obeys_xsd_version_and_prohibited_local_uses() {
        let mut schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="a" type="xs:string" inheritable="true"/><xs:complexType name="T"><xs:attribute name="a" use="prohibited"/><xs:anyAttribute processContents="lax"/></xs:complexType></xs:schema>"#,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        ).expect("schema");
        schema.preparation.attribute_summaries.clear();
        schema.preparation.attributes.clear();
        let ct = Arc::make_mut(schema.complex_types.get_mut("T").expect("type"));
        ct.attributes.extend((0..31).map(|index| {
            let mut declaration = inherited_attribute(&format!("unused{index}"), None, None);
            declaration.inheritable = false;
            declaration
        }));
        let index =
            super::super::super::attribute_index::AttributeIndex::new(ct).expect("wide index");
        let key = ptr::from_ref(ct) as usize;
        schema.preparation.attributes.insert(key, index);
        let doc = Document::parse(StringEventReader::from_str("<r a='v'/>")).expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let attribute = root
            .as_element()
            .expect("element")
            .attributes()
            .next()
            .expect("attribute")
            .as_node()
            .handle();
        for indexed in [true, false] {
            if !indexed {
                schema.preparation.attributes.clear();
            }
            for xsd11 in [true, false] {
                schema.xsd11 = xsd11;
                let checker = Checker::new(&schema, &doc);
                assert_eq!(
                    checker.inheritable_attr_nodes(root, &schema.complex_types["T"], &mut false),
                    if xsd11 { vec![attribute] } else { vec![] }
                );
            }
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "known-valid fixtures")]
    fn latest_element_resource_guards_and_implicit_alternative_keep_their_admission_order() {
        let doc = Document::parse(StringEventReader::from_str("<e/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e"><xs:alternative test="true()" type="xs:string"/></xs:element></xs:schema>"#,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        ).unwrap();
        schema.has_unresolved_types = true;
        let mut decl = schema.element_by(None, "e").unwrap().clone();
        decl.type_ref = TypeRef::named_local("missing");
        decl.implicit_any_type = false;
        decl.alternatives.clear();
        for inner in [false, true] {
            let mut checker = Checker::new(&schema, &doc);
            checker.err(
                ValidationErrorCategory::ResourceLimit,
                Path::Root("e"),
                "prior",
            );
            if inner {
                checker.check_element_inner(root, &decl, Path::Root("e"));
            } else {
                checker.check_element(root, &decl, Path::Root("e"));
            }
            assert_eq!(checker.entries.len(), 1);
        }
        decl.implicit_any_type = true;
        decl.alternatives = schema.element_by(None, "e").unwrap().alternatives.clone();
        let mut checker = Checker::new(&schema, &doc);
        checker.check_element(root, &decl, Path::Root("e"));
        assert_eq!(checker.entries.len(), 0);
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "known-valid fixtures")]
    fn latest_assertion_early_exits_do_not_allocate_value_type_chains_and_error_stops_later_assertions()
     {
        let schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:assert test="true()"/></xs:complexType></xs:schema>"#, &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        ).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let simple = Arc::new(SimpleType::atomic(BuiltIn::String));
        for prior_failure in [false, true] {
            let mut ct = (*schema.complex_types["T"]).clone();
            if !prior_failure {
                ct.assertions.clear();
            }
            let mut checker = Checker::new(&schema, &doc);
            if prior_failure {
                checker.err(
                    ValidationErrorCategory::ResourceLimit,
                    Path::Root("r"),
                    "prior",
                );
            }
            checker.check_asserts(root, &ct, Some((&simple, "value")), Path::Root("r"));
            assert_eq!(checker.type_chains.borrow().len(), 0);
            assert_eq!(checker.entries.len(), usize::from(prior_failure));
        }
        let mut ct = (*schema.complex_types["T"]).clone();
        ct.assertions[0].test = "concat('a', 'b') = 'ab'".into();
        let mut second = ct.assertions[0].clone();
        second.test = ")(".into();
        ct.assertions.push(second);
        let mut checker = Checker::new(&schema, &doc);
        checker.xpath_budget = MaterializationBudget::new(0);
        checker.check_asserts(root, &ct, None, Path::Root("r"));
        assert_eq!(checker.entries.len(), 1);
        assert!(checker.resource_failed());
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "known-valid fixtures")]
    fn latest_assertions_charge_one_unit_beyond_the_same_xpath_evaluation() {
        let schema = super::super::super::parse::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:assert test="true()"/></xs:complexType></xs:schema>"#, &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        ).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut actual = Checker::new(&schema, &doc);
        actual.validation_work.set(1000);
        actual.check_asserts(root, &schema.complex_types["T"], None, Path::Root("r"));
        assert_eq!(actual.entries.len(), 0);
        let reference = Checker::new(&schema, &doc);
        reference.validation_work.set(1000);
        let xp = reference.compiled_xpath("true()").unwrap();
        assert_eq!(
            xp.evaluate_with(root, &reference.xpath_context()).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            actual.validation_work.get() + 1,
            reference.validation_work.get()
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "known-valid fixtures")]
    fn campaign_alternative_selection_charges_one_unit_beyond_the_same_xpath_evaluation() {
        let schema = super::super::super::parse::compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:alternative test="true()" type="xs:string"/></xs:element></xs:schema>"#, &|_| None).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let decl = schema.element_by(None, "r").unwrap();
        let mut actual = Checker::new(&schema, &doc);
        actual.validation_work.set(1000);
        assert!(
            actual
                .select_alternative_type(root, decl, Path::Root("r"))
                .is_some()
        );
        assert_eq!(actual.entries.len(), 0);
        let reference = Checker::new(&schema, &doc);
        reference.validation_work.set(1000);
        let xp = reference.compiled_xpath("true()").unwrap();
        assert_eq!(
            xp.evaluate_with(
                root,
                &reference
                    .xpath_context()
                    .with_shared_namespaces(&decl.alternatives[0].namespaces)
            )
            .unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            actual.validation_work.get() + 1,
            reference.validation_work.get()
        );
    }

    struct ResourceNavigator<'a> {
        document: &'a Document,
        reads: AtomicUsize,
    }

    macro_rules! forward_resource_navigation {
        ($(fn $name:ident => $read:ident(&self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
            $(fn $name(&self $(, $arg: $ty)*) -> $ret {
                self.reads.fetch_add(1, AtomicOrdering::Relaxed);
                self.document.$read($($arg),*)
            })*
        };
    }

    impl NodeStorage for ResourceNavigator<'_> {
        #[cfg(feature = "readwrite-dom")]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.document.storage_same_node(a, b)
        }

        forward_resource_navigation! {
            fn local_len => storage_len(&self) -> usize;
            fn local_resolve => storage_resolve(&self, node: NodeHandle) -> Result<usize, crate::dom::NodeAccessError>;
            fn local_handle => storage_handle(&self, node: usize) -> NodeHandle;
            fn local_root => storage_root(&self) -> usize;
            fn local_kind => storage_kind(&self, node: usize) -> crate::NodeKind;
            fn local_parent => storage_parent(&self, node: usize) -> Option<usize>;
            fn local_first_child => storage_first_child(&self, node: usize) -> Option<usize>;
            fn local_next_sibling => storage_next_sibling(&self, node: usize) -> Option<usize>;
            fn local_prev_sibling => storage_prev_sibling(&self, node: usize) -> Option<usize>;
            fn local_first_attribute => storage_first_attribute(&self, node: usize) -> Option<usize>;
            fn local_next_attribute => storage_next_attribute(&self, node: usize) -> Option<usize>;
            fn local_first_namespace => storage_first_namespace(&self, node: usize) -> Option<usize>;
            fn local_next_namespace => storage_next_namespace(&self, node: usize) -> Option<usize>;
            fn local_document_order => storage_document_order(&self, left: usize, right: usize) -> Ordering;
            fn local_qname => storage_qname(&self, node: usize) -> Option<crate::QName>;
            fn local_expanded_name => storage_expanded_name(&self, node: usize) -> Option<crate::ExpandedName>;
            fn local_string_value => storage_string_value(&self, node: usize) -> Cow<'_, str>;
            fn local_interner => interner(&self) -> &crate::Interner;
            fn local_pi_target => storage_pi_target(&self, node: usize) -> Option<&str>;
            fn local_namespace_node_name => storage_namespace_node_name(&self, node: usize) -> Option<&str>;
            fn local_namespace_binding => storage_namespace_binding(&self, node: usize) -> Option<(Option<crate::Atom>, crate::Atom)>;
        }
    }

    fn errors_for(body: &str, xml: &str) -> String {
        let xsd =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        match validate(&xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        }
    }

    fn mutation_recursive_plan(
        update: impl FnOnce(&mut ElementDecl, &mut ComplexType),
    ) -> (bool, Vec<String>) {
        fast_path_with_declaration(RECURSIVE, "<n/>", |decl| {
            let mut child = decl.clone();
            child.recursive = true;
            child.reference = false;
            let mut ct = ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                mixed: false,
                is_abstract: false,
                assertions: Vec::new(),
                open_content: None,
                content: Content::Elements(Group {
                    compositor: Compositor::Sequence,
                    particles: vec![Particle {
                        term: Term::Element(child),
                        min_occurs: 0,
                        max_occurs: MaxOccurs::Unbounded,
                    }],
                }),
                ..super::super::ur_any_type()
            };
            update(decl, &mut ct);
            decl.type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(ct))));
        })
    }

    #[test]
    fn mutation_recursive_fast_path_requires_complete_plain_declarations() {
        assert_eq!(mutation_recursive_plan(|_, _| {}), (true, Vec::new()));
        let updates: &[fn(&mut ElementDecl, &mut ComplexType)] = &[
            |decl, _| decl.nillable = true,
            |decl, _| decl.default = Some("value".into()),
            |decl, _| {
                decl.alternatives.push(TypeAlternative {
                    test: None,
                    type_ref: decl.type_ref.clone(),
                    namespaces: Arc::default(),
                    default_ns: None,
                });
            },
            |_, ct| ct.is_abstract = true,
            |_, ct| {
                ct.assertions.push(Assertion {
                    test: "false()".into(),
                    namespaces: Arc::default(),
                    default_ns: None,
                });
            },
            |_, ct| {
                ct.attribute_wildcard = Some(Wildcard {
                    namespace: WildcardNs::Any,
                    process: ProcessContents::Skip,
                    not_qnames: Vec::new(),
                });
            },
            |_, ct| {
                ct.open_content = Some(OpenContent {
                    mode: OpenContentMode::Suffix,
                    wildcard: Wildcard {
                        namespace: WildcardNs::Any,
                        process: ProcessContents::Skip,
                        not_qnames: Vec::new(),
                    },
                });
            },
            |_, ct| {
                if let Content::Elements(group) = &mut ct.content {
                    group.compositor = Compositor::Choice;
                }
            },
            |_, ct| {
                if let Content::Elements(group) = &mut ct.content
                    && let Term::Element(child) = &mut group.particles[0].term
                {
                    child.recursive = false;
                    child.reference = false;
                }
            },
            |_, ct| {
                if let Content::Elements(group) = &mut ct.content
                    && let Term::Element(child) = &mut group.particles[0].term
                {
                    child.namespace = Some("urn:other".into());
                }
            },
        ];
        for (index, update) in updates.iter().enumerate() {
            assert_eq!(
                mutation_recursive_plan(update),
                (false, Vec::new()),
                "admission case {index}"
            );
        }
    }

    #[test]
    fn mutation_recursive_refusals_precede_later_siblings_depth_failures() {
        let depth = MAX_VALIDATION_DEPTH + 2;
        let xml = format!(
            "<n><n a='1'/>{}{}</n>",
            "<n>".repeat(depth),
            "</n>".repeat(depth)
        );
        let options = crate::dom::DocumentLoadOptions::from(crate::dom::DocumentOptions::from(
            crate::stream::ReaderOptions::default().with_max_depth(depth + 8),
        ));
        let doc = Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &xml,
                options.document_options().reader_options(),
            ),
            &options,
            None,
        )
        .expect("bounded deep instance");
        let schema = crate::xsd::validate::parse::compile(
            &format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{RECURSIVE}</xs:schema>"#
            ),
            &|_| None,
        )
        .expect("recursive schema");
        let root = doc.document_element_handle().expect("root");
        let decl = schema.element_by(None, "n").expect("declaration");
        let mut checker = Checker::new(&schema, &doc);
        assert!(!checker.check_plain_recursive_tree(
            NodeRef::new(checker.doc, root.as_node()),
            decl,
            Path::Root("n")
        ));
        assert!(
            checker.messages().is_empty(),
            "the general path owns a tree with an unassessable earlier sibling"
        );
    }

    #[test]
    fn mutation_inner_resource_limits_stop_before_fixed_value_checks() {
        for ty in ["T", "C"] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:values">
            <xs:simpleType name="T"><xs:restriction base="xs:QName"><xs:pattern value="p:[ab]*c"/></xs:restriction></xs:simpleType>
            <xs:complexType name="C"><xs:simpleContent><xs:extension base="T"/></xs:simpleContent></xs:complexType>
            <xs:element name="r" type="{ty}" fixed="p:ac"/></xs:schema>"#
            );
            let mut schema =
                crate::xsd::validate::parse::compile(&source, &|_| None).expect("schema");
            schema.validation_work_limit = 1;
            let doc = Document::parse(StringEventReader::from_str(
                "<r xmlns:p='urn:values'>p:other</r>",
            ))
            .expect("instance");
            let root = doc.document_element_handle().expect("root");
            let mut reads = Vec::new();
            for fixed in [false, true] {
                let mut decl = schema.element_by(None, "r").expect("declaration").clone();
                if !fixed {
                    decl.fixed = None;
                }
                let navigator = ResourceNavigator {
                    document: &doc,
                    reads: AtomicUsize::new(0),
                };
                let mut checker = Checker::new(&schema, &navigator);
                checker.check_element_inner(
                    NodeRef::new(checker.doc, root.as_node()),
                    &decl,
                    Path::Root("r"),
                );
                assert!(checker.resource_failed());
                reads.push(navigator.reads.load(AtomicOrdering::Relaxed));
                checker.restore_resource_failure();
                assert_eq!(
                    checker.messages().len(),
                    1,
                    "{ty}: {:?}",
                    checker.messages()
                );
                assert!(
                    checker.messages()[0].contains("work"),
                    "{:?}",
                    checker.messages()
                );
            }
            assert!(reads[0] > 0);
            assert_eq!(
                reads[0], reads[1],
                "{ty}: no fixed-value provider access after exhaustion"
            );
        }
    }

    #[test]
    fn mutation_alternative_psvi_and_xsi_override_keep_the_selected_type() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="r"><xs:alternative test="true()" type="xs:int"/></xs:element></xs:schema>"#;
        let doc = Document::parse(StringEventReader::from_str("<r>5</r>")).expect("instance");
        let schema_doc =
            Document::parse(StringEventReader::from_str(source)).expect("schema document");
        let crate::CompilationStep::Complete(schema) =
            crate::xsd::Schema::compile(schema_doc).expect("schema")
        else {
            panic!("no imports");
        };
        let psvi = schema
            .validate_psvi(&doc)
            .expect("assessment")
            .into_result()
            .expect("valid");
        let info = psvi
            .element_type(doc.document_element_handle().expect("root"))
            .expect("type");
        assert_eq!(info.name.as_deref(), Some("int"));
        assert_eq!(info.namespace.as_deref(), Some(XSD_NS));
        let mut schema = crate::xsd::validate::parse::compile(source, &|_| None).expect("schema");
        schema.validation_work_limit = 0;
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:string">5</r>"#,
        )).expect("instance");
        let root = doc.document_element_handle().expect("root");
        let mut checker = Checker::new(&schema, &doc);
        checker.check_element_inner(
            NodeRef::new(checker.doc, root.as_node()),
            schema.element_by(None, "r").expect("declaration"),
            Path::Root("r"),
        );
        assert!(
            checker.resource_failed(),
            "xsi:type must not bypass alternative evaluation"
        );
        assert!(
            checker
                .messages()
                .iter()
                .any(|m| m.contains("validation work limit")),
            "exhausted budget during CTA must report work limit: {:?}",
            checker.messages()
        );
    }

    #[test]
    fn exhausted_inherited_defaults_stop_with_one_resource_failure() {
        let schema = crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &|_| None,
        )
        .expect("schema compiles");
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid instance");
        let root = doc.document_element_handle().expect("a document element");
        let attribute = |name: &str| AttributeDecl {
            name: name.to_string().into(),
            namespace: None,
            simple_namespace: None,
            simple: SimpleRef::Named("xs:string".to_string().into()),
            required: false,
            fixed: None,
            prohibited: false,
            default: Some("en".to_string().into()),
            inheritable: true,
        };
        let ct = ComplexType {
            attributes: vec![attribute("a"), attribute("b")],
            ..super::super::ur_any_type()
        };
        let mut checker = Checker::new(&schema, &doc);
        checker.inherited_defaults = Some(Box::new(InheritedDefaults::exhausted()));
        checker.push_inherited_defaults(
            NodeRef::new(checker.doc, root.as_node()),
            &ct,
            Path::Root("r"),
        );
        let messages = checker.messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains("inherited attribute failed")
                && messages[0].contains("inherited attribute capacity exceeded"),
            "{messages:?}"
        );
        assert!(
            checker.inherited_attrs.is_empty(),
            "{:?}",
            checker.inherited_attrs
        );
        assert!(checker.resource_failed());
    }

    /// The iterative fast path for a plain self-recursive element tree.
    const RECURSIVE: &str = r#"<xs:element name="n" type="Node"/>
        <xs:complexType name="Node">
          <xs:sequence>
            <xs:element ref="n" minOccurs="0" maxOccurs="unbounded"/>
          </xs:sequence>
        </xs:complexType>"#;

    /// Run [`Checker::check_plain_recursive_tree`] on `xml`'s document element, returning whether
    /// it took the verdict and what it reported.
    fn fast_path(body: &str, xml: &str) -> (bool, Vec<String>) {
        fast_path_with_declaration(body, xml, |_| {})
    }

    fn fast_path_with_declaration(
        body: &str,
        xml: &str,
        update: impl FnOnce(&mut ElementDecl),
    ) -> (bool, Vec<String>) {
        let xsd =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        let schema =
            crate::xsd::validate::parse::compile(&xsd, &|_| None).expect("schema compiles");
        let doc = Document::parse(StringEventReader::from_str(xml)).expect("valid instance");
        let root = doc.document_element_handle().expect("a document element");
        let mut decl = schema
            .element_by(None, "n")
            .expect("the `n` declaration")
            .clone();
        update(&mut decl);
        let mut checker = Checker::new(&schema, &doc);
        let taken = checker.check_plain_recursive_tree(
            NodeRef::new(checker.doc, root.as_node()),
            &decl,
            Path::Root("n"),
        );
        (taken, checker.messages())
    }

    /// An assertion evaluated before any node type is recorded still runs, over an untyped tree.
    #[test]
    fn assertions_run_before_any_node_type_is_recorded() {
        let doc =
            Document::parse(StringEventReader::from_str(r#"<r a="1"/>"#)).expect("valid instance");
        let root = doc.document_element_handle().expect("a document element");
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        checker.collect_node_types = true;
        let assertion = |test: &str| crate::xsd::validate::model::Assertion {
            test: test.into(),
            namespaces: crate::xpath::SharedNamespaces::default(),
            default_ns: None,
        };
        let ct = ComplexType {
            assertions: vec![assertion("@a = '1'"), assertion("@a = '2'")],
            ..super::super::ur_any_type()
        };
        checker.check_asserts(
            NodeRef::new(checker.doc, root.as_node()),
            &ct,
            None,
            Path::Root("r"),
        );
        let errors = checker.messages();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("xs:assert test evaluated to false"));
        assert!(checker.node_types.is_none());
    }

    /// Every reason the fast path refuses a node hands the element back to the general path, which
    /// then reports the problem; accepting it there instead would silently pass invalid content.
    #[test]
    fn the_plain_recursive_fast_path_bails_out_on_everything_it_cannot_assess() {
        let (taken, errors) = fast_path(RECURSIVE, "<n><n/><n><n/></n></n>");
        assert!(taken, "a well-formed recursive tree is assessed here");
        assert!(errors.is_empty(), "and reports nothing: {errors:?}");

        for (xml, why) in [
            (r#"<n a="1"/>"#, "an attribute is not assessable here"),
            ("<n>text</n>", "non-whitespace text is not assessable here"),
            (
                "<n><other/></n>",
                "a differently named child is not this declaration's",
            ),
            (
                r#"<n><n xmlns="urn:x"/></n>"#,
                "a child in another namespace is not this declaration's",
            ),
            (
                r#"<n><n/><n a="1"/></n>"#,
                "the refusal applies at every depth, not only at the root",
            ),
        ] {
            let (taken, errors) = fast_path(RECURSIVE, xml);
            assert!(!taken, "{why}: {xml}");
            assert!(
                errors.is_empty(),
                "and it reports nothing itself: {errors:?}"
            );
        }

        // End to end, the general path then reports each of them.
        for xml in [
            r#"<n a="1"/>"#,
            "<n>text</n>",
            "<n><other/></n>",
            r#"<n><n xmlns="urn:x"/></n>"#,
        ] {
            assert!(
                !errors_for(RECURSIVE, xml).is_empty(),
                "{xml} must be rejected"
            );
        }
    }

    /// The occurrence bounds are enforced from both ends before the fast path claims a verdict.
    #[test]
    fn the_plain_recursive_fast_path_enforces_both_occurrence_bounds() {
        let bounded = r#"<xs:element name="n" type="Node"/>
            <xs:complexType name="Node">
              <xs:sequence>
                <xs:element ref="n" minOccurs="0" maxOccurs="2"/>
              </xs:sequence>
            </xs:complexType>"#;
        assert!(
            fast_path(bounded, "<n><n/><n/></n>").0,
            "two children are within bounds"
        );
        assert!(
            !fast_path(bounded, "<n><n/><n/><n/></n>").0,
            "three children exceed maxOccurs"
        );
        assert!(
            !errors_for(bounded, "<n><n/><n/><n/></n>").is_empty(),
            "and the general path rejects them"
        );

        let required = r#"<xs:element name="n" type="Node"/>
            <xs:complexType name="Node">
              <xs:sequence>
                <xs:element ref="n" minOccurs="1" maxOccurs="1"/>
              </xs:sequence>
            </xs:complexType>"#;
        assert!(
            !fast_path(required, "<n><n/></n>").0,
            "the innermost element is missing its required child"
        );
        assert_ne!(errors_for(required, "<n><n/></n>"), "");
    }

    /// Beyond the iterative ceiling the fast path reports the depth itself and keeps the verdict,
    /// rather than handing a tree that deep to the natively recursive path.
    #[test]
    fn the_plain_recursive_fast_path_owns_the_depth_limit() {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{RECURSIVE}</xs:schema>"#
        );
        let depth = MAX_VALIDATION_DEPTH + 2;
        let mut xml = String::with_capacity(depth * 8);
        for _ in 0..depth {
            xml.push_str("<n>");
        }
        for _ in 0..depth {
            xml.push_str("</n>");
        }
        let doc = {
            let load_options: &DocumentLoadOptions =
                &crate::dom::DocumentLoadOptions::from(crate::dom::DocumentOptions::from(
                    crate::stream::ReaderOptions::default().with_max_depth(depth + 8),
                ));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &xml,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .expect("valid deep instance");
        let schema =
            crate::xsd::validate::parse::compile(&xsd, &|_| None).expect("schema compiles");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("a document element");
        let decl = schema
            .element_by(None, "n")
            .expect("the `n` declaration")
            .clone();
        let mut checker = Checker::new(&schema, &doc);
        let taken = checker.check_plain_recursive_tree(
            NodeRef::new(checker.doc, root),
            &decl,
            Path::Root("n"),
        );
        assert!(
            taken,
            "the verdict is this path's, so nothing recurses natively"
        );
        assert_eq!(
            checker.entries.len(),
            1,
            "and the depth is reported exactly once: {:?}",
            checker.messages()
        );
        assert!(checker.messages()[0].contains("maximum element nesting depth exceeded"));
    }

    /// The fast path is only entered for a declaration with nothing else to assess: an abstract
    /// element, or one carrying an identity constraint, must go the general way.
    #[test]
    fn the_plain_recursive_fast_path_declines_declarations_with_further_constraints() {
        assert!(fast_path(RECURSIVE, "<n><n/></n>").0);
        assert!(
            !fast_path_with_declaration(RECURSIVE, "<n><n/></n>", |decl| {
                // Schema compilation rejects fixed values for element-only content.
                decl.fixed = Some("fixed".into());
            })
            .0
        );

        let abstract_decl = r#"<xs:element name="n" type="Node" abstract="true"/>
            <xs:complexType name="Node">
              <xs:sequence>
                <xs:element ref="n" minOccurs="0" maxOccurs="unbounded"/>
              </xs:sequence>
            </xs:complexType>"#;
        assert!(
            !fast_path(abstract_decl, "<n><n/></n>").0,
            "an abstract declaration is declined"
        );
        assert!(
            errors_for(abstract_decl, "<n><n/></n>").contains("abstract"),
            "an abstract element must still be rejected"
        );

        let constrained = r#"<xs:element name="n" type="Node">
              <xs:unique name="u">
                <xs:selector xpath="n"/>
                <xs:field xpath="."/>
              </xs:unique>
            </xs:element>
            <xs:complexType name="Node">
              <xs:sequence>
                <xs:element ref="n" minOccurs="0" maxOccurs="unbounded"/>
              </xs:sequence>
            </xs:complexType>"#;
        assert!(
            !fast_path(constrained, "<n><n/><n/></n>").0,
            "a constrained declaration is declined"
        );
        assert!(
            !errors_for(constrained, "<n><n/><n/></n>").is_empty(),
            "two value-less siblings violate the unique constraint the fast path cannot check"
        );

        let with_attribute = r#"<xs:element name="n" type="Node"/>
            <xs:complexType name="Node">
              <xs:sequence>
                <xs:element ref="n" minOccurs="0" maxOccurs="unbounded"/>
              </xs:sequence>
              <xs:attribute name="a" type="xs:string" use="required"/>
            </xs:complexType>"#;
        assert!(
            !fast_path(with_attribute, "<n><n/></n>").0,
            "a type with attributes is declined"
        );
        assert!(
            !errors_for(with_attribute, "<n><n/></n>").is_empty(),
            "a required attribute is not assessable on the fast path"
        );
    }

    /// The fast path records the PSVI type annotation for every element it assessed.
    #[test]
    fn the_plain_recursive_fast_path_records_psvi_for_every_node() {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{RECURSIVE}</xs:schema>"#
        );
        let doc = Document::parse(StringEventReader::from_str("<n><n/><n><n/></n></n>"))
            .expect("valid instance");
        let step = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(&xsd))
            .map_err(crate::xsd::CompilationError::from)
            .and_then(crate::xsd::Schema::compile)
            .expect("schema compiles");
        let crate::CompilationStep::Complete(schema) = step else {
            panic!("test schema has no references");
        };
        let psvi = schema
            .validate_psvi(&doc)
            .expect("assessment completed")
            .into_result()
            .expect("valid document");
        let mut nodes = Vec::new();
        let root = doc.document_element_handle().expect("a document element");
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            nodes.push(node);
            stack.extend(
                crate::dom::NodeRef::new(&doc, node.as_node())
                    .child_elements()
                    .map(crate::dom::ElementRef::handle),
            );
        }
        assert_eq!(nodes.len(), 4, "the instance has four elements");
        for node in nodes {
            let info = psvi
                .element_type(node)
                .unwrap_or_else(|| panic!("no PSVI type recorded for {node:?}"));
            assert_eq!(info.name.as_deref(), Some("Node"));
        }
    }

    /// Schema and instance QName literals resolve prefixes independently.
    #[test]
    fn a_fixed_simple_content_qname_uses_schema_and_instance_contexts() {
        let body = r#"<xs:element xmlns:t="urn:t" name="root" fixed="t:x">
                        <xs:complexType>
                          <xs:simpleContent><xs:extension base="xs:QName"/></xs:simpleContent>
                        </xs:complexType>
                      </xs:element>"#;
        for xml in [
            "<root/>",
            r#"<root xmlns:q="urn:t">q:x</root>"#,
            r#"<root xmlns:t="urn:other" xmlns:q="urn:t">q:x</root>"#,
        ] {
            let errors = errors_for(body, xml);
            assert!(errors.is_empty(), "{xml}: {errors}");
        }
        for xml in [
            r#"<root xmlns:q="urn:other">q:x</root>"#,
            r#"<root xmlns:t="urn:other">t:x</root>"#,
            "<root>t:x</root>",
        ] {
            assert!(!errors_for(body, xml).is_empty(), "{xml}");
        }
    }

    /// `$value` is bound to a *sequence* only for a list-valued simple content; an atomic value
    /// stays a single item.
    #[test]
    fn the_assertion_value_binding_is_a_sequence_only_for_a_list() {
        let atomic = r#"<xs:element name="root">
                          <xs:complexType><xs:simpleContent>
                            <xs:extension base="xs:string">
                              <xs:assert test="count($value) = 1"/>
                            </xs:extension>
                          </xs:simpleContent></xs:complexType>
                        </xs:element>"#;
        let e = errors_for(atomic, "<root>a b</root>");
        assert!(
            e.is_empty(),
            "an atomic value is one item, whitespace and all: {e}"
        );

        let list = r#"<xs:simpleType name="L"><xs:list itemType="xs:string"/></xs:simpleType>
                      <xs:element name="root">
                        <xs:complexType><xs:simpleContent>
                          <xs:extension base="L">
                            <xs:assert test="count($value) = 2"/>
                          </xs:extension>
                        </xs:simpleContent></xs:complexType>
                      </xs:element>"#;
        let e = errors_for(list, "<root>a b</root>");
        assert!(e.is_empty(), "a list value is one item per token: {e}");
    }

    /// Inherited attributes are matched by *both* namespace and local name, both when they are
    /// collected from an element and when the nearest-ancestor set is resolved.
    #[test]
    fn inherited_attributes_are_matched_by_namespace_and_local_name() {
        let body = r#"<xs:element name="doc"><xs:complexType>
                        <xs:sequence><xs:element ref="event"/></xs:sequence>
                      </xs:complexType></xs:element>
                      <xs:element name="event"><xs:complexType>
                        <xs:sequence><xs:element ref="when"/></xs:sequence>
                        <xs:attribute name="aa" type="xs:string"/>
                        <xs:attribute name="kind" type="xs:string" inheritable="true"/>
                        <xs:attribute name="mode" type="xs:string" inheritable="true"/>
                      </xs:complexType></xs:element>
                      <xs:element name="when" type="xs:anySimpleType">
                        <xs:alternative test="@kind='date' and @mode='on'" type="xs:date"/>
                        <xs:alternative type="xs:gYearMonth"/>
                      </xs:element>"#;
        let ok = errors_for(
            body,
            r#"<doc><event aa="q" kind="date" mode="on"><when>2010-10-16</when></event></doc>"#,
        );
        assert!(
            ok.is_empty(),
            "both inherited attributes select xs:date: {ok}"
        );
        assert!(
            !errors_for(
                body,
                r#"<doc><event aa="q" kind="date"><when>2010-10-16</when></event></doc>"#,
            )
            .is_empty(),
            "without @mode the default xs:gYearMonth applies and the date is invalid"
        );
    }

    /// An `xs:alternative` honours its `xpathDefaultNamespace` when resolving unprefixed element
    /// names in its `test`.
    #[test]
    fn an_alternative_test_honours_its_xpath_default_namespace() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:t="urn:t" targetNamespace="urn:t"
                                elementFormDefault="qualified">
                       <xs:element name="doc"><xs:complexType>
                         <xs:sequence>
                           <xs:element name="flag" type="xs:string"/>
                           <xs:element ref="t:when"/>
                         </xs:sequence>
                       </xs:complexType></xs:element>
                       <xs:element name="when" type="xs:anySimpleType">
                         <xs:alternative test="../flag = 'yes'" type="xs:date"
                                         xpathDefaultNamespace="urn:t"/>
                         <xs:alternative type="xs:gYearMonth"/>
                       </xs:element>
                     </xs:schema>"#;
        let run = |xml: &str| match validate(xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let ok = run(r#"<doc xmlns="urn:t"><flag>yes</flag><when>2010-10-16</when></doc>"#);
        assert!(
            ok.is_empty(),
            "the unprefixed `flag` step resolves in urn:t and selects xs:date: {ok}"
        );
        assert!(
            !run(r#"<doc xmlns="urn:t"><flag>no</flag><when>2010-10-16</when></doc>"#).is_empty(),
            "otherwise the default xs:gYearMonth applies and the date is invalid"
        );
    }
}
