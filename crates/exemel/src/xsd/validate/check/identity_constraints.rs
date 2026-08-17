//! Identity-constraint field collection and tuple validation.

use super::field_type_cache::{ElementKey, FieldTypeCache};
use super::identity_diagnostic_field::IdentityDiagnosticField;
use super::name_step_fields::NameStepFields;
use super::namespace_context_guard::NamespaceContextGuard;
use super::*;

#[cfg(test)]
std::thread_local! {
    static NAME_STEP_PLANS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(all(test, exemel_seeded_hash))]
std::thread_local! {
    static IDENTITY_SET_CAPACITY: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum IdentityFieldType {
    Untyped,
    Nilled,
    Atomic(&'static str),
    List,
    Named(CompactString),
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum IdentityFieldValue {
    Text(String),
    List(Vec<UniqueIdentityField>),
    QName {
        namespace: CompactString,
        local: CompactString,
    },
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct UniqueIdentityField {
    field_type: IdentityFieldType,
    value: IdentityFieldValue,
}

impl UniqueIdentityField {
    #[cfg(test)]
    pub(super) fn test_atomic(text: &str) -> Self {
        Self {
            field_type: IdentityFieldType::Atomic("string"),
            value: IdentityFieldValue::Text(String::from(text)),
        }
    }

    #[cfg(test)]
    pub(super) fn test_list(items: Vec<Self>) -> Self {
        Self {
            field_type: IdentityFieldType::Named("ListT".into()),
            value: IdentityFieldValue::List(items),
        }
    }

    pub(super) fn comparison_work(&self) -> usize {
        let payload = match &self.value {
            IdentityFieldValue::Text(text) => text.len(),
            IdentityFieldValue::QName { namespace, local } => {
                namespace.len().saturating_add(local.len())
            }
            IdentityFieldValue::List(items) => items.iter().fold(0usize, |cost, item| {
                cost.saturating_add(item.comparison_work())
            }),
        };
        let tag = match &self.field_type {
            IdentityFieldType::Named(name) => name.len(),
            IdentityFieldType::Atomic(name) => name.len(),
            _ => 1,
        };
        payload.saturating_add(tag).saturating_add(1)
    }

    pub(super) fn cost(&self) -> usize {
        let payload = match &self.value {
            IdentityFieldValue::Text(text) => text.len(),
            IdentityFieldValue::QName { namespace, local } => {
                namespace.len().saturating_add(local.len())
            }
            IdentityFieldValue::List(items) => items
                .iter()
                .fold(0usize, |cost, item| cost.saturating_add(item.cost())),
        };
        let type_bytes = match &self.field_type {
            IdentityFieldType::Named(name) => name.len(),
            _ => 0,
        };
        mem::size_of::<Self>()
            .saturating_add(payload)
            .saturating_add(type_bytes)
    }

    /// The value as diagnostic text: a `QName` as `{namespace}local`, a list space-separated.
    fn text(&self) -> String {
        match &self.value {
            IdentityFieldValue::Text(text) => text.clone(),
            IdentityFieldValue::QName { namespace, local } if namespace.is_empty() => {
                local.to_string()
            }
            IdentityFieldValue::QName { namespace, local } => format!("{{{namespace}}}{local}"),
            IdentityFieldValue::List(items) => {
                items.iter().map(Self::text).collect::<Vec<_>>().join(" ")
            }
        }
    }
}

/// The fields `keyref` matching compares. In XSD 1.1 a one-item list equals its item (XSTS
/// saxonData Id/id022).
pub(super) fn match_tuple(tuple: &[UniqueIdentityField], xsd11: bool) -> Vec<&UniqueIdentityField> {
    tuple
        .iter()
        .map(|field| match &field.value {
            IdentityFieldValue::List(items) if xsd11 => match items.as_slice() {
                [item] => item,
                _ => field,
            },
            _ => field,
        })
        .collect()
}

/// The diagnostic text of each field of an identity tuple.
pub(super) fn tuple_text(tuple: &[UniqueIdentityField]) -> Vec<String> {
    tuple.iter().map(UniqueIdentityField::text).collect()
}

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn identity_charge(&self, cost: usize) -> bool {
        if self.resource_failed() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                false;
        }
        let mut work = self.validation_work.get();
        let result = super::super::identity_budget::charge(&mut work, cost);
        self.validation_work.set(work);
        if let Err(error) = result {
            self.record_xpath_failure(&error);
            // #[gamma::skip(return_value.default, tag = "timeout", reason = "Returning true after validation work exhaustion prevents aborting runaway identity checks and times out.")]
            return false;
        }
        true
    }

    pub(super) fn identity_reserve(&self, bytes: usize, entries: usize) -> bool {
        if !self.identity_charge(bytes.saturating_add(entries)) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                false;
        }
        if let Err(error) = self.identity_budget.reserve(bytes, entries) {
            self.record_xpath_failure(&error);
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                false;
        }
        true
    }

    pub(super) fn identity_compare(&self, bytes: usize, entries: usize) -> bool {
        self.identity_charge(super::super::identity_budget::comparison_cost(
            bytes, entries,
        ))
    }

    pub(super) fn identity_index_tuple(
        &self,
        tuple: &[UniqueIdentityField],
        entries: usize,
    ) -> bool {
        let cost = tuple.iter().fold(0usize, |cost, field| {
            cost.saturating_add(field.comparison_work())
        });
        self.identity_compare(cost, entries)
            && self.identity_reserve(
                tuple
                    .len()
                    .saturating_mul(mem::size_of::<&UniqueIdentityField>())
                    .saturating_add(64),
                1,
            )
    }

    fn identity_string_value(&self, node: NodeRef<'a, N>) -> Option<Cow<'a, str>> {
        if matches!(node.kind(), NodeKind::Element | NodeKind::Document) {
            // Count descendant text before the navigator can concatenate it.
            for descendant in node.descendants() {
                if !self.identity_charge(1) {
                    return None;
                }
                if
                // #[gamma::skip(cond.always_true, tag = "timeout", reason = "Computing string_value on every non-text descendant turns identity text pre-counting quadratic and times out.")]
                matches!(descendant.kind(), NodeKind::Text | NodeKind::CData) {
                    let text = descendant.string_value();
                    if !self.identity_reserve(text.len(), 0) {
                        return None;
                    }
                }
            }
        } else {
            let value = node.string_value();
            if !self.identity_reserve(value.len(), 0) {
                return None;
            }
            return Some(value);
        }
        Some(node.string_value())
    }

    /// Whether `node` lies within a subtree matched by a skip content wildcard.
    fn is_in_skipped_subtree(&self, node: NodeRef<'a, N>) -> bool {
        if self.skipped_subtrees.is_empty() {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        let mut cur = Some(node);
        while let Some(n) = cur {
            #[cfg(test)]
            tests::SKIPPED_ANCESTRY_STEPS.with(|count| count.set(count.get() + 1));
            if self.skipped_subtrees.contains(&n.handle()) {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The identity-constraint ancestry walk must advance.")]
            cur = n.parent();
        }
        false
    }

    /// A discriminator for an identity-constraint field node's datatype, so key/unique duplicate
    /// detection compares typed values. Atomic fields use their value space; unresolved fields
    /// retain the declaration name when available.
    pub(super) fn field_type_tag(&self, node: NodeRef<'a, N>) -> IdentityFieldType {
        // A nilled element has no value; all nilled fields therefore share one value-less key so
        // two nilled fields collide (XSTS IdentityConstraint_w3c/idF018).
        if Self::is_nil(node) {
            return IdentityFieldType::Nilled;
        }
        // Compare by *value space*, not by type name: an `xsi:type` re-types the element and the
        // whole decimal-derived integer family shares the decimal value space, so `decimal` 1 and
        // `unsignedByte` 1 are the same value (idF015), while `boolean` 1 and `decimal` 1 are not
        // (idF012). `field_atomic_builtin` already honors `xsi:type`.
        if let Some(b) = self.field_atomic_builtin(node) {
            return IdentityFieldType::Atomic(b.value_space());
        }
        let local = node.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "An identity XPath field selects a named Element or Attribute, so this fallback is unreachable.")]
            "",
        );
        let key = ExpandedKey::new(node.namespace_uri(), local);
        match self.schema.element_by_key(&key).map(|d| &d.type_ref) {
            Some(TypeRef::Named { local, .. }) => {
                if self.identity_reserve(local.len(), 0) {
                    IdentityFieldType::Named(local.clone())
                } else {
                    IdentityFieldType::Untyped
                }
            }
            _ => IdentityFieldType::Untyped,
        }
    }

    /// Expand a `QName`/`NOTATION` field value to `{namespace}local` using the field node's in-scope
    /// namespace bindings (an attribute resolves prefixes through its owner element), so key/unique
    /// equality is over expanded names, not prefixes.
    pub(super) fn expand_qname_field_value(node: NodeRef<'a, N>, s: &str) -> IdentityFieldValue {
        let v = s.trim();
        let (prefix, local) = match v.split_once(':') {
            Some((p, l)) => (Some(p), l),
            None => (None, v),
        };
        let ns = node.namespace_for_prefix(prefix).unwrap_or("");
        IdentityFieldValue::QName {
            namespace: CompactString::from(ns),
            local: CompactString::from(local),
        }
    }

    /// The atomic built-in type of an identity-constraint field node, if it resolves to one: an
    /// element field's declared/`xsi:type` simple type, or an attribute field's declared type. Used
    /// to compare field values by *value* rather than lexically (numerics, date/time, duration).
    pub(super) fn field_atomic_builtin(&self, node: NodeRef<'a, N>) -> Option<BuiltIn> {
        self.field_simple_type(node)?.atomic_base()
    }

    /// Resolve the simple type of an identity-constraint field node. Resolves an element field's
    /// type (honoring `xsi:type`, and local declarations via the parent content model), or an
    /// attribute field's owner-element type then the attribute's declared type. `None` if the node
    /// has no resolvable simple type. Resolution is symmetric for element and attribute fields so a
    /// keyref/key pair canonicalizes both sides identically (XSTS `IdentityConstraint_w3c`/idK001).
    pub(super) fn field_simple_type(&self, node: NodeRef<'a, N>) -> Option<Arc<SimpleType>> {
        let st = match node.kind() {
            NodeKind::Element => self.simple_type_from_resolved(self.element_field_type(node)?)?,
            NodeKind::Attribute => {
                self.attribute_field_simple_type(node, self.element_field_type(node.parent()?)?)?
            }
            _ => return None,
        };
        Some(st)
    }

    /// The simple type of attribute field `node` whose owner element has type `owner_type`.
    fn attribute_field_simple_type(
        &self,
        node: NodeRef<'a, N>,
        owner_type: ResolvedType,
    ) -> Option<Arc<SimpleType>> {
        let ResolvedType::Complex(ct) = owner_type else {
            return None;
        };
        let (ans, aname) = (node.namespace_uri(), node.local_name());
        let adecl = ct
            .attributes
            .iter()
            .find(|d| d.namespace.as_deref() == ans && Some(d.name.as_str()) == aname)
            .or_else(|| {
                self.schema.global_attribute_decls.get(&expanded_key(
                    ans,
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The production caller passes a named Attribute, whose local name is present.")]
                    aname?,
                ))
            })?;
        Some(self.resolve_attribute_simple(adecl))
    }

    /// [`Self::element_field_type`] of `owner`, the element that carries an attribute field.
    /// Owners without `xsi:type` outside a lax subtree share the type of their siblings with the
    /// same name, which `cache` keeps for the scope.
    fn owner_field_type(
        &self,
        owner: NodeRef<'a, N>,
        cache: &mut FieldTypeCache,
    ) -> Option<ResolvedType> {
        let handle = owner.handle();
        if let Some((cached, resolved)) = &cache.owner
            && *cached == handle
        {
            return resolved.clone();
        }
        let shared = if Self::xsi_type(owner).is_none() && !self.lax_elements.contains(&handle) {
            owner
                .parent()
                .zip(owner.raw_expanded_name())
                .map(|(parent, name)| (parent.handle(), name))
        } else {
            None
        };
        let resolved = match (shared, &cache.sibling) {
            (Some((parent, name)), Some((cached_parent, cached_name, resolved)))
                if parent == *cached_parent && name == *cached_name =>
            {
                resolved.clone()
            }
            (Some((parent, name)), _) => {
                #[cfg(test)]
                tests::OWNER_RESOLUTIONS.with(|count| count.set(count.get() + 1));
                let resolved = self.resolve_field_element_type(owner);
                cache.sibling = Some((parent, name, resolved.clone()));
                resolved
            }
            (None, _) => self.element_field_type(owner),
        };
        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="owner_field_type memoizes a pure immutable schema/document resolution. Omitting this one-entry cache only repeats the same uncharged type/sibling lookups; no validation work or diagnostics are changed.")]
        cache.owner =
            // #[gamma::skip(option.some_to_none, tag="equivalent", reason="The owner slot is only a pure-resolution memo. Storing None makes subsequent calls repeat the same uncharged resolution, with the same resolved type and no changed verdict.")]
            Some((handle, resolved.clone()));
        resolved
    }

    /// [`Self::attribute_field_simple_type`] of the attribute that field `field` selected, kept in
    /// `cache` for later targets with the same owner type.
    fn cached_attribute_field_type(
        &self,
        field: usize,
        attribute: NodeRef<'a, N>,
        owner_type: ResolvedType,
        cache: &mut FieldTypeCache,
    ) -> Option<Arc<SimpleType>> {
        let ResolvedType::Complex(ct) = &owner_type else {
            return None;
        };
        let name =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A selected Attribute has an expanded name, so this lookup cannot fail.")]
        attribute.raw_expanded_name()?;
        if let Some(Some((cached_type, cached_name, simple_type))) = cache.attributes.get(
            // #[gamma::skip(expr.increment, tag="equivalent", reason="This is a fallible memo lookup, not the following write index. A neighboring slot is reused only after both full owner-type identity and expanded-name equality match, which guarantees the same pure resolved simple type; a miss recomputes it without charging validation work.")]
            field,
        ) && Arc::ptr_eq(cached_type, ct)
            && *cached_name == name
        {
            return simple_type.clone();
        }
        let ct = Arc::clone(ct);
        let simple_type = self.attribute_field_simple_type(attribute, owner_type);
        cache.attributes[field] = Some((ct, name, simple_type.clone()));
        simple_type
    }

    /// [`Self::element_field_type`] of the element that field `field` selected, kept in `cache`
    /// for later targets whose element has the same grandparent and names.
    fn cached_element_field_type(
        &self,
        field: usize,
        node: NodeRef<'a, N>,
        cache: &mut FieldTypeCache,
    ) -> Option<ResolvedType> {
        if let Some((ty, _)) = self.assessed_elements.get(&node.handle()) {
            return Some(ty.clone());
        }
        if let Some(name) = Self::xsi_type(node) {
            return Some(self.resolve_xsi_named_type(node, &name));
        }
        let Some(key) = self.element_key(node) else {
            return self.resolve_field_element_type(node);
        };
        if let Some(Some((cached, resolved))) = cache.elements.get(
            // #[gamma::skip(expr.increment, tag="equivalent", reason="This fallible memo probe checks the complete ElementKey before reusing a result. An adjacent slot with that same key has the identical pure resolved type; otherwise the unchanged miss path recomputes it without charging validation work. Field indices come from a real slice, so plus one cannot overflow.")]
            field,
        ) && *cached == key
        {
            return resolved.clone();
        }
        let resolved = self.resolve_field_element_type(node);
        cache.elements[field] = Some((key, resolved.clone()));
        resolved
    }

    /// The key that determines [`Self::resolve_field_element_type`] of `node`, or `None` when
    /// `node` or its parent is in a lax subtree, parent carries `xsi:type`, or a name or the
    /// grandparent is missing.
    fn element_key(&self, node: NodeRef<'a, N>) -> Option<ElementKey> {
        let parent = node.parent()?;
        if self.lax_elements.contains(&node.handle())
            || self.lax_elements.contains(&parent.handle())
            || Self::xsi_type(parent).is_some()
        {
            return None;
        }
        Some((
            parent.parent()?.handle(),
            parent.raw_expanded_name()?,
            node.raw_expanded_name()?,
        ))
    }

    fn element_field_type(&self, node: NodeRef<'a, N>) -> Option<ResolvedType> {
        if let Some((ty, _)) = self.assessed_elements.get(&node.handle()) {
            return Some(ty.clone());
        }
        if let Some(name) = Self::xsi_type(node) {
            Some(self.resolve_xsi_named_type(node, &name))
        } else {
            self.resolve_field_element_type(node)
        }
    }

    fn simple_type_from_resolved(&self, resolved: ResolvedType) -> Option<Arc<SimpleType>> {
        match resolved {
            ResolvedType::Simple(st) => Some(st),
            ResolvedType::Complex(ct) => match &ct.content {
                Content::Simple(reference) => Some(self.resolve_simple(reference)),
                _ => None,
            },
        }
    }

    fn typed_unique_value(
        &self,
        node: NodeRef<'a, N>,
        st: &SimpleType,
        raw: &str,
        depth: usize,
    ) -> Option<UniqueIdentityField> {
        if depth >= self.identity_equality_depth_limit {
            return None;
        }
        // Normalization and canonicalization may each own a copy. The fixed allowance covers
        // bounded canonical numeric/date representations when the lexical input is shorter.
        if !self.identity_reserve(
            raw.len()
                .saturating_mul(4)
                .saturating_add(256)
                .saturating_add(mem::size_of::<UniqueIdentityField>().saturating_mul(
                    // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Changing the identity-field reservation multiplier timed out during mutation testing.")]
                    2,
                )),
            1,
        ) {
            return None;
        }
        let normalized = apply_white_space(effective_white_space(st), raw);
        Some(match &st.variety {
            SimpleVariety::Atomic(base) => UniqueIdentityField {
                field_type: IdentityFieldType::Atomic(base.value_space()),
                value: if matches!(base, BuiltIn::QName | BuiltIn::Notation) {
                    if let Some(namespaces) = self.schema_namespaces.borrow().as_ref() {
                        let (namespace, local) = facets::qname_parts(
                            &normalized,
                            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "This branch always supplies explicit schema namespaces, and qname_parts then resolves every prefix/default binding without consulting the node context")]
                            Some(node),
                            self.doc,
                            Some(namespaces),
                        )?;
                        if !self.identity_reserve(namespace.len().saturating_add(local.len()), 0) {
                            return None;
                        }
                        IdentityFieldValue::QName {
                            namespace: CompactString::from(namespace),
                            local: CompactString::from(local),
                        }
                    } else {
                        let prefix = normalized
                            .split_once(
                                // #[gamma::skip(literal.char_to_nul, tag = "timeout", reason = "Splitting QName prefixes on NUL instead of ':' timed out during mutation testing.")]
                                ':',
                            )
                            .map(|(prefix, _)| prefix);
                        let namespace = node.namespace_for_prefix(prefix).unwrap_or("");
                        if !self
                            .identity_reserve(namespace.len().saturating_add(normalized.len()), 0)
                        {
                            return None;
                        }
                        Self::expand_qname_field_value(node, &normalized)
                    }
                } else {
                    IdentityFieldValue::Text(
                        canonical_atomic(
                            *base,
                            &normalized,
                            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "QName and NOTATION take the separate branch above; all other atomic canonicalizers ignore node context")]
                            Some(node),
                            self.doc,
                        )
                        .into_owned(),
                    )
                },
            },
            SimpleVariety::List(item) => {
                let item = self.resolve_simple(item);
                UniqueIdentityField {
                    field_type: IdentityFieldType::List,
                    value: IdentityFieldValue::List(
                        split_xml_whitespace(&normalized)
                            .map(|value| self.typed_unique_value(node, &item, value, depth + 1))
                            .collect::<Option<Vec<_>>>()?,
                    ),
                }
            }
            SimpleVariety::Union(members) => {
                for member in members {
                    let member = self.resolve_simple(member);
                    if self
                        .validate_simple_cached(&member, &normalized, Some(node))
                        .is_ok()
                    {
                        return self.typed_unique_value(node, &member, &normalized, depth + 1);
                    }
                }
                // Invalid values already have an assessment error; do not invent a typed value.
                UniqueIdentityField {
                    field_type: IdentityFieldType::Untyped,
                    value: IdentityFieldValue::Text(normalized.into_owned()),
                }
            }
        })
    }

    /// The typed identity value of a field that selected `node` with string value `s`, or `None`
    /// when the field's type nesting exceeds the equality depth limit.
    fn selected_field_value(
        &self,
        node: NodeRef<'a, N>,
        s: &str,
        simple_type: Option<&SimpleType>,
    ) -> Option<UniqueIdentityField> {
        if !Self::is_nil(node)
            && let Some(st) = simple_type
        {
            self.typed_unique_value(node, st, s, 0)
        } else {
            if !self.identity_reserve(
                s.len()
                    .saturating_add(mem::size_of::<UniqueIdentityField>()),
                1,
            ) {
                return None;
            }
            Some(UniqueIdentityField {
                field_type: self.field_type_tag(node),
                value: IdentityFieldValue::Text(String::from(s)),
            })
        }
    }

    fn empty_field_default(&self, node: NodeRef<'a, N>) -> Option<EnumerationValue> {
        if node.kind() != NodeKind::Element || node.first_child().is_some() || Self::is_nil(node) {
            return None;
        }
        if let Some((_, default)) = self.assessed_elements.get(&node.handle()) {
            return self.identity_clone_literal(default.as_ref());
        }
        let local = node.local_name()?;
        let namespace = node.namespace_uri();
        // Local declarations in the parent's content model take precedence over a global element
        // with the same expanded name; fall back to global only for the root or wildcard/substitution
        // matches.
        if let Some(parent) = node.parent()
            && parent.kind() == NodeKind::Element
            && let Some(ResolvedType::Complex(owner)) = self.element_field_type(parent)
            && let Some(declaration) = find_child_element_decl(&owner.content, local, namespace)
        {
            return self.identity_clone_literal(
                declaration.default.as_ref().or(declaration.fixed.as_ref()),
            );
        }
        let declaration = self.schema.element_by(namespace, local)?;
        self.identity_clone_literal(declaration.default.as_ref().or(declaration.fixed.as_ref()))
    }

    fn identity_clone_literal(&self, value: Option<&EnumerationValue>) -> Option<EnumerationValue> {
        let value = value?;
        self.identity_reserve(value.len(), 1).then(|| value.clone())
    }

    /// Resolve the default/fixed value and simple type of an absent attribute selected by a
    /// direct (`@a`, `./@a`) or descendant (`child/@a`, `a/b/@p:a`, union branches) attribute
    /// field path. Returns `Err(MissingAttrFailure::MultipleNodes)` when more than one attribute
    /// default is selected, or `Err(MissingAttrFailure::XPath(err))` on an `XPath` failure.
    fn missing_attribute_default(
        &self,
        target: NodeRef<'a, N>,
        raw_field: &str,
        xctx: &Context,
    ) -> Result<Option<(EnumerationValue, Arc<SimpleType>)>, MissingAttrFailure> {
        let mut found: Option<(EnumerationValue, Arc<SimpleType>)> = None;
        for branch in raw_field.split('|') {
            if !self.identity_charge(branch.len().saturating_add(1)) {
                return Err(MissingAttrFailure::XPath(crate::Error::resource_limit(
                    crate::Position::START,
                )));
            }
            let Some((owner_xpath, attr_name)) = split_attribute_field(branch) else {
                continue;
            };
            let owners: SmallVec<[NodeRef<'a, N>; 2]> = if let Some(ox) = owner_xpath {
                let Some(xp) = self.compiled_xpath(ox) else {
                    continue;
                };
                let handles = xp
                    .select_few_nodes_with(target, xctx)
                    .map_err(MissingAttrFailure::XPath)?;
                handles
                    .into_iter()
                    .map(|h| NodeRef::new(self.doc, h))
                    .filter(|n| n.kind() == NodeKind::Element && !self.is_in_skipped_subtree(*n))
                    .collect()
            } else {
                smallvec::smallvec![target]
            };
            for owner in owners {
                let Some(ResolvedType::Complex(ct)) = self.element_field_type(owner) else {
                    continue;
                };
                if !self.identity_charge(ct.attributes.len().saturating_add(
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Allowing zero identity work charge for empty attribute lists timed out during mutation testing.")]
                    1,
                )) {
                    return Err(MissingAttrFailure::XPath(crate::Error::resource_limit(
                        crate::Position::START,
                    )));
                }
                let Some(adecl) = field_attribute_decl(&ct, attr_name, xctx) else {
                    // #[gamma::skip(loop.continue_to_break, tag = "timeout", reason = "Breaking early from owner attribute lookup timed out during mutation testing.")]
                    continue;
                };
                // Skip owners that already carry the attribute explicitly (already in `selected`).
                let already_present = owner.attribute_nodes().any(|a| {
                    a.local_name() == Some(adecl.name.as_str())
                        && a.namespace_uri() == adecl.namespace.as_deref()
                });
                if already_present {
                    continue;
                }
                let Some(dv) =
                    self.identity_clone_literal(adecl.default.as_ref().or(adecl.fixed.as_ref()))
                else {
                    if self.resource_failed() {
                        return Err(MissingAttrFailure::XPath(crate::Error::resource_limit(
                            crate::Position::START,
                        )));
                    }
                    continue;
                };
                if found.is_some() {
                    return Err(MissingAttrFailure::MultipleNodes);
                }
                found = Some((dv, self.resolve_attribute_simple(adecl)));
            }
        }
        Ok(found)
    }

    /// The default/fixed value an absent attribute identity-constraint field would take, resolved
    /// from a direct or descendant attribute path against the owner element's assessed complex
    /// type. `xctx` holds the constraint's prefix bindings.
    #[cfg(test)]
    pub(super) fn field_default_value(
        &self,
        target: NodeRef<'a, N>,
        raw_field: &str,
        xctx: &Context,
    ) -> Option<EnumerationValue> {
        self.missing_attribute_default(target, raw_field, xctx)
            .ok()
            .flatten()
            .map(|(dv, _)| dv)
    }

    #[cfg(test)]
    fn field_default_type(
        &self,
        target: NodeRef<'a, N>,
        raw_field: &str,
        xctx: &Context,
    ) -> Option<Arc<SimpleType>> {
        self.missing_attribute_default(target, raw_field, xctx)
            .ok()
            .flatten()
            .map(|(_, st)| st)
    }

    /// Resolve the type of an identity-constraint field element node: from the recorded assessed
    /// type when available, otherwise by resolving the parent's assessed complex type first (so
    /// local declarations shadow same-named globals and parent `xsi:type` is honored) before
    /// falling back to a global element declaration.
    pub(super) fn resolve_field_element_type(&self, node: NodeRef<'a, N>) -> Option<ResolvedType> {
        if let Some((ty, _)) = self.assessed_elements.get(&node.handle()) {
            return Some(ty.clone());
        }
        // A pure memo of a pure function of the node: the document and schema are immutable for
        // the checker's lifetime, so remembering any subset of results changes only how much work
        // is repeated. Selector targets share their ancestors, so a few recently-used slots spare
        // each target the walk up to the nearest global declaration.
        let handle = node.handle();
        {
            let mut memo = self.field_type_memo.borrow_mut();
            if let Some(at) = memo.iter().position(|(h, _)| *h == handle) {
                let resolved = memo[at].1.clone();
                memo[at..].rotate_left(1);
                return resolved;
            }
        }
        let resolved = self.resolve_field_element_type_uncached(node);
        let mut memo = self.field_type_memo.borrow_mut();
        if memo.len() == FIELD_TYPE_MEMO_SLOTS {
            memo.remove(0);
        }
        memo.push((handle, resolved.clone()));
        resolved
    }

    fn resolve_field_element_type_uncached(&self, node: NodeRef<'a, N>) -> Option<ResolvedType> {
        if self.lax_elements.contains(&node.handle()) {
            return Some(ResolvedType::Complex(self.ur_any_type()));
        }
        let name = node.raw_expanded_name()?;
        if let Some(parent) = node.parent()
            && parent.kind() == NodeKind::Element
            && let Some(ResolvedType::Complex(ct)) = self.element_field_type(parent)
            && let Some(resolved) = self.declared_field_type(Some(&ct), name, node)
        {
            return Some(resolved);
        }
        self.declared_field_type(None, name, node)
    }

    /// The type of the element declaration named like `node`, whose instance name is `name`: the
    /// global declaration when `owner` is `None`, else the one in `owner`'s content model.
    ///
    /// A pure memo like [`Self::resolve_field_element_type`]: the lookup depends only on the
    /// containing type and the name, which the targets of one selector share.
    fn declared_field_type(
        &self,
        owner: Option<&Arc<ComplexType>>,
        name: crate::ExpandedName,
        node: NodeRef<'a, N>,
    ) -> Option<ResolvedType> {
        let same_owner = |cached: &Option<Arc<ComplexType>>| match (cached, owner) {
            (None, None) => true,
            (Some(cached), Some(owner)) => Arc::ptr_eq(cached, owner),
            _ => false,
        };
        if let Some((.., resolved)) = self
            .declared_type_memo
            .borrow()
            .iter()
            .find(|(cached, cached_name, _)| *cached_name == name && same_owner(cached))
        {
            return resolved.clone();
        }
        let local =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both callers obtain name from this same immutable node's raw_expanded_name immediately before this call; NodeStorage::local_local_name maps that stored expanded name through the same interner, so its local name is necessarily present")]
        node.local_name()?;
        let ns = node.namespace_uri();
        let declaration = match owner {
            None => self.schema.element_by_key(&ExpandedKey::new(ns, local)),
            Some(owner) => find_child_element_decl(&owner.content, local, ns),
        };
        let resolved = declaration.map(|declaration| self.resolve_type(&declaration.type_ref));
        let mut memo = self.declared_type_memo.borrow_mut();
        if memo.len() == DECLARED_TYPE_MEMO_SLOTS {
            memo.remove(0);
        } else if memo.capacity() == 0 {
            memo.reserve_exact(DECLARED_TYPE_MEMO_SLOTS);
        }
        memo.push((owner.cloned(), name, resolved.clone()));
        resolved
    }

    /// Whether a field element node is *confidently* of a complex type without simple content, which
    /// makes it invalid as a `unique`/`key`/`keyref` field (a field must yield a simple value)
    /// (XSD; XSTS `IdentityConstraint_w3c/idG006`, `idK012`).
    #[cfg(test)]
    pub(super) fn field_element_confidently_complex(&self, node: NodeRef<'a, N>) -> bool {
        if self.empty_field_default(node).is_some() {
            return false;
        }
        matches!(
            self.element_field_type(node),
            Some(ResolvedType::Complex(ct)) if !matches!(ct.content, Content::Simple(_))
        )
    }

    /// Extract one target's field values into two parallel tuples (raw for diagnostics, typed for
    /// key, unique and keyref equality). Returns whether every field selected exactly one node (a
    /// `complete` tuple). Emits an error for a field selecting more than one node.
    #[expect(clippy::too_many_arguments, reason = "internal tuple-building helper")]
    #[expect(
        clippy::too_many_lines,
        reason = "field assessment shares declaration context and cumulative work limits"
    )]
    fn collect_field_tuples(
        &mut self,
        target: NodeRef<'a, N>,
        field_xps: &[Arc<XPath>],
        field_strs: &[Box<str>],
        field_ctxs: &[Context],
        cname: &str,
        path: Path<'_>,
        tuple: &mut SmallVec<[IdentityDiagnosticField; 4]>,
        unique_tuple: &mut Vec<UniqueIdentityField>,
        retain_diagnostic: bool,
        name_step_fields: &mut NameStepFields,
        types: &mut FieldTypeCache,
    ) -> bool {
        #[cfg(test)]
        {
            tests::FIELD_COLLECTIONS.with(|count| count.set(count.get() + 1));
            if self.resource_failed() {
                tests::COLLECTIONS_AFTER_FAILURE.with(|count| count.set(count.get() + 1));
            }
        }
        let mut complete = true;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Without the only runtime scan, cached visits stay absent and every field uses single_step_nodes, which selects the same nodes and charges the same visits and scoped evaluation.")]
        name_step_fields.scan(target);
        for (fi, fx) in field_xps.iter().enumerate() {
            if !self.identity_charge(1) {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                    false;
            }
            let xctx = &field_ctxs[fi];
            let scanned = name_step_fields.selected(fi).map(|(visited, hit)| {
                XPath::charge_name_step(xctx, visited).map(|()| hit.into_iter().collect())
            });
            let selected = match scanned.unwrap_or_else(|| fx.select_few_nodes_with(target, xctx)) {
                Ok(selected) => selected,
                Err(e) => {
                    self.err(
                        Self::xpath_error_category(&e, ValidationErrorCategory::IdentityConstraint),
                        path,
                        &format!("field XPath in '{cname}' failed: {e}"),
                    );
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "complete becomes false and either the next field immediately exits at identity_charge(1) or the loop finishes and returns false with identical state")]
                    self.resource_failed() {
                        return
                            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                            false;
                    }
                    complete =
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                        false;
                    continue;
                }
            };
            if selected.is_empty() {
                // Default attributes exist in the assessed value even when absent from the DOM
                // (both on `target` via `@attr` and on descendants via `child/@attr`). A missing
                // child element does not exist and cannot acquire a default value.
                match field_strs
                    .get(fi)
                    .map(|f| self.missing_attribute_default(target, f, xctx))
                {
                    Some(Ok(Some((dv, st)))) => {
                        let assessed = {
                            let _scope =
                                NamespaceContextGuard::new(&self.schema_namespaces, &dv.namespaces);
                            self.typed_unique_value(target, &st, &dv, 0)
                        };
                        let Some(value) = assessed else {
                            self.err(
                                ValidationErrorCategory::IdentityConstraint,
                                path,
                                "identity field type nesting exceeds the equality depth limit",
                            );
                            complete =
                                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                                false;
                            continue;
                        };
                        unique_tuple.push(value);
                        if retain_diagnostic {
                            tuple.push(IdentityDiagnosticField::Default(dv));
                        }
                    }
                    Some(Err(MissingAttrFailure::MultipleNodes)) => {
                        self.err(
                            ValidationErrorCategory::IdentityConstraint,
                            path,
                            &format!("field in '{cname}' selects more than one node"),
                        );
                        complete =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                            false;
                    }
                    Some(Err(MissingAttrFailure::XPath(e))) => {
                        self.err(
                            Self::xpath_error_category(
                                &e,
                                ValidationErrorCategory::IdentityConstraint,
                            ),
                            path,
                            &format!("field XPath in '{cname}' failed: {e}"),
                        );
                        if
                        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "complete becomes false and either the next field immediately exits at identity_charge(1) or the loop finishes and returns false with identical state")]
                        self.resource_failed() {
                            return
                                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                                false;
                        }
                        complete =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                            false;
                    }
                    Some(Ok(None)) | None => {
                        complete =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                            false;
                    }
                }
            } else if selected.len() > 1 {
                self.err(
                    ValidationErrorCategory::IdentityConstraint,
                    path,
                    &format!("field in '{cname}' selects more than one node"),
                );
                complete =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            } else {
                // If a descendant attribute field already matched one explicit attribute, check
                // whether another matching element also supplies a defaulted attribute.
                if let Some(raw_field) = field_strs.get(fi)
                    && (raw_field.contains("/@")
                        || raw_field.contains(
                            // #[gamma::skip(literal.str_to_xyzzy, tag = "timeout", reason = "Mutating the attribute-axis field check timed out during mutation testing.")]
                            "/attribute::",
                        )
                        || raw_field.contains('|'))
                {
                    match self.missing_attribute_default(target, raw_field, xctx) {
                        Ok(None) => {}
                        Ok(Some(_)) | Err(MissingAttrFailure::MultipleNodes) => {
                            self.err(
                                ValidationErrorCategory::IdentityConstraint,
                                path,
                                &format!("field in '{cname}' selects more than one node"),
                            );
                            complete =
                                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                                false;
                            continue;
                        }
                        Err(MissingAttrFailure::XPath(e)) => {
                            self.err(
                                Self::xpath_error_category(
                                    &e,
                                    ValidationErrorCategory::IdentityConstraint,
                                ),
                                path,
                                &format!("field XPath in '{cname}' failed: {e}"),
                            );
                            if
                            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "complete becomes false and either the next field immediately exits at identity_charge(1) or the loop finishes and returns false with identical state")]
                            self.resource_failed() {
                                return
                                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                                    false;
                            }
                            complete =
                                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                                false;
                            continue;
                        }
                    }
                }
                let selected_node = NodeRef::new(self.doc, selected[0]);
                let default = if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For non-elements empty_field_default immediately returns None, the same result as this else branch, without validation or budget changes.")]
                selected_node.kind() == NodeKind::Element {
                    self.empty_field_default(selected_node)
                } else {
                    None
                };
                let resolved = (selected_node.kind() == NodeKind::Element)
                    .then(|| self.cached_element_field_type(fi, selected_node, types))
                    .flatten();
                if default.is_none()
                    && matches!(&resolved, Some(ResolvedType::Complex(ct)) if !matches!(ct.content, Content::Simple(_)))
                {
                    self.err(
                        ValidationErrorCategory::IdentityConstraint,
                        path,
                        &format!("field in '{cname}' selects a complex-typed element, not a value"),
                    );
                    complete =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                } else if selected_node.kind() == NodeKind::Attribute
                    && let Some(&process) = self.skipped_attributes.get(&selected[0])
                {
                    let cause = match process {
                        ProcessContents::Skip => "skip-wildcard",
                        ProcessContents::Lax | ProcessContents::Strict => {
                            "lax-wildcard without a global declaration"
                        }
                    };
                    self.err(
                        ValidationErrorCategory::IdentityConstraint,
                        path,
                        &format!("field in '{cname}' selects an unassessed ({cause}) attribute"),
                    );
                    complete =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                } else {
                    let Some(raw) = self.identity_string_value(selected_node) else {
                        return
                            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false, identical to the original literal.")]
                            false;
                    };
                    let default = default.filter(|_| raw.is_empty());
                    let s = default.as_deref().unwrap_or(&raw);
                    // `resolved` is `None` unless the field selected an element.
                    let simple_type = if selected_node.kind() == NodeKind::Attribute {
                        selected_node.parent().and_then(|owner| {
                            let resolved = self.owner_field_type(owner, types)?;
                            self.cached_attribute_field_type(fi, selected_node, resolved, types)
                        })
                    } else {
                        resolved.and_then(|resolved| self.simple_type_from_resolved(resolved))
                    };
                    let value = {
                        let _scope = default.as_ref().map(|value| {
                            NamespaceContextGuard::new(&self.schema_namespaces, &value.namespaces)
                        });
                        self.selected_field_value(selected_node, s, simple_type.as_deref())
                    };
                    let Some(value) = value else {
                        self.err(
                            ValidationErrorCategory::IdentityConstraint,
                            path,
                            "identity field type nesting exceeds the equality depth limit",
                        );
                        complete =
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                        false;
                        continue;
                    };
                    unique_tuple.push(value);
                    if retain_diagnostic {
                        tuple.push(default.map_or(
                            IdentityDiagnosticField::Node(selected[0]),
                            IdentityDiagnosticField::Default,
                        ));
                    }
                }
            }
        }

        complete
    }

    /// The `XPath` evaluation contexts of `c`, built on first use and then reused for every scope
    /// the constraint is activated on.
    fn identity_contexts(&mut self, c: &IdentityConstraint) -> Rc<IdentityContexts> {
        // Declarations cloned during assessment get fresh addresses, so bound the memo.
        const MAX_ENTRIES: usize = 64;
        let key = ptr::from_ref(c) as usize;
        let memo = self.identity_contexts.get_or_insert_default();
        let cached = memo.get(&key);
        if let Some(contexts) = cached
            && contexts.describes(c)
        {
            return Rc::clone(contexts);
        }
        let stale = cached.is_some();
        let contexts = Rc::new(IdentityContexts::new(c, &self.xpath_budget));
        if stale || memo.len() < MAX_ENTRIES {
            memo.insert(key, Rc::clone(&contexts));
        }
        contexts
    }

    /// Evaluate the `xs:unique`/`xs:key`/`xs:keyref` identity constraints declared on an element,
    /// using the `XPath` engine to run each constraint's `selector` and `field` expressions.
    #[expect(
        clippy::too_many_lines,
        reason = "one identity scope collects keys and records deferred keyrefs together"
    )]
    pub(super) fn check_identity_constraints(
        &mut self,
        node: NodeRef<'a, N>,
        constraints: &[IdentityConstraint],
        path: Path<'_>,
    ) {
        // Retain each activation's key/unique table for same-scope or ancestor keyrefs, and defer
        // matching until descendant tables are complete.
        for c in constraints {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The immediately following identity_reserve calls identity_charge, which checks self.resource_failed() first and returns false with zero side effects.")]
            self.resource_failed() {
                return;
            }
            if !self.identity_reserve(c.fields.len().saturating_mul(128), c.fields.len()) {
                return;
            }
            let contexts = self.identity_contexts(c);
            let Some(selector) = self.compiled_xpath(&c.selector) else {
                self.err(
                    ValidationErrorCategory::IdentityConstraint,
                    path,
                    &format!("invalid selector XPath in '{}'", c.name),
                );
                continue;
            };
            let field_xps =
                if let Some(fields) = self.schema.preparation.identity_fields.get(&c.fields) {
                    fields.clone()
                } else {
                    c.fields
                        .iter()
                        .map(|field| self.compiled_xpath(field))
                        .collect::<Option<Vec<_>>>()
                        .map(Arc::from)
                };
            let Some(field_xps) = field_xps else {
                self.err(
                    ValidationErrorCategory::IdentityConstraint,
                    path,
                    &format!("invalid field XPath in '{}'", c.name),
                );
                continue;
            };
            let targets = match selector.select_nodes_with(node, &contexts.selector) {
                Ok(targets) => targets,
                Err(e) => {
                    self.err(
                        Self::xpath_error_category(&e, ValidationErrorCategory::IdentityConstraint),
                        path,
                        &format!("selector XPath in '{}' failed: {e}", c.name),
                    );
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "After this selector error the only following action is continue; the next constraint immediately checks the same sticky resource failure, with no intervening side effects")]
                    self.resource_failed() {
                        return;
                    }
                    continue;
                }
            };
            // O(1) duplicate detection for key/unique instead of a linear `tuples.contains` scan.
            let unique = matches!(c.kind, ConstraintKind::Unique | ConstraintKind::Key);
            if !self.identity_reserve(targets.len().saturating_mul(128), targets.len()) {
                return;
            }
            let mut references: Vec<Vec<UniqueIdentityField>> = Vec::with_capacity(
                if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "This branch chooses only a vector capacity hint; the later unique/keyref dispatch and all tuple contents are unchanged")]
                unique {
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This is only a capacity hint for the keyref vector, which unique constraints never populate")]
                    0
                } else {
                    targets.len()
                },
            );
            let mut seen: Set<Vec<UniqueIdentityField>> =
                set_with_capacity(if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This branch chooses only a hash-set reserve hint; all equality keys, inserts and duplicate diagnostics are unchanged")]
                    unique { targets.len() } else { 0 });
            #[cfg(all(test, exemel_seeded_hash))]
            IDENTITY_SET_CAPACITY.with(|capacity| capacity.set(seen.capacity()));
            // Every incomplete target repeats the same path and message, so a key reports one such
            // finding per scope, as streaming validation does.
            let mut missing_field_reported = false;
            let step_names = |kind| {
                if targets.is_empty() {
                    SmallVec::new()
                } else {
                    field_xps
                        .iter()
                        .zip(&contexts.fields)
                        .map(|(field, context)| {
                            #[cfg(test)]
                            NAME_STEP_PLANS.with(|count| count.set(count.get() + 1));
                            field.name_step_name(self.doc, context, kind)
                        })
                        .collect()
                }
            };
            let mut name_step_fields = NameStepFields::new(
                step_names(NodeKind::Attribute),
                step_names(NodeKind::Element),
            );
            let mut types = FieldTypeCache::new(c.fields.len());
            for target in targets {
                // A target inside a skip subtree is not part of the assessment, so
                // it contributes no key/unique/keyref tuple (XSTS Wild/wild103, wild104).
                if self.is_in_skipped_subtree(NodeRef::new(self.doc, target)) {
                    continue;
                }
                let mut tuple = SmallVec::new();
                // `unique_tuple` holds the typed values that key, unique and keyref equality all
                // compare; the raw `tuple` is kept for diagnostics.
                if !self.identity_reserve(
                    c.fields.len().saturating_mul(
                        mem::size_of::<UniqueIdentityField>()
                            + mem::size_of::<IdentityDiagnosticField>(),
                    ),
                    c.fields.len().saturating_add(1),
                ) {
                    return;
                }
                let mut unique_tuple = Vec::with_capacity(c.fields.len());
                let complete = self.collect_field_tuples(
                    NodeRef::new(self.doc, target),
                    &field_xps,
                    &c.fields,
                    &contexts.fields,
                    &c.name,
                    path,
                    &mut tuple,
                    &mut unique_tuple,
                    unique,
                    &mut name_step_fields,
                    &mut types,
                );
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The next statements are pure saturating folds followed by identity_compare -> identity_charge, which checks self.resource_failed() first and returns false with zero side effects.")]
                self.resource_failed() {
                    return;
                }
                let bytes = unique_tuple
                    .iter()
                    .fold(0usize, |cost, field| cost.saturating_add(field.cost()));
                let comparison_work = unique_tuple.iter().fold(0usize, |cost, field| {
                    cost.saturating_add(field.comparison_work())
                });
                if !self.identity_compare(comparison_work, seen.len())
                    || !self.identity_reserve(mem::size_of::<Vec<UniqueIdentityField>>(), 1)
                {
                    return;
                }
                match &c.kind {
                    ConstraintKind::Key if !complete => {
                        if !mem::replace(&mut missing_field_reported, true) {
                            self.err(
                                ValidationErrorCategory::IdentityConstraint,
                                path,
                                &format!("key '{}' is missing a field value", c.name),
                            );
                        }
                    }
                    _ if !complete => {} // unique/keyref: an absent field simply omits the tuple
                    _ if !unique => references.push(unique_tuple),
                    _ => {
                        if !seen.insert(unique_tuple) {
                            if !self.identity_reserve(bytes.saturating_mul(8), tuple.len()) {
                                return;
                            }
                            let tuple: Vec<_> =
                                tuple.iter().map(|field| field.text(self.doc)).collect();
                            self.err(
                                ValidationErrorCategory::IdentityConstraint,
                                path,
                                &format!(
                                    "duplicate value for {} '{}': {tuple:?}",
                                    kind_word(&c.kind),
                                    c.name
                                ),
                            );
                        }
                    }
                }
            }
            let is_keyref_target = || {
                self.schema
                    .preparation
                    .keyref_targets
                    .as_ref()
                    .is_none_or(|targets| targets.contains(c.key.as_str()))
            };
            if
            // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="Preparation::build always supplies the keyref-target set. Compilation permits refer targets only for key/unique and enforces unique expanded identity-constraint names, so a keyref's own key cannot be a target. Whenever unique is false, is_keyref_target is therefore false too.")]
            unique && is_keyref_target() {
                if !self.identity_reserve(
                    seen.len()
                        .saturating_mul(mem::size_of::<Vec<UniqueIdentityField>>()),
                    seen.len(),
                ) || !self.identity_reserve(c.key.len().saturating_add(128), 1)
                {
                    return;
                }
                let scope = node.handle();
                #[cfg(test)]
                let scope = ScopeHandle::new(scope);
                self.global_key_sets
                    .entry((c.key.clone(), scope))
                    .or_default()
                    .extend(seen);
            } else if let ConstraintKind::KeyRef(refer) = &c.kind {
                if !self.identity_reserve(
                    refer.len().saturating_add(c.name.len()).saturating_add(128),
                    1,
                ) {
                    return;
                }
                let mut part = &path;
                loop {
                    let (name, parent) = match part {
                        Path::Root(name) => (*name, None),
                        Path::Child(parent, name) => (*name, Some(*parent)),
                    };
                    if !self.identity_reserve(name.len().saturating_add(1), 0) {
                        return;
                    }
                    let Some(parent) = parent else { break };
                    part = parent;
                }
                // Defer to check_pending_keyrefs after all key/unique tables are collected.
                self.pending_keyrefs.push((
                    refer.clone(),
                    c.name.clone(),
                    node.handle(),
                    references,
                    path.to_string(),
                ));
            }
        }
    }
}

enum MissingAttrFailure {
    MultipleNodes,
    XPath(crate::Error),
}

/// Split a single `|`-branch of an identity-constraint field expression ending in an attribute
/// step (`@a`, `./@a`, `child/@a`, `a/b/@p:a`, `attribute::a`, `child/attribute::a`) into
/// `(optional_owner_element_xpath, attribute_qname)`.
fn split_attribute_field(branch: &str) -> Option<(Option<&str>, &str)> {
    let mut s = branch.trim();
    while let Some(rest) = s.strip_prefix(
        // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "Stripping an empty prefix never shrinks the XPath field string and loops indefinitely.")]
        "./",
    ) {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to advance past './' loops indefinitely.")]
        s = rest.trim_start();
    }
    if let Some(attr) = s
        .strip_prefix('@')
        .or_else(|| s.strip_prefix("attribute::"))
    {
        let attr = attr.trim();
        if !attr.is_empty() && !attr.contains('/') && !attr.contains('@') {
            return Some((None, attr));
        }
        return None;
    }
    let (owner, attr) = s
        .rsplit_once("/@")
        .or_else(|| s.rsplit_once("/attribute::"))?;
    let owner = owner.trim();
    let attr = attr.trim();
    if !owner.is_empty() && !attr.is_empty() && !attr.contains('/') && !attr.contains('@') {
        return Some((Some(owner), attr));
    }
    None
}

/// The attribute declaration of `ct` that a simple field `@name` selects, by expanded name. A prefix
/// resolves through the constraint's bindings in `xctx`; an unprefixed name has no namespace.
fn field_attribute_decl<'c>(
    ct: &'c ComplexType,
    name: &str,
    xctx: &Context,
) -> Option<&'c AttributeDecl> {
    let (namespace, local) = match name.split_once(':') {
        Some((prefix, local)) => (Some(xctx.namespace(prefix)?), local),
        None => (None, name),
    };
    ct.attributes.iter().find(|declaration| {
        declaration.name == local && declaration.namespace.as_deref() == namespace
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use crate::stream::adapters::StringEventReader;
    use alloc::vec;
    use core::iter;
    use core::slice;

    #[test]
    fn keyref_indexes_charge_value_comparisons_after_collection() {
        use super::*;
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let scope = document.document_element_handle().unwrap().as_node();
        let schema = Schema::new();
        for length in [1, 512] {
            let mut checker = Checker::new(&schema, &document);
            let tuple = || {
                vec![UniqueIdentityField {
                    field_type: IdentityFieldType::Atomic("string"),
                    value: IdentityFieldValue::Text("x".repeat(length)),
                }]
            };
            checker.global_key_sets.insert(
                (CompactString::from("K"), ScopeHandle::new(scope)),
                vec![tuple()],
            );
            checker.pending_keyrefs.push((
                CompactString::from("K"),
                CompactString::from("R"),
                scope,
                vec![tuple()],
                String::from("/r"),
            ));
            checker.validation_work.set(512);
            checker.check_pending_keyrefs();
            checker.restore_resource_failure();
            assert_eq!(checker.resource_failed(), length > 1);
            if length > 1 {
                assert_eq!(
                    checker.entries[0].category(),
                    ValidationErrorCategory::ResourceLimit
                );
            } else {
                assert_eq!(checker.entries, []);
            }
        }
    }

    use super::*;
    use crate::xsd::validate::model::Facets;
    use crate::xsd::validate::validate_for_test as validate;
    #[test]
    fn zero_dec11_element_memo_admission_requires_named_nonlax_ancestors() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><p><v/>text</p></r>"))
                .expect("document");
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &document);
        let root = document.document_element().expect("root").as_node();
        let parent = root.child_elements().next().expect("parent").as_node();
        let value = parent.child_elements().next().expect("value").as_node();
        let key = checker.element_key(value).expect("cacheable element");
        assert_eq!(key.0, root.handle());
        assert_eq!(key.1, parent.raw_expanded_name().expect("parent name"));
        assert_eq!(key.2, value.raw_expanded_name().expect("value name"));
        for lax in [
            vec![value.handle()],
            vec![parent.handle()],
            vec![value.handle(), parent.handle()],
        ] {
            checker.lax_elements = lax.into_iter().collect();
            assert!(checker.element_key(value).is_none());
        }
        checker.lax_elements.clear();
        assert!(checker.element_key(document.root().as_node()).is_none());
        assert!(checker.element_key(root).is_none());
        let text = parent
            .children()
            .find(|node| node.kind() == NodeKind::Text)
            .expect("text");
        assert!(checker.element_key(text).is_none());
    }

    #[test]
    fn zero_dec11_selected_identity_failure_keeps_incomplete_state_and_later_fields() {
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="U"><xs:union memberTypes="xs:int"/></xs:simpleType><xs:complexType name="T"><xs:attribute name="a" type="U"/><xs:attribute name="b" type="xs:string"/></xs:complexType><xs:element name="r" type="T"/></xs:schema>"#,
            &|_| None,
        ).expect("schema");
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r a='1' b='later'/>"),
        )
        .expect("document");
        let mut checker = Checker::new(&schema, &document);
        checker.identity_equality_depth_limit = 1;
        let root = document.document_element().expect("root").as_node();
        assert_eq!(
            latest_collect(
                &mut checker,
                root,
                &["@a", "@b"],
                &[Context::default(), Context::default()],
            ),
            (false, 0, 1)
        );
        assert!(
            checker.entries[0]
                .message()
                .contains("type nesting exceeds")
        );
    }

    #[test]
    fn zero_dec11_identity_collection_never_reenters_after_a_resource_failure() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<r><row v='1'/><row v='2'/><row v='3'/></r>",
            ),
        )
        .expect("document");
        let schema = Schema::new();
        let root = document.document_element().expect("root").as_node();
        let constraint = latest_constraint("c", "row", &["@v[concat('x','y')='xy']"]);
        let mut failures_with_unvisited_rows = 0;
        for budget in 0..96 {
            let mut checker = Checker::new(&schema, &document);
            checker.xpath_budget = crate::xpath::MaterializationBudget::new(budget);
            COLLECTIONS_AFTER_FAILURE.with(|count| count.set(0));
            FIELD_COLLECTIONS.with(|count| count.set(0));
            checker.check_identity_constraints(root, slice::from_ref(&constraint), Path::Root("r"));
            if checker.resource_failed() && (1..3).contains(&FIELD_COLLECTIONS.with(Cell::get)) {
                failures_with_unvisited_rows += 1;
            }
            assert_eq!(
                COLLECTIONS_AFTER_FAILURE.with(Cell::get),
                0,
                "budget {budget}"
            );
        }
        assert!(failures_with_unvisited_rows > 0);
    }

    #[test]
    fn zero_dec11_qname_attribute_values_resolve_at_their_owner_without_reparenting() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns='urn:default' xmlns:p='urn:p' value='p:item'/>",
            ),
        )
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        let attribute = root.attribute_nodes().next().expect("attribute");
        for (text, namespace) in [("p:item", "urn:p"), ("item", "urn:default")] {
            let value = Checker::expand_qname_field_value(attribute, text);
            assert_eq!(value, Checker::expand_qname_field_value(root, text));
            assert_eq!(
                value,
                IdentityFieldValue::QName {
                    namespace: namespace.into(),
                    local: "item".into(),
                }
            );
        }
    }

    std::thread_local! {
        pub(super) static COLLECTIONS_AFTER_FAILURE: Cell<usize> = const { Cell::new(0) };
        pub(super) static FIELD_COLLECTIONS: Cell<usize> = const { Cell::new(0) };
        pub(super) static OWNER_RESOLUTIONS: Cell<usize> = const { Cell::new(0) };
        pub(super) static SKIPPED_ANCESTRY_STEPS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn dec10_identity_contexts_refresh_each_independent_binding_and_field_count() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:v>first</a:v><b:v>second</b:v></r>",
            ),
        )
        .expect("document");
        let root = document.document_element().expect("root").as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &document);
        let namespaces = |uri: &str| Arc::new(BTreeMap::from([("p".into(), uri.into())]));
        for changed in 0..5 {
            let mut constraint = latest_constraint("c", "v", &["v", "v"]);
            constraint.selector_namespaces = namespaces("urn:a");
            constraint.field_namespaces = vec![namespaces("urn:a"), namespaces("urn:a")];
            constraint.selector_default_ns = Some("urn:a".into());
            constraint.field_default_ns = vec![Some("urn:a".into()); 2];
            checker.identity_contexts(&constraint);
            match changed {
                0 => constraint.selector_namespaces = namespaces("urn:b"),
                1 => constraint.field_namespaces[1] = namespaces("urn:b"),
                2 => constraint.selector_default_ns = Some("urn:b".into()),
                3 => constraint.field_default_ns[1] = Some("urn:b".into()),
                _ => {
                    constraint.fields.push("v".into());
                    constraint.field_namespaces.push(namespaces("urn:b"));
                    constraint.field_default_ns.push(Some("urn:b".into()));
                }
            }
            let contexts = checker.identity_contexts(&constraint);
            let all_contexts: Vec<_> = iter::once(&contexts.selector)
                .chain(&contexts.fields)
                .collect();
            assert_eq!(all_contexts.len(), constraint.fields.len() + 1);
            for (index, context) in all_contexts.into_iter().enumerate() {
                for (expression, qualified) in [("p:v", true), ("v", false)] {
                    let second = matches!(
                        (changed, index, qualified),
                        (0, 0, true) | (1, 2, true) | (2, 0, false) | (3, 2, false) | (4, 3, _)
                    );
                    let selected = XPath::compile(expression)
                        .expect("XPath")
                        .select_nodes_with(root, context)
                        .expect("selection");
                    assert_eq!(selected.len(), 1);
                    assert_eq!(
                        NodeRef::new(&document, selected[0]).string_value(),
                        if second { "second" } else { "first" }
                    );
                }
            }
        }
    }

    #[test]
    fn dec10_identity_contexts_replace_stale_namespace_and_default_bindings() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = Schema::new();
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:b='urn:b'><a:v>first</a:v><b:v>second</b:v></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let mut checker = Checker::new(&schema, &document);
        let mut constraint = latest_constraint("c", "v", &["v", "v"]);
        for selected in ["urn:a", "urn:b", "urn:a"] {
            constraint.selector_default_ns = Some(selected.into());
            constraint.field_default_ns = vec![Some(selected.into()); 2];
            let contexts = checker.identity_contexts(&constraint);
            let expected = if selected == "urn:a" {
                "first"
            } else {
                "second"
            };
            let expression = XPath::compile("v").unwrap();
            for context in [&contexts.selector, &contexts.fields[0], &contexts.fields[1]] {
                let values = expression.select_nodes_with(root, context).unwrap();
                assert_eq!(values.len(), 1);
                assert_eq!(NodeRef::new(&document, values[0]).string_value(), expected);
            }
        }
        let expression = XPath::compile("p:v").unwrap();
        for index in 0..3 {
            let namespace = if index == 1 { "urn:b" } else { "urn:a" };
            let mut bindings = BTreeMap::new();
            bindings.insert("p".into(), namespace.into());
            constraint.selector_namespaces = Arc::new(bindings);
            constraint.field_namespaces[1] = Arc::clone(&constraint.selector_namespaces);
            let contexts = checker.identity_contexts(&constraint);
            let expected = if index == 1 { "second" } else { "first" };
            for context in [&contexts.selector, &contexts.fields[1]] {
                let values = expression.select_nodes_with(root, context).unwrap();
                assert_eq!(values.len(), 1);
                assert_eq!(NodeRef::new(&document, values[0]).string_value(), expected);
            }
        }
    }

    #[test]
    fn campaign_identity_context_cache_keeps_hits_and_its_full_capacity_replacement_policy() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = Schema::new();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut checker = Checker::new(&schema, &doc);
        let mut constraints = (0..65)
            .map(|index| latest_constraint(&format!("c{index}"), ".", &["@id"]))
            .collect::<Vec<_>>();
        let first = checker.identity_contexts(&constraints[0]);
        assert!(Rc::ptr_eq(
            &first,
            &checker.identity_contexts(&constraints[0])
        ));
        for constraint in &constraints[1..64] {
            checker.identity_contexts(constraint);
        }
        checker.identity_contexts(&constraints[64]);
        assert_eq!(checker.identity_contexts.as_ref().unwrap().len(), 64);
        constraints[0].selector_default_ns = Some("urn:changed".into());
        let replacement = checker.identity_contexts(&constraints[0]);
        assert!(!Rc::ptr_eq(&first, &replacement));
        assert!(Rc::ptr_eq(
            &replacement,
            &checker.identity_contexts(&constraints[0])
        ));
    }

    #[test]
    fn campaign_identity_owner_type_cache_avoids_resolving_same_named_siblings_again() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = identity_planning_schema();
        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><row/><row/></r>")).unwrap();
        let checker = Checker::new(&schema, &doc);
        let mut cache = FieldTypeCache::new(1);
        OWNER_RESOLUTIONS.with(|count| count.set(0));
        for row in doc.document_element().unwrap().as_node().child_elements() {
            assert!(
                checker
                    .owner_field_type(row.as_node(), &mut cache)
                    .is_some()
            );
        }
        assert_eq!(OWNER_RESOLUTIONS.with(Cell::get), 1);
    }

    #[test]
    fn campaign_selected_identity_fields_do_not_retain_unrequested_diagnostic_tuples() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = Schema::new();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r id='p:value' xmlns:p='urn:value'/>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let mut checker = Checker::new(&schema, &doc);
        SKIPPED_ANCESTRY_STEPS.with(|count| count.set(0));
        assert!(!checker.is_in_skipped_subtree(root));
        assert_eq!(SKIPPED_ANCESTRY_STEPS.with(Cell::get), 0);
        assert_eq!(
            latest_collect(&mut checker, root, &["@id"], &[Context::default()]),
            (true, 0, 1)
        );
        let attribute = root.attribute_nodes().next().unwrap();
        assert_eq!(
            Checker::expand_qname_field_value(attribute, "p:value"),
            IdentityFieldValue::QName {
                namespace: "urn:value".into(),
                local: "value".into()
            }
        );
    }

    #[test]
    fn campaign_field_element_memo_is_bounded_and_promotes_hits_before_eviction() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use core::fmt::Write as _;
        let mut source = format!(r#"<xs:schema xmlns:xs="{XSD_NS}">"#);
        let mut instance = String::from("<r>");
        for index in 0..=FIELD_TYPE_MEMO_SLOTS {
            write!(source, "<xs:element name='n{index}' type='xs:string'/>").unwrap();
            write!(instance, "<n{index}/>").unwrap();
        }
        source.push_str("</xs:schema>");
        instance.push_str("</r>");
        let schema = super::super::super::parse::compile(&source, &|_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&instance)).unwrap();
        let nodes = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect::<Vec<_>>();
        let mut checker = Checker::new(&schema, &doc);
        let parent_type = ResolvedType::Complex(checker.ur_any_type());
        checker.assessed_elements.insert(
            doc.document_element().unwrap().handle().into(),
            (parent_type, None),
        );
        for node in &nodes[..FIELD_TYPE_MEMO_SLOTS] {
            assert!(checker.resolve_field_element_type(*node).is_some());
        }
        assert_eq!(
            checker.field_type_memo.borrow().len(),
            FIELD_TYPE_MEMO_SLOTS
        );
        assert!(checker.resolve_field_element_type(nodes[1]).is_some());
        let mut expected = nodes[..FIELD_TYPE_MEMO_SLOTS]
            .iter()
            .map(|node| node.handle())
            .collect::<Vec<_>>();
        let promoted = expected.remove(1);
        expected.push(promoted);
        assert_eq!(
            checker
                .field_type_memo
                .borrow()
                .iter()
                .map(|entry| entry.0)
                .collect::<Vec<_>>(),
            expected
        );
        assert!(
            checker
                .resolve_field_element_type(nodes[FIELD_TYPE_MEMO_SLOTS])
                .is_some()
        );
        expected.remove(0);
        expected.push(nodes[FIELD_TYPE_MEMO_SLOTS].handle());
        assert_eq!(
            checker
                .field_type_memo
                .borrow()
                .iter()
                .map(|entry| entry.0)
                .collect::<Vec<_>>(),
            expected
        );
    }

    struct MalformedProvider {
        identity: crate::dom::DocumentIdentity,
    }

    impl MalformedProvider {
        fn handle(&self, index: u32) -> crate::dom::NodeHandle {
            self.identity.handle(index).expect("handle")
        }

        fn index(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<usize, crate::dom::NodeAccessError> {
            self.identity.resolve(node, 6)
        }
    }

    impl crate::dom::NodeProvider for MalformedProvider {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(crate::dom::NodeHandle)) {
            for index in 0..6 {
                visitor(self.handle(index));
            }
        }
        fn root_handle(&self) -> crate::dom::NodeHandle {
            self.handle(0)
        }
        fn kind(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<NodeKind, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                0 => NodeKind::Document,
                1 | 3 | 5 => NodeKind::Element,
                2 => NodeKind::Comment,
                4 => NodeKind::Attribute,
                _ => unreachable!(),
            })
        }
        fn parent(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                0 | 4 => None,
                1 => Some(self.handle(0)),
                2 | 5 => Some(self.handle(1)),
                3 => Some(self.handle(2)),
                _ => unreachable!(),
            })
        }
        fn first_child(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                0 => Some(self.handle(1)),
                1 => Some(self.handle(2)),
                2 => Some(self.handle(3)),
                _ => None,
            })
        }
        fn next_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            Ok((self.index(node)? == 2).then(|| self.handle(5)))
        }
        fn prev_sibling(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            Ok((self.index(node)? == 5).then(|| self.handle(2)))
        }
        fn first_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            Ok((self.index(node)? == 1).then(|| self.handle(4)))
        }
        fn next_attribute(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn first_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn next_namespace(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::dom::NodeHandle>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn qname(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::model::QName<'_>>, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                1 => Some(crate::model::QName::local("r")),
                3 => Some(crate::model::QName::local("v")),
                4 => Some(crate::model::QName::local("a")),
                _ => None,
            })
        }
        fn expanded_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<crate::model::ExpandedName<'_>>, crate::dom::NodeAccessError> {
            Ok(match self.index(node)? {
                1 => Some(crate::model::ExpandedName::new(None, "r")),
                3 => Some(crate::model::ExpandedName::new(None, "v")),
                4 => Some(crate::model::ExpandedName::new(None, "a")),
                _ => None,
            })
        }
        fn string_value(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<alloc::borrow::Cow<'_, str>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(alloc::borrow::Cow::Borrowed(""))
        }
        fn pi_target(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<&str>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn namespace_node_name(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<&str>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
        fn namespace_binding(
            &self,
            node: crate::dom::NodeHandle,
        ) -> Result<Option<(Option<&str>, &str)>, crate::dom::NodeAccessError> {
            self.index(node)?;
            Ok(None)
        }
    }

    #[test]
    fn malformed_navigator_nodes_return_none_without_panicking() {
        let doc = crate::dom::SourceDocument::new(MalformedProvider {
            identity: crate::dom::DocumentIdentity::new().expect("identity"),
        })
        .expect("source document");
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        // Node 4: orphan Attribute (`parent() == None`)
        assert!(
            checker
                .field_simple_type(NodeRef::from_position(&doc, 4))
                .is_none()
        );
        // Node 3: Element whose parent is unnamed Comment (Node 2) under Element (Node 1)
        assert!(
            checker
                .element_key(NodeRef::from_position(&doc, 3))
                .is_none()
        );
        // Node 5: empty unnamed Element (`local_name() == None`)
        assert!(
            checker
                .empty_field_default(NodeRef::from_position(&doc, 5))
                .is_none()
        );
    }

    #[test]
    fn campaign_empty_element_defaults_exclude_attributes_content_and_nilled_nodes() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string" default="fallback" nillable="true"/></xs:schema>"#,
            &|_| None,
        ).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" e=""><e/><e>actual</e><e xsi:nil="true"/><e><child/></e></r>"#,
        )).unwrap();
        let checker = Checker::new(&schema, &doc);
        let root = doc.document_element().unwrap();
        let attribute = root
            .attributes()
            .map(crate::dom::AttributeRef::as_node)
            .find(|node| node.local_name() == Some("e"))
            .unwrap();
        assert!(checker.empty_field_default(attribute).is_none());
        for (index, node) in root.as_node().child_elements().enumerate() {
            assert_eq!(
                checker.empty_field_default(node.as_node()).is_some(),
                index == 0
            );
        }
    }

    fn identity_planning_schema() -> Schema {
        super::super::super::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="row" minOccurs="0" maxOccurs="unbounded"><xs:complexType><xs:attribute name="v" type="xs:int"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="@v"/></xs:unique><xs:keyref name="k" refer="u"><xs:selector xpath="row"/><xs:field xpath="@v"/></xs:keyref></xs:element></xs:schema>"#,
            &|_| None,
        ).unwrap()
    }

    #[test]
    fn campaign_identity_plans_follow_selector_targets_without_reserving_keyref_hash_sets() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = identity_planning_schema();
        for (instance, keyref, expected_plans) in [
            ("<r/>", false, 0),
            ("<r><row v='1'/><row v='2'/></r>", false, 2),
            ("<r><row v='1'/><row v='2'/></r>", true, 2),
        ] {
            let doc = ReadOnlyDocument::parse(StringEventReader::from_str(instance)).unwrap();
            let root = doc.document_element().unwrap().as_node();
            let constraint = schema
                .element_by(None, "r")
                .unwrap()
                .constraints
                .iter()
                .find(|constraint| matches!(constraint.kind, ConstraintKind::KeyRef(_)) == keyref)
                .unwrap();
            let mut checker = Checker::new(&schema, &doc);
            NAME_STEP_PLANS.with(|count| count.set(0));
            checker.check_identity_constraints(root, slice::from_ref(constraint), Path::Root("r"));
            assert_eq!(NAME_STEP_PLANS.with(Cell::get), expected_plans);
            #[cfg(exemel_seeded_hash)]
            assert_eq!(
                IDENTITY_SET_CAPACITY.with(Cell::get) > 0,
                !keyref && expected_plans > 0
            );
            assert!(checker.entries.is_empty(), "{:?}", checker.messages());
        }
    }

    #[test]
    fn campaign_sticky_identity_resource_failure_does_not_allocate_constraint_contexts() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let schema = identity_planning_schema();
        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r><row v='1'/></r>")).unwrap();
        let root = doc.document_element().unwrap().as_node();
        let mut checker = Checker::new(&schema, &doc);
        checker.err(
            ValidationErrorCategory::ResourceLimit,
            Path::Root("r"),
            "work budget exhausted",
        );
        checker.check_identity_constraints(
            root,
            &schema.element_by(None, "r").unwrap().constraints,
            Path::Root("r"),
        );
        assert!(checker.identity_contexts.is_none());
        assert_eq!(checker.entries.len(), 1);
    }

    #[test]
    fn campaign_declared_field_memo_reuses_each_owner_and_evicts_the_oldest_entry() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use core::fmt::Write as _;

        let mut source = format!(r#"<xs:schema xmlns:xs="{XSD_NS}">"#);
        let mut children = String::new();
        let mut instance = String::from("<r>");
        for index in 0..=DECLARED_TYPE_MEMO_SLOTS {
            write!(source, "<xs:element name='n{index}' type='xs:string'/>").unwrap();
            write!(children, "<xs:element name='n{index}' type='xs:int'/>").unwrap();
            write!(instance, "<n{index}/>").unwrap();
        }
        write!(source, "<xs:complexType name='Owner'><xs:sequence>{children}</xs:sequence></xs:complexType></xs:schema>").unwrap();
        instance.push_str("</r>");
        let schema = super::super::super::parse::compile(&source, &|_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&instance)).unwrap();
        let nodes: Vec<_> = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        let checker = Checker::new(&schema, &doc);
        let owner = &schema.complex_types["Owner"];
        for owner in [None, Some(owner)] {
            for _ in 0..2 {
                let resolved = checker
                    .declared_field_type(owner, nodes[0].raw_expanded_name().unwrap(), nodes[0])
                    .unwrap();
                let actual = checker
                    .simple_type_from_resolved(resolved)
                    .unwrap()
                    .atomic_base();
                assert_eq!(
                    actual,
                    Some(if owner.is_some() {
                        BuiltIn::Int
                    } else {
                        BuiltIn::String
                    })
                );
            }
            assert_eq!(
                checker.declared_type_memo.borrow().len(),
                if owner.is_some() { 2 } else { 1 }
            );
        }
        let checker = Checker::new(&schema, &doc);
        for (index, node) in nodes.iter().copied().enumerate() {
            checker
                .declared_field_type(None, node.raw_expanded_name().unwrap(), node)
                .unwrap();
            let memo = checker.declared_type_memo.borrow();
            assert_eq!(memo.len(), (index + 1).min(DECLARED_TYPE_MEMO_SLOTS));
            assert_eq!(memo.capacity(), DECLARED_TYPE_MEMO_SLOTS);
            assert_eq!(
                memo[0].1,
                nodes[usize::from(index == DECLARED_TYPE_MEMO_SLOTS)]
                    .raw_expanded_name()
                    .unwrap()
            );
        }
        let memo = checker.declared_type_memo.borrow();
        assert_eq!(
            memo.last().unwrap().1,
            nodes.last().unwrap().raw_expanded_name().unwrap()
        );
    }

    #[test]
    fn campaign_field_caches_keep_owner_names_attribute_names_and_field_slots_separate() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:sequence><xs:element name="c" type="xs:string"/></xs:sequence><xs:attribute name="x" type="xs:int"/><xs:attribute name="y" type="xs:boolean"/></xs:complexType><xs:complexType name="U"><xs:sequence><xs:element name="c" type="xs:int"/></xs:sequence><xs:attribute name="x" type="xs:string"/><xs:attribute name="y" type="xs:decimal"/></xs:complexType><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="T"/><xs:element name="b" type="U"/><xs:element name="a" type="T"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
        let schema = super::super::super::parse::compile(source, &|_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><a x='1' y='true'><c>text</c></a><b x='s' y='2'><c>3</c></b><a x='2' y='false'><c>last</c></a></r>",
        )).unwrap();
        let root = doc.root().as_node().child_elements().next().unwrap();
        let rows: Vec<_> = root
            .as_node()
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        let checker = Checker::new(&schema, &doc);
        let mut cache = FieldTypeCache::new(2);
        for (row, x_type, y_type, child_type) in [
            (rows[0], BuiltIn::Int, BuiltIn::Boolean, BuiltIn::String),
            (rows[1], BuiltIn::String, BuiltIn::Decimal, BuiltIn::Int),
        ] {
            let owner = checker.owner_field_type(row, &mut cache).unwrap();
            assert!(cache.sibling.is_some());
            let x = row
                .attribute_nodes()
                .find(|a| a.local_name() == Some("x"))
                .unwrap();
            let y = row
                .attribute_nodes()
                .find(|a| a.local_name() == Some("y"))
                .unwrap();
            let st = checker
                .cached_attribute_field_type(1, y, owner.clone(), &mut cache)
                .unwrap();
            assert_eq!(st.atomic_base(), Some(y_type));
            assert!(cache.attributes[1].is_some());
            let st = checker
                .cached_attribute_field_type(1, x, owner.clone(), &mut cache)
                .unwrap();
            assert_eq!(st.atomic_base(), Some(x_type));
            let st = checker
                .cached_attribute_field_type(0, y, owner, &mut cache)
                .unwrap();
            assert_eq!(st.atomic_base(), Some(y_type));
            let child = row.child_elements().next().unwrap().as_node();
            let resolved = checker
                .cached_element_field_type(1, child, &mut cache)
                .unwrap();
            assert_eq!(
                checker
                    .simple_type_from_resolved(resolved)
                    .unwrap()
                    .atomic_base(),
                Some(child_type)
            );
            assert!(cache.elements[1].is_some());
        }
        let mut checker = Checker::new(&schema, &doc);
        let mut cache = FieldTypeCache::new(2);
        checker.owner_field_type(rows[0], &mut cache).unwrap();
        checker.lax_elements.insert(rows[2].handle());
        assert!(matches!(
            checker.owner_field_type(rows[2], &mut cache).unwrap(),
            ResolvedType::Complex(actual) if Arc::ptr_eq(&actual, &checker.ur_any_type())
        ));
    }

    #[test]
    fn campaign_default_fields_reject_non_attribute_and_missing_type_information() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="c" minOccurs="0"><xs:complexType><xs:attribute name="k" type="xs:int" default="7"/></xs:complexType></xs:element></xs:sequence><xs:attribute name="a" type="xs:int" default="2"/></xs:complexType></xs:element></xs:schema>"#;
        let schema = super::super::super::parse::compile(source, &|_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r><c/></r>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let checker = Checker::new(&schema, &doc);
        let context = Context::default().with_namespace("p", "urn:field");
        assert_eq!(
            checker
                .field_default_value(root, "@a", &context)
                .unwrap()
                .lexical,
            "2"
        );
        assert_eq!(
            checker
                .field_default_value(root, "c/@k", &context)
                .unwrap()
                .lexical,
            "7"
        );
        for field in [
            "c",
            "x/p:c",
            "c | @p:c",
            ".",
            "@missing",
            "@unbound:a",
            "@p:a",
        ] {
            assert!(
                checker.field_default_value(root, field, &context).is_none(),
                "{field}"
            );
        }
        for field in ["c", "@missing", "@unbound:a"] {
            assert!(
                checker.field_default_type(root, field, &context).is_none(),
                "{field}"
            );
        }
        let unknown = ReadOnlyDocument::parse(StringEventReader::from_str("<unknown/>")).unwrap();
        let checker = Checker::new(&schema, &unknown);
        let node = unknown
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        assert!(checker.field_default_value(node, "@a", &context).is_none());
        assert!(checker.field_default_type(node, "@a", &context).is_none());
    }

    #[test]
    fn campaign_list_identity_diagnostics_separate_every_item_with_one_space() {
        let text = |s: &str| UniqueIdentityField {
            field_type: IdentityFieldType::Atomic("string"),
            value: IdentityFieldValue::Text(s.into()),
        };
        let list = UniqueIdentityField {
            field_type: IdentityFieldType::List,
            value: IdentityFieldValue::List(vec![text("first"), text("middle"), text("last")]),
        };
        assert_eq!(tuple_text(&[list]), ["first middle last"]);
    }

    fn latest_constraint(name: &str, selector: &str, fields: &[&str]) -> IdentityConstraint {
        IdentityConstraint {
            kind: ConstraintKind::Unique,
            name: name.into(),
            key: expanded_key(None, name).into(),
            selector: selector.into(),
            fields: fields.iter().map(|field| Box::from(*field)).collect(),
            selector_namespaces: Arc::default(),
            field_namespaces: fields.iter().map(|_| Arc::default()).collect(),
            selector_default_ns: None,
            field_default_ns: fields.iter().map(|_| None).collect(),
        }
    }

    fn latest_collect<'a, N: Navigator + ?Sized>(
        checker: &mut Checker<'a, N>,
        target: NodeRef<'a, N>,
        fields: &[&str],
        contexts: &[Context],
    ) -> (bool, usize, usize) {
        let expressions = fields
            .iter()
            .map(|field| checker.compiled_xpath(field).unwrap())
            .collect::<Vec<_>>();
        let fields = fields
            .iter()
            .map(|field| Box::from(*field))
            .collect::<Vec<_>>();
        let mut tuple = SmallVec::new();
        let mut unique = Vec::new();
        let complete = checker.collect_field_tuples(
            target,
            &expressions,
            &fields,
            contexts,
            "latest",
            Path::Root("r"),
            &mut tuple,
            &mut unique,
            false,
            &mut NameStepFields::new(SmallVec::new(), SmallVec::new()),
            &mut FieldTypeCache::new(fields.len()),
        );
        (complete, tuple.len(), unique.len())
    }

    #[test]
    fn latest_field_collection_stops_resource_errors_without_marking_a_tuple_complete() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><a>1</a><a>2</a><b>3</b></r>",
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let schema = Schema::new();
        let mut checker = Checker::new(&schema, &doc);
        let budget = crate::xpath::MaterializationBudget::new(0);
        let context = Context::default().with_materialization_budget(&budget);
        assert_eq!(
            latest_collect(
                &mut checker,
                root,
                &["a[concat('x', 'y') = 'xy']", "b"],
                &[context.clone(), context]
            ),
            (false, 0, 0)
        );
        assert!(checker.resource_failed());
        assert_eq!(checker.entries.len(), 1);
    }

    #[test]
    fn latest_absent_default_fields_preserve_incomplete_state_later_values_and_lazy_diagnostics() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType name="T"><xs:attribute name="a" type="xs:int" default="1"/><xs:attribute name="b" type="xs:int" default="2"/></xs:complexType><xs:element name="r" type="T"/></xs:schema>"#;
        let mut schema = super::super::super::parse::compile(source, &|_| None).unwrap();
        let mut item = Arc::new(SimpleType::atomic(BuiltIn::Int));
        for _ in 0..256 {
            item = Arc::new(SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Inline(item))),
                ..SimpleType::atomic(BuiltIn::Int)
            });
        }
        let mut complex = (*schema.complex_types["T"]).clone();
        complex.attributes[0].simple = SimpleRef::Inline(item);
        schema
            .elements
            .get_mut(&expanded_key(None, "r"))
            .unwrap()
            .type_ref = TypeRef::Inline(Box::new(TypeDef::Complex(Arc::new(complex))));
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut checker = Checker::new(&schema, &doc);
        for fields in [["./@a", "./@b"], ["./@b", "./@a"]] {
            checker.entries.clear();
            assert_eq!(
                latest_collect(
                    &mut checker,
                    root,
                    &fields,
                    &[Context::default(), Context::default()]
                ),
                (false, 0, 1)
            );
            assert_eq!(checker.entries.len(), 1);
            assert!(
                checker.entries[0]
                    .message()
                    .contains("type nesting exceeds")
            );
        }
    }

    #[test]
    fn latest_typed_identity_values_keep_qname_context_and_exact_list_depth() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r xmlns:p='urn:p'/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let schema = Schema::new();
        let checker = Checker::new(&schema, &doc);
        let union = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::QName))),
                SimpleRef::Inline(Arc::new(SimpleType::atomic(BuiltIn::String))),
            ]),
            ..SimpleType::atomic(BuiltIn::String)
        };
        let value = checker
            .typed_unique_value(root, &union, "p:value", 0)
            .unwrap();
        assert!(
            matches!(value.value, IdentityFieldValue::QName { ref namespace, .. } if namespace.as_str() == "urn:p")
        );
        let mut list = Arc::new(SimpleType::atomic(BuiltIn::Int));
        for _ in 0..255 {
            list = Arc::new(SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Inline(list))),
                ..SimpleType::atomic(BuiltIn::Int)
            });
        }
        assert!(checker.typed_unique_value(root, &list, "1", 0).is_some());
        *checker.schema_namespaces.borrow_mut() = Some(Arc::default());
        assert!(
            checker
                .typed_unique_value(root, &SimpleType::atomic(BuiltIn::QName), "p:value", 0)
                .is_none()
        );
    }

    #[test]
    fn latest_identity_scope_does_not_publish_tables_after_a_prior_resource_failure() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r>value</r>")).unwrap();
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
        checker.check_identity_constraints(
            root,
            &[latest_constraint("u", ".", &["."])],
            Path::Root("r"),
        );
        assert!(checker.global_key_sets.is_empty());
    }

    #[test]
    fn unreferenced_keys_skip_match_tables_and_render_raw_duplicate_values_lazily() {
        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::Schema as PreparedSchema;

        for (extra, input, expected) in [
            (
                "",
                "<r><k id='001'/><k id='+1'/></r>",
                "duplicate value for key 'ids': [\"+1\"]",
            ),
            (
                "default='+01'",
                "<r><k/><k/></r>",
                "duplicate value for key 'ids': [\"+01\"]",
            ),
        ] {
            let xsd = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='k' maxOccurs='unbounded'><xs:complexType><xs:attribute name='id' type='xs:int' {extra}/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name='ids'><xs:selector xpath='k'/><xs:field xpath='@id'/></xs:key></xs:element></xs:schema>"
            );
            let schema = PreparedSchema::compile(
                Document::parse(StringEventReader::from_str(&xsd)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap();
            let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
            let mut checker = Checker::new(&schema.inner, &doc);
            checker.check_root(NodeRef::new(
                &doc,
                doc.document_element_handle().unwrap().as_node(),
            ));
            assert!(
                checker.global_key_sets.is_empty(),
                "unreferenced key tuples must not be retained"
            );
            assert_eq!(checker.entries.len(), 1);
            assert_eq!(checker.entries[0].message(), expected);
        }
    }

    #[test]
    fn referenced_empty_and_populated_key_tables_keep_missing_reference_errors() {
        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::Schema as PreparedSchema;

        let xsd = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='k' minOccurs='0' maxOccurs='unbounded'><xs:complexType><xs:attribute name='id' type='xs:int'/></xs:complexType></xs:element><xs:element name='ref'><xs:complexType><xs:attribute name='id' type='xs:int'/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name='ids'><xs:selector xpath='k'/><xs:field xpath='@id'/></xs:key><xs:keyref name='refs' refer='ids'><xs:selector xpath='ref'/><xs:field xpath='@id'/></xs:keyref></xs:element></xs:schema>";
        let schema =
            PreparedSchema::compile(Document::parse(StringEventReader::from_str(xsd)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        for (xml, valid, count) in [
            ("<r><k id='01'/><ref id='+1'/></r>", true, 1),
            ("<r><ref id='1'/></r>", false, 0),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let mut checker = Checker::new(&schema.inner, &doc);
            checker.check_root(NodeRef::new(
                &doc,
                doc.document_element_handle().unwrap().as_node(),
            ));
            let scopes: Vec<_> = checker
                .global_key_sets
                .iter()
                .filter(|((name, _), _)| name.as_str() == expanded_key(None, "ids"))
                .map(|(_, tuples)| tuples.len())
                .collect();
            assert_eq!(scopes, [count]);
            assert_eq!(checker.entries.is_empty(), valid);
            if !valid {
                assert!(checker.entries[0].message().contains("has no matching key"));
            }
        }
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "the schema fixture has no external dependencies"
    )]
    fn repeated_identity_scopes_have_bounded_comparison_work() {
        use core::fmt::Write as _;

        use crate::dom::ReadOnlyDocument as Document;
        use crate::stream::adapters::StringEventReader;

        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="scope" maxOccurs="unbounded"><xs:complexType><xs:sequence>
              <xs:element name="key"><xs:complexType>
                <xs:attribute name="id" type="xs:int" use="required"/>
              </xs:complexType></xs:element>
              <xs:element name="ref"><xs:complexType>
                <xs:attribute name="id" type="xs:int" use="required"/>
              </xs:complexType></xs:element>
            </xs:sequence></xs:complexType>
            <xs:key name="ids"><xs:selector xpath="key"/><xs:field xpath="@id"/></xs:key>
            <xs:keyref name="refs" refer="ids">
              <xs:selector xpath="ref"/><xs:field xpath="@id"/>
            </xs:keyref></xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
        let schema_doc = Document::parse(StringEventReader::from_str(source)).unwrap();
        let crate::CompilationStep::Complete(schema) =
            crate::xsd::Schema::compile(schema_doc).unwrap()
        else {
            panic!("the fixture has no imports");
        };
        let schema = schema
            .with_max_validation_work(50_000_000)
            .with_max_identity_tuple_bytes(64 * 1024 * 1024)
            .with_max_identity_tuple_entries(500_000);
        let mut previous = None;
        for scopes in [1_000, 2_000, 4_000, 10_000] {
            let mut xml = String::from("<root>");
            for id in 0..scopes {
                write!(xml, "<scope><key id='{id}'/><ref id='{id}'/></scope>").unwrap();
            }
            xml.push_str("</root>");
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            ScopeHandle::reset();
            assert!(schema.validate(&document).unwrap().is_valid());
            let work = ScopeHandle::comparisons();
            assert!(work >= scopes, "the probe observes real scope comparisons");
            assert!(
                work <= scopes * 128,
                "{scopes} activation scopes examined {work} scope keys"
            );
            if let Some((previous_scopes, previous_work)) = previous {
                assert!(
                    work * previous_scopes <= previous_work * scopes * 3 / 2,
                    "scope work must not grow quadratically"
                );
            }
            previous = Some((scopes, work));
            std::println!("identity_scopes={scopes} scope_comparisons={work}");
            if scopes == 10_000 {
                let xml = xml.replacen("<ref id='0'/>", "<ref id='1'/>", 1);
                let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                let assessment = schema.validate(&document).unwrap();
                assert!(!assessment.is_valid());
                assert_eq!(
                    assessment
                        .findings()
                        .iter()
                        .filter(|finding| finding.message().contains("has no matching key"))
                        .count(),
                    1,
                    "a sibling scope's key must not satisfy the first scope's reference"
                );
            }
        }
    }

    fn errors(body: &str, xml: &str) -> String {
        let xsd =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        match validate(&xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        }
    }

    #[test]
    fn typed_identity_values_bound_recursion_and_keep_invalid_union_values_untyped() {
        let schema = Schema::new();
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
        )
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let checker = Checker::new(&schema, &doc);
        let boolean = SimpleType::atomic(BuiltIn::Boolean);
        let value = checker
            .typed_unique_value(root, &boolean, "true", 255)
            .unwrap();
        assert_eq!(
            value.field_type,
            IdentityFieldType::Atomic(BuiltIn::Boolean.value_space())
        );
        assert!(
            checker
                .typed_unique_value(root, &boolean, "true", 256)
                .is_none()
        );
        let union = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Named("xs:boolean".into()),
                SimpleRef::Named("xs:integer".into()),
            ]),
            facets: Facets::default(),
            id_kind: IdKind::None,
            base: None,
        };
        assert_eq!(
            checker.typed_unique_value(root, &union, " invalid ", 0),
            Some(UniqueIdentityField {
                field_type: IdentityFieldType::Untyped,
                value: IdentityFieldValue::Text(String::from("invalid")),
            })
        );
    }

    #[test]
    fn default_field_types_follow_xsi_type_and_simple_content_declarations() {
        let schema = crate::xsd::Schema::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                      <xs:complexType name="Extended"><xs:simpleContent>
                        <xs:extension base="xs:string"/>
                      </xs:simpleContent></xs:complexType>
                      <xs:complexType name="Record"><xs:sequence>
                        <xs:element name="simple" type="xs:int" minOccurs="0" default="1"/>
                        <xs:element name="extended" type="Extended" minOccurs="0" default="x"/>
                        <xs:element name="complex" minOccurs="0"><xs:complexType/></xs:element>
                      </xs:sequence><xs:attribute name="code" type="xs:boolean" default="true"/>
                      </xs:complexType><xs:element name="r" type="Record"/>
                    </xs:schema>"#,
                ),
            )
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:type='Record'>\
                 <simple>2</simple></r>",
            ),
        )
        .unwrap();
        let checker = Checker::new(&schema.inner, &doc);
        let root = doc.document_element().unwrap().as_node();
        for (field, expected) in [
            ("@code", Some(BuiltIn::Boolean)),
            ("simple", None),
            ("extended", None),
            ("complex", None),
            ("missing", None),
        ] {
            assert_eq!(
                checker
                    .field_default_type(root, field, &Context::new())
                    .as_deref()
                    .and_then(SimpleType::atomic_base),
                expected
            );
        }
        let child = root.child_elements().next().unwrap().as_node();
        assert!(
            checker
                .field_default_type(child, "@code", &Context::new())
                .is_none()
        );
    }

    /// An unprefixed `QName` field value takes the in-scope *default* namespace, so it is the same
    /// key as the equivalent prefixed spelling.
    #[test]
    fn an_unprefixed_qname_field_uses_the_default_namespace_binding() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:t="urn:t" targetNamespace="urn:t"
                                elementFormDefault="qualified">
                       <xs:element name="root">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:element name="k" type="xs:QName" maxOccurs="unbounded"/>
                           </xs:sequence>
                         </xs:complexType>
                         <xs:unique name="u">
                           <xs:selector xpath="t:k"/>
                           <xs:field xpath="."/>
                         </xs:unique>
                       </xs:element>
                     </xs:schema>"#;
        let run = |xml: &str| match validate(xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let dup = run(r#"<root xmlns="urn:t" xmlns:p="urn:t"><k>x</k><k>p:x</k></root>"#);
        assert!(
            dup.contains("duplicate value"),
            "`x` under the default binding and `p:x` are the same expanded name; got {dup:?}"
        );
        let distinct = run(r#"<root xmlns="urn:t" xmlns:p="urn:other"><k>x</k><k>p:x</k></root>"#);
        assert!(
            distinct.is_empty(),
            "different namespaces are different keys: {distinct}"
        );
    }

    /// An absent attribute field takes the default of *its own* declaration, matched by name.
    #[test]
    fn an_absent_attribute_field_takes_its_own_declarations_default() {
        let body = r#"<xs:element name="root">
                        <xs:complexType>
                          <xs:sequence><xs:element ref="t" maxOccurs="unbounded"/></xs:sequence>
                        </xs:complexType>
                        <xs:unique name="u">
                          <xs:selector xpath="t"/>
                          <xs:field xpath="@k"/>
                        </xs:unique>
                      </xs:element>
                      <xs:element name="t">
                        <xs:complexType>
                          <xs:attribute name="other" type="xs:string" default="X"/>
                          <xs:attribute name="k" type="xs:string" default="K"/>
                        </xs:complexType>
                      </xs:element>"#;
        let dup = errors(body, r#"<root><t k="K"/><t/></root>"#);
        assert!(
            dup.contains("duplicate value"),
            "the absent field defaults to K, colliding with the explicit one; got {dup:?}"
        );
        assert!(
            errors(body, r#"<root><t k="J"/><t/></root>"#).is_empty(),
            "a different explicit value does not collide with the default"
        );
    }

    /// A field that cannot yield exactly one assessed simple value leaves the tuple incomplete, so
    /// it neither counts as a duplicate nor satisfies a key.
    #[test]
    fn an_unusable_field_leaves_the_tuple_incomplete() {
        // Two nodes selected by one field.
        let many = r#"<xs:element name="root">
                        <xs:complexType>
                          <xs:sequence><xs:element name="t" maxOccurs="unbounded">
                            <xs:complexType>
                              <xs:sequence><xs:element name="v" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
                            </xs:complexType>
                          </xs:element></xs:sequence>
                        </xs:complexType>
                        <xs:unique name="u">
                          <xs:selector xpath="t"/>
                          <xs:field xpath="v"/>
                        </xs:unique>
                      </xs:element>"#;
        let e = errors(
            many,
            "<root><t><v>a</v><v>b</v></t><t><v>a</v><v>b</v></t></root>",
        );
        assert!(e.contains("selects more than one node"), "got {e:?}");
        assert!(
            !e.contains("duplicate value"),
            "an incomplete tuple must not be compared for uniqueness; got {e:?}"
        );

        // A complex-typed element selected by a field.
        let complex = r#"<xs:element name="root">
                           <xs:complexType>
                             <xs:sequence><xs:element name="t" maxOccurs="unbounded">
                               <xs:complexType>
                                 <xs:sequence><xs:element name="v">
                                   <xs:complexType><xs:sequence><xs:element name="w" type="xs:string"/></xs:sequence></xs:complexType>
                                 </xs:element></xs:sequence>
                               </xs:complexType>
                             </xs:element></xs:sequence>
                           </xs:complexType>
                           <xs:unique name="u">
                             <xs:selector xpath="t"/>
                             <xs:field xpath="v"/>
                           </xs:unique>
                         </xs:element>"#;
        let e = errors(
            complex,
            "<root><t><v><w>a</w></v></t><t><v><w>a</w></v></t></root>",
        );
        assert!(e.contains("selects a complex-typed element"), "got {e:?}");
        assert!(!e.contains("duplicate value"), "got {e:?}");

        // An attribute admitted by a skip wildcard has no assessed value.
        let skipped = r#"<xs:element name="root">
                           <xs:complexType>
                             <xs:sequence><xs:element name="t" maxOccurs="unbounded">
                               <xs:complexType><xs:anyAttribute processContents="skip"/></xs:complexType>
                             </xs:element></xs:sequence>
                           </xs:complexType>
                           <xs:unique name="u">
                             <xs:selector xpath="t"/>
                             <xs:field xpath="@k"/>
                           </xs:unique>
                         </xs:element>"#;
        let e = errors(skipped, r#"<root><t k="1"/><t k="1"/></root>"#);
        assert!(
            e.contains("selects an unassessed (skip-wildcard) attribute"),
            "got {e:?}"
        );
        assert!(!e.contains("duplicate value"), "got {e:?}");
    }

    /// A constraint whose field or selector cannot be used is abandoned on its own, without
    /// abandoning the constraints declared beside it.
    ///
    /// The schema-representation layer rejects a malformed `selector`/`field` `XPath` before a
    /// compiled schema can reach this code, so the constraints are built directly here.
    #[test]
    fn a_broken_constraint_does_not_abandon_the_others() {
        use crate::dom::ReadOnlyDocument as Document;

        let constraint = |name: &str, selector: &str, fields: &[&str]| IdentityConstraint {
            kind: ConstraintKind::Unique,
            name: name.into(),
            key: name.into(),
            selector: Box::from(selector),
            fields: fields.iter().map(|f| Box::from(*f)).collect(),
            selector_namespaces: Arc::default(),
            field_namespaces: fields.iter().map(|_| Arc::default()).collect(),
            selector_default_ns: None,
            field_default_ns: fields.iter().map(|_| None).collect(),
        };

        let run = |constraints: &[IdentityConstraint]| {
            let doc = Document::parse(StringEventReader::from_str(
                r#"<root><t a="1" b="9"/><t a="1" b="9"/></root>"#,
            ))
            .unwrap();
            let root = doc
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap();
            let schema = Schema::new();
            let mut checker = Checker::new(&schema, &doc);
            checker.check_identity_constraints(
                NodeRef::new(checker.doc, root),
                constraints,
                Path::Root("root"),
            );
            checker.messages().join("; ")
        };

        // A field that will not compile abandons its own constraint, not the one beside it.
        let e = run(&[
            constraint("broken", "t", &["@a", ")("]),
            constraint("sound", "t", &["@b"]),
        ]);
        assert!(e.contains("invalid field XPath in 'broken'"), "got {e:?}");
        assert!(
            e.contains("duplicate value for unique 'sound'"),
            "the constraint beside it must still be evaluated; got {e:?}"
        );
        assert!(
            !e.contains("duplicate value for unique 'broken'"),
            "a constraint with an unusable field must not be scored on its remaining fields; got {e:?}"
        );

        // The same holds for a selector that compiles but does not yield a node-set.
        let malformed = run(&[
            constraint("badsyntax", ")(", &["@a"]),
            constraint("sound", "t", &["@b"]),
        ]);
        assert!(
            malformed.contains("invalid selector XPath in 'badsyntax'"),
            "{malformed}"
        );
        assert!(
            malformed.contains("duplicate value for unique 'sound'"),
            "{malformed}"
        );

        let e = run(&[
            constraint("badsel", "$nope", &["@a"]),
            constraint("sound", "t", &["@b"]),
        ]);
        assert!(e.contains("selector XPath in 'badsel' failed"), "got {e:?}");
        assert!(
            e.contains("duplicate value for unique 'sound'"),
            "the constraint beside it must still be evaluated; got {e:?}"
        );

        // A field whose evaluation fails is reported, leaves the tuple incomplete — so the target
        // is not compared for uniqueness — and does not stop the remaining fields being reported.
        let e = run(&[constraint("fieldfail", "t", &["$nope", "$nix"])]);
        assert!(e.contains("field XPath in 'fieldfail' failed"), "got {e:?}");
        assert!(
            e.contains("nope"),
            "the first failing field is reported; got {e:?}"
        );
        assert!(e.contains("nix"), "and so is the one after it; got {e:?}");
        assert!(
            !e.contains("duplicate value"),
            "a target with no usable field value is not compared; got {e:?}"
        );
    }

    /// A target inside a skip-wildcard subtree contributes no tuple, and skipping it does not stop
    /// the remaining targets from being checked.
    #[test]
    fn a_skipped_subtree_target_is_passed_over_not_stopped_at() {
        let body = r#"<xs:element name="root">
                        <xs:complexType>
                          <xs:sequence>
                            <xs:any processContents="skip" minOccurs="0"/>
                            <xs:element name="t" type="xs:string" maxOccurs="unbounded"/>
                          </xs:sequence>
                        </xs:complexType>
                        <xs:unique name="u">
                          <xs:selector xpath=".//t"/>
                          <xs:field xpath="."/>
                        </xs:unique>
                      </xs:element>"#;
        let e = errors(
            body,
            "<root><skipped><t>x</t></skipped><t>y</t><t>y</t></root>",
        );
        assert!(
            e.contains("duplicate value"),
            "the two assessed `t` siblings collide even though a skipped one came first; got {e:?}"
        );
        assert!(
            errors(
                body,
                "<root><skipped><t>y</t></skipped><t>y</t><t>z</t></root>"
            )
            .is_empty(),
            "a `t` inside the skipped subtree contributes no tuple at all"
        );
    }

    /// The diagnostic names the offending tuple, whether its values came from the instance or from
    /// a declaration's default.
    #[test]
    fn field_types_follow_each_targets_own_declarations() {
        // `a/e` and `b/e` share names but not declarations, so the field types that one target
        // resolves must not leak to the next target.
        let body = r#"<xs:complexType name="DecimalEntry">
                        <xs:sequence><xs:element name="v" type="xs:decimal"/></xs:sequence>
                        <xs:attribute name="k" type="xs:decimal"/>
                      </xs:complexType>
                      <xs:complexType name="StringEntry">
                        <xs:sequence><xs:element name="v" type="xs:string"/></xs:sequence>
                        <xs:attribute name="k" type="xs:string"/>
                      </xs:complexType>
                      <xs:element name="r">
                        <xs:complexType><xs:choice maxOccurs="unbounded">
                          <xs:element name="a"><xs:complexType><xs:sequence>
                            <xs:element name="e" type="DecimalEntry"/>
                          </xs:sequence></xs:complexType></xs:element>
                          <xs:element name="b"><xs:complexType><xs:sequence>
                            <xs:element name="e" type="StringEntry"/>
                          </xs:sequence></xs:complexType></xs:element>
                        </xs:choice></xs:complexType>
                        <xs:unique name="u">
                          <xs:selector xpath="a/e | b/e"/>
                          <xs:field xpath="FIELD"/>
                        </xs:unique>
                      </xs:element>"#;
        for field in ["@k", "v"] {
            let body = body.replace("FIELD", field);
            let entry = |parent: &str, value: &str| {
                format!(r#"<{parent}><e k="{value}"><v>{value}</v></e></{parent}>"#)
            };
            let decimal_twice = format!("<r>{}{}</r>", entry("a", "1"), entry("a", "1.0"));
            assert!(
                errors(&body, &decimal_twice)
                    .contains(r#"duplicate value for unique 'u': ["1.0"]"#),
                "{field}"
            );
            let mixed = format!(
                "<r>{}{}{}</r>",
                entry("a", "1"),
                entry("b", "1.0"),
                entry("b", "1")
            );
            assert_eq!(errors(&body, &mixed), "", "{field}");
        }
    }

    #[test]
    fn the_duplicate_diagnostic_names_the_offending_values() {
        let body = r#"<xs:element name="root">
                        <xs:complexType>
                          <xs:sequence><xs:element ref="t" maxOccurs="unbounded"/></xs:sequence>
                        </xs:complexType>
                        <xs:unique name="u">
                          <xs:selector xpath="t"/>
                          <xs:field xpath="@k"/>
                        </xs:unique>
                      </xs:element>
                      <xs:element name="t">
                        <xs:complexType>
                          <xs:attribute name="k" type="xs:string" default="K"/>
                        </xs:complexType>
                      </xs:element>"#;
        let explicit = errors(body, r#"<root><t k="V"/><t k="V"/></root>"#);
        assert!(
            explicit.contains(r#"["V"]"#),
            "the reported tuple holds the field's value; got {explicit:?}"
        );
        let defaulted = errors(body, r#"<root><t k="K"/><t/></root>"#);
        assert!(
            defaulted.contains(r#"["K"]"#),
            "a defaulted field contributes its value to the reported tuple; got {defaulted:?}"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "exercises every identity-constraint budget and edge helper"
    )]
    fn identity_field_helpers_and_budget_boundaries_cover_all_guards() {
        use crate::dom::ReadOnlyDocument;
        use crate::xsd::validate::model::{
            DerivationSet, ElementDecl, IdentityConstraint, ReferenceId, TypeRef,
        };
        use crate::xsd::validate::parse::compile;

        // split_attribute_field rejects malformed forms.
        for bad in ["@", "@a/b", "@a@b", "/@a", "a/@", "a/@b/c", "a/@b@c"] {
            assert!(split_attribute_field(bad).is_none(), "{bad}");
        }

        // field_type_tag + UniqueIdentityField::comparison_work / cost for Named type tag.
        let mut named_schema = Schema::new();
        let mut list_type = SimpleType::atomic(BuiltIn::String);
        list_type.variety = SimpleVariety::List(Box::new(SimpleRef::Inline(Arc::new(
            SimpleType::atomic(BuiltIn::String),
        ))));
        named_schema
            .simple_types
            .insert("CustomList".into(), Arc::new(list_type));
        named_schema.elements.insert(
            expanded_key(None, "k"),
            ElementDecl {
                name: "k".into(),
                namespace: None,
                type_ref: TypeRef::Named {
                    ns: None,
                    local: "CustomList".into(),
                    linked: ReferenceId::default(),
                },
                nillable: false,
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
            },
        );
        let k_doc = ReadOnlyDocument::parse(StringEventReader::from_str("<k>hello</k>")).unwrap();
        let k_node = k_doc.document_element().unwrap().as_node();
        let checker = Checker::new(&named_schema, &k_doc);
        let named_tag = checker.field_type_tag(k_node);
        assert_eq!(named_tag, IdentityFieldType::Named("CustomList".into()));
        let field = UniqueIdentityField {
            field_type: named_tag,
            value: IdentityFieldValue::Text("hello".into()),
        };
        assert_eq!(field.comparison_work(), 5 + "CustomList".len() + 1);
        assert_eq!(
            field.cost(),
            mem::size_of::<UniqueIdentityField>() + 5 + "CustomList".len()
        );

        // field_type_tag falls back to Untyped when identity_reserve fails.
        checker.validation_work.set(0);
        assert_eq!(checker.field_type_tag(k_node), IdentityFieldType::Untyped);

        // identity_string_value budget guards (descendant charge and text reserve).
        checker.validation_work.set(0);
        assert!(checker.identity_string_value(k_node).is_none());
        let checker = Checker::new(&named_schema, &k_doc);
        checker.validation_work.set(2);
        assert!(checker.identity_string_value(k_node).is_none());

        // selected_field_value untyped reserve failure.
        let checker = Checker::new(&named_schema, &k_doc);
        checker.validation_work.set(0);
        assert!(checker.selected_field_value(k_node, "abc", None).is_none());

        // cached_element_field_type: xsi:type branch and element_key == None branch.
        let xsi_doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><k xsi:type="xs:int">1</k></r>"#,
        ))
        .unwrap();
        let xsi_root = xsi_doc.document_element().unwrap().as_node();
        let xsi_k = xsi_root.child_elements().next().unwrap().as_node();
        let mut cache = FieldTypeCache::new(1);
        let checker = Checker::new(&named_schema, &xsi_doc);
        assert!(matches!(
            checker.cached_element_field_type(0, xsi_k, &mut cache),
            Some(ResolvedType::Simple(st)) if matches!(st.variety, SimpleVariety::Atomic(BuiltIn::Int))
        ));
        // Root element has no grandparent so element_key returns None.
        let _ = checker.cached_element_field_type(0, xsi_root, &mut cache);

        // typed_unique_value QName reserve failure both with and without schema_namespaces.
        let qname_doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:long-namespace-uri-for-budget-testing"/>"#,
        ))
        .unwrap();
        let qname_root = qname_doc.document_element().unwrap().as_node();
        let qname_st = SimpleType::atomic(BuiltIn::QName);
        let mut schema_ns = BTreeMap::new();
        schema_ns.insert(
            CompactString::from("p"),
            CompactString::from("urn:long-namespace-uri-for-budget-testing"),
        );
        let schema_ns = Arc::new(schema_ns);
        for with_schema_ns in [false, true] {
            let mut saw_none = false;
            let mut saw_some = false;
            for limit in 0..=1000 {
                let checker = Checker::new(&named_schema, &qname_doc);
                checker.validation_work.set(limit);
                let _guard = with_schema_ns
                    .then(|| NamespaceContextGuard::new(&checker.schema_namespaces, &schema_ns));
                if checker
                    .typed_unique_value(qname_root, &qname_st, "p:local", 0)
                    .is_some()
                {
                    saw_some = true;
                    break;
                }
                saw_none = true;
            }
            assert!(saw_none && saw_some, "with_schema_ns={with_schema_ns}");
        }

        // empty_field_default local child declaration fallback without assessed_elements.
        let default_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="item">
                         <xs:complexType>
                           <xs:sequence>
                             <xs:element name="k" type="xs:string" default="local_def"/>
                           </xs:sequence>
                           <xs:attribute name="a" type="xs:string" default="attr_default_value"/>
                           <xs:attribute name="x" type="xs:string"/>
                         </xs:complexType>
                       </xs:element>
                     </xs:sequence>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let def_doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r><item x="1"><k/></item></r>"#,
        ))
        .unwrap();
        let def_root = def_doc.document_element().unwrap().as_node();
        let item_node = def_root.child_elements().next().unwrap().as_node();
        let empty_k = item_node.child_elements().next().unwrap().as_node();
        let checker = Checker::new(&default_schema, &def_doc);
        assert_eq!(
            checker.empty_field_default(empty_k).as_deref(),
            Some("local_def")
        );

        // missing_attribute_default: uncompilable owner XPath (line 629) and budget guards.
        let ctx = Context::new();
        assert!(matches!(
            checker.missing_attribute_default(item_node, "a[/@a", &ctx),
            Ok(None)
        ));
        let mut saw_err = false;
        let mut saw_ok = false;
        for limit in 0..=80 {
            let checker = Checker::new(&default_schema, &def_doc);
            checker.validation_work.set(limit);
            match checker.missing_attribute_default(item_node, "@a", &ctx) {
                Err(MissingAttrFailure::XPath(_)) => saw_err = true,
                Ok(Some((dv, _))) => {
                    assert_eq!(&*dv, "attr_default_value");
                    saw_ok = true;
                    break;
                }
                Ok(None) | Err(MissingAttrFailure::MultipleNodes) => {
                    unreachable!("unexpected result at limit {limit}");
                }
            }
        }
        assert!(saw_err && saw_ok);

        // collect_field_tuples: MissingAttrFailure::XPath for both empty and 1-selected paths,
        // both with non-resource XPath failure (undeclared function) and with resource exhaustion.
        for (xpath, raw_field, limit, expect_resource) in [
            ("absent", "unknown()/@a", 10_000, false),
            ("absent", "@a", 1, true),
            ("@x", "@x | unknown()/@a", 10_000, false),
            ("@x", "@x | @a", 1, true),
        ] {
            let mut checker = Checker::new(&default_schema, &def_doc);
            checker.validation_work.set(limit);
            let field_xps = vec![Arc::new(XPath::compile(xpath).unwrap())];
            let field_strs: Vec<Box<str>> = vec![raw_field.into()];
            let field_ctxs = vec![Context::new()];
            let mut tuple = SmallVec::new();
            let mut unique_tuple = Vec::new();
            let mut nsf = NameStepFields::new(SmallVec::new(), SmallVec::new());
            let mut types = FieldTypeCache::new(1);
            let complete = checker.collect_field_tuples(
                item_node,
                &field_xps,
                &field_strs,
                &field_ctxs,
                "u",
                Path::Root("r"),
                &mut tuple,
                &mut unique_tuple,
                true,
                &mut nsf,
                &mut types,
            );
            assert!(!complete, "{raw_field}");
            assert_eq!(checker.resource_failed(), expect_resource, "{raw_field}");
            assert!(
                checker
                    .entries
                    .iter()
                    .any(|e| e.message().contains("field XPath in 'u' failed")),
                "{raw_field}: {:?}",
                checker.entries
            );
        }

        // check_identity_constraints: end-of-scope global_key_sets reserve (line 1285) and
        // keyref reserve + path-segment reserve (lines 1299, 1308).
        let kr_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="item" maxOccurs="unbounded">
                         <xs:complexType><xs:attribute name="id" type="xs:string"/></xs:complexType>
                       </xs:element>
                     </xs:sequence>
                   </xs:complexType>
                   <xs:key name="k"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
                   <xs:keyref name="kr" refer="k"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:keyref>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let keyref_doc =
            ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r><item id="1"/></r>"#))
                .unwrap();
        let kr_root = keyref_doc.document_element().unwrap().as_node();
        let r_decl = kr_schema.element_by(None, "r").unwrap();
        let parent_path = Path::Root("outer");
        let child_path = Path::Child(&parent_path, "r_with_longer_path_segment");
        for constraint_idx in [0usize, 1usize] {
            let constraint: &[IdentityConstraint] =
                slice::from_ref(&r_decl.constraints[constraint_idx]);
            let mut saw_fail = false;
            let mut saw_ok = false;
            for limit in 0..=1500 {
                let mut checker = Checker::new(&kr_schema, &keyref_doc);
                checker.validation_work.set(limit);
                checker.check_identity_constraints(kr_root, constraint, child_path);
                if checker.resource_failed() {
                    saw_fail = true;
                } else {
                    saw_ok = true;
                    if constraint_idx == 0 {
                        assert!(!checker.global_key_sets.is_empty());
                    } else {
                        assert_eq!(checker.pending_keyrefs.len(), 1);
                    }
                    break;
                }
            }
            assert!(saw_fail && saw_ok, "constraint_idx={constraint_idx}");
        }
    }

    #[test]
    fn identity_field_cost_comparison_work_and_budget_reservations_are_exact() {
        use crate::dom::ReadOnlyDocument;

        let f_untyped = UniqueIdentityField {
            field_type: IdentityFieldType::Untyped,
            value: IdentityFieldValue::Text("abc".into()),
        };
        assert_eq!(f_untyped.comparison_work(), 3 + 1 + 1);
        assert_eq!(f_untyped.cost(), mem::size_of::<UniqueIdentityField>() + 3);

        let f_named = UniqueIdentityField {
            field_type: IdentityFieldType::Named("MyType".into()),
            value: IdentityFieldValue::Text("ab".into()),
        };
        assert_eq!(f_named.comparison_work(), 2 + 6 + 1);
        assert_eq!(
            f_named.cost(),
            mem::size_of::<UniqueIdentityField>() + 2 + 6
        );

        let f_atomic = UniqueIdentityField {
            field_type: IdentityFieldType::Atomic("decimal"),
            value: IdentityFieldValue::Text("ab".into()),
        };
        assert_eq!(f_atomic.comparison_work(), 2 + 7 + 1);
        assert_eq!(f_atomic.cost(), mem::size_of::<UniqueIdentityField>() + 2);

        let f_qname = UniqueIdentityField {
            field_type: IdentityFieldType::Untyped,
            value: IdentityFieldValue::QName {
                namespace: "ns".into(),
                local: "x".into(),
            },
        };
        assert_eq!(f_qname.comparison_work(), 3 + 1 + 1);
        assert_eq!(f_qname.cost(), mem::size_of::<UniqueIdentityField>() + 3);

        let f_list = UniqueIdentityField {
            field_type: IdentityFieldType::List,
            value: IdentityFieldValue::List(vec![
                UniqueIdentityField {
                    field_type: IdentityFieldType::Atomic("decimal"),
                    value: IdentityFieldValue::Text("ab".into()),
                },
                UniqueIdentityField {
                    field_type: IdentityFieldType::Untyped,
                    value: IdentityFieldValue::QName {
                        namespace: "ns".into(),
                        local: "x".into(),
                    },
                },
            ]),
        };
        assert_eq!(
            f_list.comparison_work(),
            (f_atomic.comparison_work() + f_qname.comparison_work()) + 1 + 1
        );
        assert_eq!(
            f_list.cost(),
            mem::size_of::<UniqueIdentityField>() + f_atomic.cost() + f_qname.cost()
        );
        let f_empty_list = UniqueIdentityField {
            field_type: IdentityFieldType::List,
            value: IdentityFieldValue::List(Vec::new()),
        };
        assert_eq!(f_empty_list.comparison_work(), 2);
        assert_eq!(f_empty_list.cost(), mem::size_of::<UniqueIdentityField>());

        // identity_reserve returns false on identity_budget exhaustion.
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:ns" a="hello"><c/>abcd</r>"#,
        ))
        .unwrap();
        let mut tight_schema = Schema::new();
        tight_schema.identity_tuple_bytes = 3;
        tight_schema.identity_tuple_entries = 1;
        let checker = Checker::new(&tight_schema, &doc);
        assert!(!checker.identity_reserve(4, 0));
        assert!(checker.resource_failed());
    }

    #[test]
    fn identity_charge_and_index_tuple_respect_resource_failure_and_ilog2_boundaries() {
        use crate::dom::ReadOnlyDocument;

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let f_untyped = UniqueIdentityField::test_atomic("xy");

        // identity_charge immediately returns false without decrementing work once resource_failed() is set.
        let empty_schema = Schema::new();
        let failed_checker = Checker::new(&empty_schema, &doc);
        failed_checker.validation_work.set(100);
        failed_checker
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        assert!(!failed_checker.identity_charge(1));
        assert_eq!(failed_checker.validation_work.get(), 100);

        // identity_index_tuple exact compare + reserve (64 + len * size_of<&UniqueIdentityField>, 1).
        // Test both table_entries = 3 (kills entries -> entries + 1 across ilog2 boundary 3->4)
        // and table_entries = 4 (kills entries -> entries - 1 across ilog2 boundary 4->3).
        let tuple = vec![f_untyped];
        let idx_bytes = mem::size_of::<&UniqueIdentityField>() + 64;
        for table_entries in [3usize, 4] {
            let cmp_cost = super::super::super::identity_budget::comparison_cost(
                tuple[0].comparison_work(),
                table_entries,
            );
            let idx_work = (cmp_cost + idx_bytes + 1) as u64;
            for (bytes, entries, work, expect_ok) in [
                (idx_bytes, 1, idx_work, true),
                (idx_bytes - 1, 1, idx_work, false),
                (idx_bytes, 0, idx_work, false),
                (idx_bytes, 1, idx_work - 1, false),
                (idx_bytes, 1, (cmp_cost - 1) as u64, false),
            ] {
                let mut s = Schema::new();
                s.identity_tuple_bytes = bytes;
                s.identity_tuple_entries = entries;
                let c = Checker::new(&s, &doc);
                c.validation_work.set(work);
                assert_eq!(
                    c.identity_index_tuple(&tuple, table_entries),
                    expect_ok,
                    "table_entries={table_entries} bytes={bytes} entries={entries} work={work}"
                );
                if expect_ok {
                    assert_eq!(c.validation_work.get(), 0);
                }
            }
        }
    }

    #[test]
    fn identity_string_value_and_field_type_tag_budgets_are_exact() {
        use crate::dom::ReadOnlyDocument;
        use crate::xsd::validate::parse::compile;

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:ns" a="hello"><c/>abcd</r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let attr = root
            .attribute_nodes()
            .find(|n| n.local_name() == Some("a"))
            .unwrap();

        // identity_string_value: Element, Document, and Attribute exact budgets.
        for (node, bytes, expected_work, expected_text) in [
            (root, 4usize, 6u64, "abcd"), // 2 descendants (<c/>, text) + 4 text bytes
            (doc.root().as_node(), 4usize, 7u64, "abcd"), // 3 descendants (<r>, <c/>, text) + 4
            (attr, 5usize, 5u64, "hello"),
        ] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = 0;
            let c = Checker::new(&s, &doc);
            c.validation_work.set(100);
            assert_eq!(
                c.identity_string_value(node).as_deref(),
                Some(expected_text)
            );
            assert_eq!(100 - c.validation_work.get(), expected_work);
            s.identity_tuple_bytes = bytes - 1;
            let c_fail = Checker::new(&s, &doc);
            assert!(c_fail.identity_string_value(node).is_none());
        }

        // field_type_tag Named fallback reserves (local.len(), 0).
        let mut named_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="NamedCT"><xs:sequence/></xs:complexType>
                 <xs:element name="r" type="NamedCT"/>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        named_schema.identity_tuple_bytes = "NamedCT".len();
        named_schema.identity_tuple_entries = 0;
        let c = Checker::new(&named_schema, &doc);
        c.validation_work.set(100);
        assert_eq!(
            c.field_type_tag(root),
            IdentityFieldType::Named("NamedCT".into())
        );
        assert_eq!(100 - c.validation_work.get(), "NamedCT".len() as u64);
    }

    #[test]
    fn typed_unique_value_and_literal_clone_budgets_are_exact() {
        use crate::dom::ReadOnlyDocument;

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:ns" a="hello"><c/>abcd</r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();

        // typed_unique_value exact reserve: atomic, QName (with & without schema_namespaces), untyped fallback.
        let str_st = SimpleType::atomic(BuiltIn::String);
        let base_bytes = 3 * 4 + 256 + mem::size_of::<UniqueIdentityField>() * 2;
        for (bytes, entries, ok) in [
            (base_bytes, 1, true),
            (base_bytes - 1, 1, false),
            (base_bytes, 0, false),
        ] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = entries;
            let c = Checker::new(&s, &doc);
            c.validation_work.set((bytes + entries) as u64);
            assert_eq!(c.typed_unique_value(root, &str_st, "abc", 0).is_some(), ok);
        }

        let qname_st = SimpleType::atomic(BuiltIn::QName);
        let qn_raw = "p:loc";
        let qn_base = qn_raw.len() * 4 + 256 + mem::size_of::<UniqueIdentityField>() * 2;
        let ns_map: crate::xpath::SharedNamespaces =
            Arc::new([(CompactString::from("p"), CompactString::from("urn:ns"))].into());
        // With schema_namespaces: reserves namespace.len() + local.len() ("urn:ns" + "loc" = 9, 0 entries).
        let qn_with_ns_bytes = qn_base + "urn:ns".len() + "loc".len();
        for (bytes, ok) in [(qn_with_ns_bytes, true), (qn_with_ns_bytes - 1, false)] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = 1;
            let c = Checker::new(&s, &doc);
            let _guard = NamespaceContextGuard::new(&c.schema_namespaces, &ns_map);
            assert_eq!(
                c.typed_unique_value(root, &qname_st, qn_raw, 0).is_some(),
                ok
            );
        }
        // Without schema_namespaces: reserves namespace.len() + normalized.len() ("urn:ns" + "p:loc" = 11, 0 entries).
        let qn_no_ns_bytes = qn_base + "urn:ns".len() + qn_raw.len();
        for (bytes, ok) in [(qn_no_ns_bytes, true), (qn_no_ns_bytes - 1, false)] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = 1;
            let c = Checker::new(&s, &doc);
            assert_eq!(
                c.typed_unique_value(root, &qname_st, qn_raw, 0).is_some(),
                ok
            );
        }
        // Unprefixed QName with no default namespace binding reserves "" + "loc" (not "xyzzy" + "loc").
        let qn_unprefixed = "loc";
        let qn_unprefixed_bytes = qn_unprefixed.len() * 4
            + 256
            + mem::size_of::<UniqueIdentityField>() * 2
            + qn_unprefixed.len();
        for (bytes, ok) in [
            (qn_unprefixed_bytes, true),
            (qn_unprefixed_bytes - 1, false),
        ] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = 1;
            let c = Checker::new(&s, &doc);
            assert_eq!(
                c.typed_unique_value(root, &qname_st, qn_unprefixed, 0)
                    .is_some(),
                ok
            );
        }

        // unique_field_value untyped fallback: reserves (s.len() + size_of::<UniqueIdentityField>(), 1).
        let untyped_bytes = 5 + mem::size_of::<UniqueIdentityField>();
        for (bytes, entries, ok) in [
            (untyped_bytes, 1, true),
            (untyped_bytes - 1, 1, false),
            (untyped_bytes, 0, false),
        ] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = bytes;
            s.identity_tuple_entries = entries;
            let c = Checker::new(&s, &doc);
            assert_eq!(c.selected_field_value(root, "hello", None).is_some(), ok);
        }

        // identity_clone_literal: reserves (value.len(), 1).
        let ev: EnumerationValue = "val".into();
        for (entries, ok) in [(1, true), (0, false)] {
            let mut s = Schema::new();
            s.identity_tuple_bytes = 3;
            s.identity_tuple_entries = entries;
            let c = Checker::new(&s, &doc);
            assert_eq!(c.identity_clone_literal(Some(&ev)).is_some(), ok);
        }
    }

    fn owner_default_fixture() -> (Schema, crate::dom::ReadOnlyDocument) {
        use crate::dom::ReadOnlyDocument;
        use crate::xsd::validate::parse::compile;

        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:complexType name="Base">
                   <xs:sequence><xs:element name="v" type="xs:string" minOccurs="0"/></xs:sequence>
                   <xs:attribute name="a" type="xs:int" default="1"/>
                 </xs:complexType>
                 <xs:complexType name="Sub">
                   <xs:complexContent>
                     <xs:extension base="Base">
                       <xs:attribute name="b" type="xs:string" default="sub"/>
                     </xs:extension>
                   </xs:complexContent>
                 </xs:complexType>
                 <xs:element name="g">
                   <xs:complexType><xs:attribute name="b" type="xs:string" default="glob"/></xs:complexType>
                 </xs:element>
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="e" type="Base" maxOccurs="unbounded"/>
                       <xs:element name="simple" type="xs:string" minOccurs="0"/>
                       <xs:element name="nodef" minOccurs="0">
                         <xs:complexType><xs:attribute name="k" type="xs:string"/></xs:complexType>
                       </xs:element>
                       <xs:element name="withdef" minOccurs="0">
                         <xs:complexType><xs:attribute name="k" type="xs:string" default="dk"/></xs:complexType>
                       </xs:element>
                     </xs:sequence>
                     <xs:attribute name="a" type="xs:int" default="9"/>
                     <xs:attribute name="g" type="xs:string"/>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:ns="urn:o" g="1" ns:a="5"><e/><e xsi:type="Sub"><v/>txt</e><simple>s</simple><nodef/><withdef/></r>"#,
        ))
        .unwrap();
        (schema, doc)
    }

    #[test]
    fn owner_element_key_and_split_attribute_field_are_exact() {
        assert_eq!(split_attribute_field("attribute::x"), Some((None, "x")));
        assert_eq!(split_attribute_field("foo"), None);
        assert_eq!(split_attribute_field("@a@b"), None);
        assert_eq!(split_attribute_field("@x"), Some((None, "x")));
        assert_eq!(split_attribute_field("./@x"), Some((None, "x")));
        assert_eq!(split_attribute_field("./  ./@x"), Some((None, "x")));
        assert_eq!(
            split_attribute_field("child/attribute::x"),
            Some((Some("child"), "x"))
        );
        assert_eq!(split_attribute_field("child"), None);
        assert_eq!(split_attribute_field("child/@a@b"), None);
        assert_eq!(split_attribute_field("child/attribute::a@b"), None);

        let (schema, doc) = owner_default_fixture();
        let root = doc.document_element().unwrap().as_node();
        let children: Vec<_> = root
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        let e0 = children[0];
        let e1 = children[1];
        let v_under_e1 = e1.child_elements().next().unwrap().as_node();
        let text_under_e1 = e1.children().find(|n| n.kind() == NodeKind::Text).unwrap();

        let checker = Checker::new(&schema, &doc);
        let mut cache = FieldTypeCache::new(1);
        let r0 = checker.owner_field_type(e0, &mut cache).unwrap();
        let r1 = checker.owner_field_type(e1, &mut cache).unwrap();
        assert!(
            matches!(r0, ResolvedType::Complex(ct) if Arc::ptr_eq(&ct, &schema.complex_types["Base"]))
        );
        assert!(
            matches!(r1, ResolvedType::Complex(ct) if Arc::ptr_eq(&ct, &schema.complex_types["Sub"]))
        );
        // Parent carries xsi:type -> element_key must return None.
        assert!(checker.element_key(v_under_e1).is_none());
        // Text node has no raw_expanded_name -> resolve_field_element_type_uncached returns None.
        assert!(
            checker
                .resolve_field_element_type_uncached(text_under_e1)
                .is_none()
        );
    }

    #[test]
    fn missing_attribute_default_work_and_filtering_branches_are_exact() {
        let (schema, doc) = owner_default_fixture();
        let root = doc.document_element().unwrap().as_node();
        let children: Vec<_> = root
            .child_elements()
            .map(crate::dom::ElementRef::as_node)
            .collect();
        let checker = Checker::new(&schema, &doc);
        let ctx = Context::default();
        // Exact work charge for missing_attribute_default("@a"):
        // branch ("@a".len() + 1 = 3) + ct.attributes (2 + 1 = 3) + clone ("9".len() + 1 = 2) = 8.
        for (work, expect_ok) in [(8u64, true), (2, false), (5, false)] {
            let c = Checker::new(&schema, &doc);
            c.validation_work.set(work);
            let res = c.missing_attribute_default(root, "@a", &ctx);
            if expect_ok {
                assert_eq!(res.ok().flatten().unwrap().0.lexical, "9");
                assert_eq!(c.validation_work.get(), 0);
            } else {
                assert!(matches!(res, Err(MissingAttrFailure::XPath(_))));
            }
        }
        // Namespaced ns:a="5" on root does NOT suppress unqualified @a default "9".
        assert_eq!(
            checker
                .missing_attribute_default(root, "child|@a", &ctx)
                .ok()
                .flatten()
                .unwrap()
                .0
                .lexical,
            "9"
        );
        assert_eq!(
            checker
                .missing_attribute_default(root, "[[[/@a|@a", &ctx)
                .ok()
                .flatten()
                .unwrap()
                .0
                .lexical,
            "9"
        );
        // Attribute owner `self::r/@g` selects Attribute node `g="1"` (matching global element `<g>`),
        // which must be filtered out as non-Element rather than resolving `<g>`'s default `@b="glob"`.
        assert_eq!(
            split_attribute_field("self::r/@g/@b"),
            Some((Some("self::r/@g"), "b"))
        );
        assert!(
            checker
                .missing_attribute_default(root, "self::r/@g/@b", &ctx)
                .ok()
                .flatten()
                .is_none()
        );
        // `*/@k`: skips simple-typed `<simple>` (continue) and no-default `<nodef>` (continue), finds `<withdef>`.
        assert_eq!(
            checker
                .missing_attribute_default(root, "*/@k", &ctx)
                .ok()
                .flatten()
                .unwrap()
                .0
                .lexical,
            "dk"
        );
        // Skipped subtree filters out `<withdef>`.
        let mut skipped_checker = Checker::new(&schema, &doc);
        skipped_checker
            .skipped_subtrees
            .insert(children[4].handle());
        assert!(
            skipped_checker
                .missing_attribute_default(root, "withdef/@k", &ctx)
                .ok()
                .flatten()
                .is_none()
        );
    }

    fn collect_field_fixture() -> Schema {
        crate::xsd::validate::parse::compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r">
                   <xs:complexType>
                     <xs:sequence>
                       <xs:element name="c" minOccurs="0" maxOccurs="unbounded">
                         <xs:complexType><xs:attribute name="a" type="xs:string" default="def"/></xs:complexType>
                       </xs:element>
                       <xs:element name="valid" type="xs:string" minOccurs="0"/>
                       <xs:element name="x" type="xs:string" minOccurs="0"/>
                     </xs:sequence>
                     <xs:attribute name="x" type="xs:string" default="dx"/>
                   </xs:complexType>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap()
    }

    #[test]
    fn collect_field_tuples_work_and_empty_selection_paths_are_exact() {
        use crate::dom::ReadOnlyDocument;

        let schema = collect_field_fixture();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r x="v"><c a="1"/><c/><valid>ok</valid><x>val</x></r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let ctx = Context::default();

        // Zero validation_work fails immediately at field-loop identity_charge(1).
        let mut c = Checker::new(&schema, &doc);
        c.validation_work.set(0);
        assert_eq!(
            latest_collect(&mut c, root, &["@x"], slice::from_ref(&ctx)),
            (false, 0, 0)
        );
        assert!(c.resource_failed());

        // Simple `@x` and `x` fields must charge exactly identity_charge(1) + string_value + typed_unique_value,
        // NOT enter missing_attribute_default (kills "/@"->"", "/attribute::"->"", '|'->'x').
        let attr_x_work = 1u64
            + "v".len() as u64
            + ("v".len() * 4 + 256 + mem::size_of::<UniqueIdentityField>() * 2 + 1) as u64;
        let mut c = Checker::new(&schema, &doc);
        c.validation_work.set(attr_x_work);
        assert_eq!(
            latest_collect(&mut c, root, &["@x"], slice::from_ref(&ctx)),
            (true, 0, 1)
        );
        assert_eq!(c.validation_work.get(), 0);

        let elem_x_work = 1u64
            + (1 + "val".len()) as u64
            + (3 * 4 + 256 + mem::size_of::<UniqueIdentityField>() * 2 + 1) as u64;
        let mut c = Checker::new(&schema, &doc);
        c.validation_work.set(elem_x_work);
        assert_eq!(
            latest_collect(&mut c, root, &["x"], slice::from_ref(&ctx)),
            (true, 0, 1)
        );
        assert_eq!(c.validation_work.get(), 0);

        // Two absent-default `<c/>` targets: empty selection -> MissingAttrFailure::MultipleNodes.
        let doc_empty = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><c/><c/><valid>ok</valid></r>",
        ))
        .unwrap();
        let root_empty = doc_empty.document_element().unwrap().as_node();
        let mut c = Checker::new(&schema, &doc_empty);
        assert_eq!(
            latest_collect(
                &mut c,
                root_empty,
                &["c/@a", "valid"],
                &[ctx.clone(), ctx.clone()]
            ),
            (false, 0, 1)
        );
        assert!(c.entries[0].message().contains("more than one node"));

        // Empty selection -> MissingAttrFailure::XPath: resource failure aborts before field 2.
        let mut c = Checker::new(&schema, &doc_empty);
        c.validation_work.set(1); // enough for identity_charge(1), fails inside missing_attribute_default
        assert_eq!(
            latest_collect(
                &mut c,
                root_empty,
                &["c/@a", "valid"],
                &[ctx.clone(), ctx.clone()]
            ),
            (false, 0, 0)
        );
        assert!(c.resource_failed());

        // Empty selection -> MissingAttrFailure::XPath: non-resource error continues to field 2.
        let mut c = Checker::new(&schema, &doc_empty);
        let exps = [
            c.compiled_xpath("missing").unwrap(),
            c.compiled_xpath("valid").unwrap(),
        ];
        let raw_fields = [Box::from("$undef/@a"), Box::from("valid")];
        let mut tuple = SmallVec::new();
        let mut unique = Vec::new();
        let complete = c.collect_field_tuples(
            root_empty,
            &exps,
            &raw_fields,
            &[ctx.clone(), ctx],
            "u",
            Path::Root("r"),
            &mut tuple,
            &mut unique,
            false,
            &mut NameStepFields::new(SmallVec::new(), SmallVec::new()),
            &mut FieldTypeCache::new(2),
        );
        assert!(!complete);
        assert!(!c.resource_failed());
        assert_eq!(unique.len(), 1);
    }

    #[test]
    fn collect_field_tuples_descendant_attribute_and_budget_paths_are_exact() {
        use crate::dom::ReadOnlyDocument;

        let schema = collect_field_fixture();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r x="v"><c a="1"/><c/><valid>ok</valid><x>val</x></r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let ctx = Context::default();

        // One explicit `@a` + one defaulted `@a` via `c/attribute::a` and `c/@a`:
        let mut c = Checker::new(&schema, &doc);
        assert_eq!(
            latest_collect(
                &mut c,
                root,
                &["c/attribute::a", "valid"],
                &[ctx.clone(), ctx.clone()]
            ),
            (false, 0, 1)
        );
        assert!(c.entries[0].message().contains("more than one node"));

        // Descendant attribute check: resource failure aborts before field 2.
        let mut c = Checker::new(&schema, &doc);
        c.validation_work.set(1);
        assert_eq!(
            latest_collect(
                &mut c,
                root,
                &["c/@a", "valid"],
                &[ctx.clone(), ctx.clone()]
            ),
            (false, 0, 0)
        );
        assert!(c.resource_failed());

        // Descendant attribute check: non-resource XPath failure marks incomplete and continues to field 2.
        let mut c = Checker::new(&schema, &doc);
        let exps = [
            c.compiled_xpath("c/@a").unwrap(),
            c.compiled_xpath("valid").unwrap(),
        ];
        let raw_fields = [Box::from("c/@a | $undef/@b"), Box::from("valid")];
        let mut tuple = SmallVec::new();
        let mut unique = Vec::new();
        let complete = c.collect_field_tuples(
            root,
            &exps,
            &raw_fields,
            &[ctx.clone(), ctx.clone()],
            "u",
            Path::Root("r"),
            &mut tuple,
            &mut unique,
            false,
            &mut NameStepFields::new(SmallVec::new(), SmallVec::new()),
            &mut FieldTypeCache::new(2),
        );
        assert!(!complete);
        assert!(!c.resource_failed());
        assert_eq!(unique.len(), 1);

        // identity_string_value budget failure returns false (kills literal.bool_flip on L1049).
        let mut tiny = schema;
        tiny.identity_tuple_bytes = 0;
        let mut c = Checker::new(&tiny, &doc);
        assert_eq!(latest_collect(&mut c, root, &["@x"], &[ctx]), (false, 0, 0));
        assert!(c.resource_failed());
    }

    #[test]
    fn check_identity_constraints_exact_byte_entry_and_work_budgets() {
        use crate::dom::ReadOnlyDocument;
        use crate::xsd::validate::parse::compile;

        let base_schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                 <xs:element name="r">
                   <xs:complexType><xs:sequence>
                     <xs:element name="item" maxOccurs="unbounded">
                       <xs:complexType><xs:attribute name="id" type="xs:string"/></xs:complexType>
                     </xs:element>
                   </xs:sequence></xs:complexType>
                   <xs:key name="k"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
                   <xs:keyref name="kr" refer="k"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:keyref>
                 </xs:element>
               </xs:schema>"#,
            &|_| None,
        )
        .unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r><item id="ab"/><item id="ab"/></r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let parent_path = Path::Root("outer");
        let child_path = Path::Child(&parent_path, "child_seg");

        let field_size = mem::size_of::<UniqueIdentityField>();
        let diag_size = mem::size_of::<IdentityDiagnosticField>();
        let vec_size = mem::size_of::<Vec<UniqueIdentityField>>();
        let val_len = 2usize; // "ab"
        let typed_val_bytes = val_len * 4 + 256 + field_size * 2;
        let field_cost = field_size + val_len;
        let field_cmp_work = val_len + "string".len() + 1;
        let shared_bytes = 128
            + 2 * 128
            + 2 * (field_size + diag_size)
            + 2 * (val_len + typed_val_bytes)
            + 2 * vec_size;
        let shared_entries = 1 + 2 + 2 * 2 + 2 + 2;

        // Key constraint with 2 duplicate targets (hits L1107, L1158, L1212, L1246, L1266, L1292):
        let key_c = &base_schema.element_by(None, "r").unwrap().constraints[0];
        let key_bytes = shared_bytes + field_cost * 8 + vec_size + (key_c.key.len() + 128);
        let key_entries = shared_entries + 1 + 1 + 1;
        let key_cmp_work = super::super::super::identity_budget::comparison_cost(field_cmp_work, 0)
            + super::super::super::identity_budget::comparison_cost(field_cmp_work, 1);
        let key_work = (key_bytes + key_entries + 2 + key_cmp_work) as u64;

        // KeyRef constraint at Path::Child(&Path::Root("outer"), "child_seg") (hits L1308, L1315, L1317):
        let kr_c = &base_schema.element_by(None, "r").unwrap().constraints[1];
        let ConstraintKind::KeyRef(refer) = &kr_c.kind else {
            unreachable!();
        };
        let kr_bytes = shared_bytes
            + (refer.len() + kr_c.name.len() + 128)
            + ("child_seg".len() + 1)
            + ("outer".len() + 1);
        let kr_entries = shared_entries + 1;
        let kr_cmp_work =
            2 * super::super::super::identity_budget::comparison_cost(field_cmp_work, 0);
        let kr_work = (kr_bytes + kr_entries + 2 + kr_cmp_work) as u64;

        for (idx, exact_bytes, exact_entries, exact_work) in [
            (0usize, key_bytes, key_entries, key_work),
            (1usize, kr_bytes, kr_entries, kr_work),
        ] {
            for (bytes, entries, work, expect_ok) in [
                (exact_bytes, exact_entries, exact_work, true),
                (exact_bytes - 1, exact_entries, exact_work, false),
                (exact_bytes, exact_entries - 1, exact_work, false),
                (exact_bytes, exact_entries, exact_work - 1, false),
            ] {
                let mut s = base_schema.clone();
                s.identity_tuple_bytes = bytes;
                s.identity_tuple_entries = entries;
                let constraint = s.element_by(None, "r").unwrap().constraints[idx].clone();
                let mut c = Checker::new(&s, &doc);
                c.xpath_budget = crate::xpath::MaterializationBudget::default();
                c.validation_work.set(work);
                c.check_identity_constraints(root, slice::from_ref(&constraint), child_path);
                assert_eq!(
                    !c.resource_failed(),
                    expect_ok,
                    "idx={idx} bytes={bytes}/{exact_bytes} entries={entries}/{exact_entries} work={work}/{exact_work}"
                );
                if expect_ok {
                    assert_eq!(c.validation_work.get(), 0, "idx={idx}");
                    if idx == 0 {
                        assert_eq!(c.global_key_sets.len(), 1);
                        assert_eq!(c.entries.len(), 1);
                    } else {
                        assert_eq!(c.pending_keyrefs.len(), 1);
                    }
                }
            }
        }
    }
}
