//! `xsi:type` resolution and derivation-block validation.

use super::super::schema::reference_parts;
use super::*;

fn checked_type_qname(qname: &str) -> Option<(Option<&str>, &str)> {
    let (prefix, local) = match qname.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, qname),
    };
    if BuiltIn::NcName.validate_lexical(local).is_err()
        || prefix.is_some_and(|prefix| BuiltIn::NcName.validate_lexical(prefix).is_err())
    {
        return None;
    }
    Some((prefix, local))
}

fn builtin_name(name: &str, local: &str) -> bool {
    let (ns, name) = reference_parts(name);
    ns == Some(XSD_NS) && name == local
}

impl<'a, N: Navigator + ?Sized> Checker<'a, N> {
    pub(super) fn xsi_type_reference(node: NodeRef<'a, N>, name: &str) -> TypeRef {
        let (prefix, local) = name
            .split_once(':')
            .map_or((None, name), |(prefix, local)| (Some(prefix), local));
        TypeRef::Named {
            ns: node.namespace_for_prefix(prefix).map(Arc::from),
            local: local.into(),
            linked: super::super::model::ReferenceId::default(),
        }
    }

    /// Read the two XSI attributes that alter element assessment in one attribute-axis pass.
    pub(super) fn xsi_controls(node: NodeRef<'a, N>) -> (NilState, Option<Cow<'a, str>>) {
        let mut nil = NilState::Absent;
        let mut xsi_type = None;
        for a in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            if a.namespace_uri() != Some(XSI_NS) {
                continue;
            }
            match a.local_name() {
                Some("nil") => {
                    let raw = a.node_text().unwrap_or_default();
                    nil = match apply_white_space(WhiteSpace::Collapse, raw.as_ref()).as_ref() {
                        "true" | "1" => NilState::True,
                        "false" | "0" => NilState::False,
                        _ => NilState::Invalid,
                    };
                }
                Some("type") => {
                    xsi_type = Some(Self::trim_xsi_type(a.node_text().unwrap_or_default()));
                }
                _ => {}
            }
        }
        (nil, xsi_type)
    }

    fn trim_xsi_type(value: Cow<'a, str>) -> Cow<'a, str> {
        const XML_WS: [char; 4] = [' ', '\t', '\n', '\r'];
        match value {
            Cow::Borrowed(value) => Cow::Borrowed(value.trim_matches(XML_WS)),
            Cow::Owned(mut value) => {
                value.truncate(value.trim_end_matches(XML_WS).len());
                let leading = value.len() - value.trim_start_matches(XML_WS).len();
                value.drain(..leading);
                Cow::Owned(value)
            }
        }
    }

    pub(super) fn xsi_type(node: NodeRef<'a, N>) -> Option<Cow<'a, str>> {
        node.as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            .find_map(|a| {
                (a.namespace_uri() == Some(XSI_NS) && a.local_name() == Some("type"))
                    // xsi:type is a QName (a token type), so collapse surrounding whitespace before it
                    // is resolved (XSTS ElemDecl/typeDef00601m has `xsi:type="\n xsd:boolean \n"`).
                    .then(|| Self::trim_xsi_type(a.node_text().unwrap_or_default()))
            })
    }

    /// Whether a `QName` type reference (as it appears in an instance, e.g. `xsi:type`) resolves to a
    /// type that exists in the namespace the `QName`'s prefix/default binding names.
    pub(super) fn qname_type_in_scope(&self, node: NodeRef<'a, N>, qname: &str) -> bool {
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "type_reference_resolves itself returns true when has_unresolved_types is false, so removing this duplicate admission guard leaves the condition unchanged")]
        self.schema.has_unresolved_types
            && !self
                .schema
                .type_reference_resolves(&Self::xsi_type_reference(node, qname))
        {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        let Some((prefix, local)) = checked_type_qname(qname) else {
            return
                // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
                false;
        };
        if prefix.is_some_and(|prefix| node.namespace_for_prefix(Some(prefix)).is_none()) {
            return
                // #[gamma::skip(return_value.default, tag="equivalent", reason="The default bool is exactly false.")]
                false;
        }
        let ns = node.namespace_for_prefix(prefix);
        if ns == Some(XSD_NS) {
            return !matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
                || matches!(local, "anyType" | "anyAtomicType");
        }
        // Strict namespace-keyed lookup first, so a same-local-name type declared in a *different*
        // namespace is not mistaken for one in the named namespace (XSTS SType/st_targetNS00101m,
        // where `Test` exists in both `ST_targetNS` and `ST_targetNSa`).
        if
        // #[gamma::skip(unary.remove_not, logical.and_to_or, logical.and_remove_left, logical.and_remove_right, cond.always_true, cond.always_false, cond.negate, tag="equivalent", reason="This optional fast lookup is repeated exactly by complex_type_by/simple_type_by below; omitting or performing it early cannot change name resolution.")]
        !(self.schema.complex_types_ns.is_empty() && self.schema.simple_types_ns.is_empty()) {
            let key = ExpandedKey::new(ns, local);
            if
            // #[gamma::skip(cond.always_false, tag="equivalent", reason="The false condition omits only a positive namespace-map fast path. The immediately following complex_type_by/simple_type_by expression repeats those same full namespace/local lookups and returns the same boolean.")]
            // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag="equivalent", reason="The identical namespace-qualified maps are consulted again by complex_type_by/simple_type_by below. Omitting either or both positive fast-path results only repeats that lookup.")]
            self.schema.complex_types_ns.contains_key(key.as_str())
                || self.schema.simple_types_ns.contains_key(key.as_str())
            {
                return true;
            }
        }
        // #[gamma::skip(logical.or_remove_right, tag="equivalent", reason="A simple_type_by namespace hit already returns true in the identical fast lookup above. Its remaining fallback requires both namespace maps empty but a nonempty local simple map; build_simple_types inserts every local simple type together with its namespace entry, so compiled schemas cannot reach that fallback hit.")]
        self.schema.complex_type_by(ns, local).is_some()
            || self.schema.simple_type_by(ns, local).is_some()
    }

    /// The `xsi:type` derivation/block checks for an element whose declared type is *not* a named
    /// type: the implicit `xs:anyType` (no `type`), or an inline `<xs:complexType>`/`<xs:simpleType>`.
    #[cfg(test)]
    pub(super) fn check_xsi_type_against_untyped_or_inline(
        &mut self,
        decl: &ElementDecl,
        xsi_local: &str,
        xsi_name: &str,
        path: Path<'_>,
    ) {
        self.check_xsi_type_against_untyped_or_inline_for_ref(
            decl,
            &decl.type_ref,
            decl.implicit_any_type,
            xsi_local,
            xsi_name,
            path,
        );
    }

    fn check_xsi_type_against_untyped_or_inline_for_ref(
        &mut self,
        decl: &ElementDecl,
        type_ref: &TypeRef,
        implicit_any_type: bool,
        xsi_local: &str,
        xsi_name: &str,
        path: Path<'_>,
    ) {
        // An element with no type of its own has the implicit ur-type xs:anyType. A simple xsi:type
        // derives from xs:anyType by restriction (anyType→anySimpleType→…), so a `block="restriction"`
        // on such an element forbids any simple xsi:type substitution (XSTS Element_w3c/elemT026-029).
        if implicit_any_type {
            if decl.block.blocks(DerivationMethod::Restriction)
                && match self.resolve_local_type(xsi_local) {
                    ResolvedType::Simple(_) => true,
                    // A complex xsi:type whose chain to anyType includes a restriction is blocked too
                    // (XSTS Particles_w3c/particlesIg003).
                    ResolvedType::Complex(_) => {
                        self.complex_chain_to_anytype_has_restriction(xsi_local)
                    }
                }
            {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    "xsi:type substitution by Restriction is blocked on this element",
                );
            }
            return;
        }
        // Per W3C XSD cvc-elt.4.3, no named type can be equal to or validly derived from an
        // anonymous inline `<xs:simpleType>` or `<xs:complexType>` declaration.
        if matches!(self.resolve_type(type_ref), ResolvedType::Complex(_))
            && matches!(self.resolve_local_type(xsi_local), ResolvedType::Simple(_))
        {
            self.err(
                ValidationErrorCategory::Type,
                path,
                &format!(
                    "simple xsi:type {xsi_name:?} is not validly derived from the element's complex type"
                ),
            );
        } else {
            self.err(
                ValidationErrorCategory::Type,
                path,
                &format!(
                    "xsi:type {xsi_name:?} is not validly derived from the element's inline type"
                ),
            );
        }
    }

    /// Check an `xsi:type` override: the named type must be derived from (or equal to) the
    /// element's declared type, must not be abstract, and the derivation method must not be
    /// blocked by the element's `block` (or a base type's `block`).
    #[cfg(test)]
    pub(super) fn check_xsi_type(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        xsi_name: &str,
        path: Path<'_>,
    ) -> ResolvedType {
        self.check_xsi_type_for_ref(
            node,
            decl,
            &decl.type_ref,
            decl.implicit_any_type,
            xsi_name,
            path,
        )
    }

    fn check_xsi_type_fixed_value(
        &mut self,
        node: NodeRef<'a, N>,
        type_ref: &TypeRef,
        xsi_type: &ResolvedType,
        xsi_name: &str,
        path: Path<'_>,
    ) {
        // A type may pin `xsi:type` to a fixed QName value; even though `xsi:type` overrides the
        // type, the instance's `xsi:type` must still equal that fixed value (XSTS Complex/complex005:
        // "fixed value for xsi:type is allowed but ignored, except that the instance must match").
        // The declared type's pin wins over one the `xsi:type` adds. The attribute pass skips the
        // `xsi:type` use, so a mismatch is reported once.
        for ty in [self.resolve_type(type_ref), xsi_type.clone()] {
            let ResolvedType::Complex(ct) = ty else {
                continue;
            };
            let Some(adecl) = ct.attributes.iter().find(|a| is_xsi_type_use(a)) else {
                continue;
            };
            let Some(fixed) = &adecl.fixed else {
                continue;
            };
            let st = self.resolve_attribute_simple(adecl);
            if !self.fixed_value_equal(&st, fixed, xsi_name, Some(node), Some(&fixed.namespaces)) {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    &format!(
                        "xsi:type {xsi_name:?} must equal the declared fixed value {:?}",
                        fixed.lexical
                    ),
                );
            }
            break;
        }
    }

    /// Resolve an `xsi:type` override on `node`, checking derivation against `type_ref` (which may
    /// be a conditional type assignment alternative rather than `decl.type_ref`).
    pub(super) fn check_xsi_type_for_ref(
        &mut self,
        node: NodeRef<'a, N>,
        decl: &ElementDecl,
        type_ref: &TypeRef,
        implicit_any_type: bool,
        xsi_name: &str,
        path: Path<'_>,
    ) -> ResolvedType {
        // The QName must resolve to a type in the namespace it names (the tables are namespace-naive).
        if !self.qname_type_in_scope(node, xsi_name) {
            self.err(
                ValidationErrorCategory::Type,
                path,
                &format!("xsi:type '{xsi_name}' does not resolve to a declared type"),
            );
            return self.resolve_xsi_named_type(node, xsi_name);
        }
        let xsi_type = self.resolve_xsi_named_type(node, xsi_name);
        self.check_xsi_type_fixed_value(node, type_ref, &xsi_type, xsi_name, path);
        let (prefix, local) = xsi_name
            .split_once(':')
            .map_or((None, xsi_name), |(p, l)| (Some(p), l));
        let xsi_local = expanded_key(node.namespace_for_prefix(prefix), local);
        if let ResolvedType::Complex(ct) = &xsi_type
            && ct.is_abstract
        {
            self.err(
                ValidationErrorCategory::Type,
                path,
                &format!("xsi:type '{xsi_name}' is abstract"),
            );
        }
        // The declared type name (only meaningful for a named declared type).
        let TypeRef::Named {
            ns,
            local: declared,
            ..
        } = type_ref
        else {
            self.check_xsi_type_against_untyped_or_inline_for_ref(
                decl,
                type_ref,
                implicit_any_type,
                &xsi_local,
                xsi_name,
                path,
            );
            return if implicit_any_type {
                xsi_type
            } else {
                self.resolve_type(type_ref)
            };
        };
        let declared_local = expanded_key(ns.as_deref(), declared);
        if xsi_local == declared_local {
            return xsi_type;
        }
        // The blocking set governing an xsi:type substitution is the element's {disallowed
        // substitutions} together with the declared type's {prohibited substitutions} (`block`);
        // every derivation step from the xsi:type down to the declared type must avoid it
        // (XSD cvc-elt.4.3 / Type Derivation OK (Complex); XSTS suntest/test002,003).
        let mut blocking = decl.block;
        // `DerivationSet::blocks` answers only for the two derivation methods, and the schema
        // parser already expands `#all` into them, so only those two flags can matter here.
        if let ResolvedType::Complex(ct) = self.resolve_type(type_ref) {
            blocking.extension |= ct.block.extension;
            blocking.restriction |= ct.block.restriction;
        }
        // Every type derives from the ur-types xs:anyType/xs:anySimpleType, so any xsi:type is
        // valid on such a declared type; a simple xsi:type derives by restriction, so honour a
        // block="restriction" (XSTS Additional_w3c/addB028; Element_w3c/elemT026 for implicit
        // anyType).
        if builtin_name(&declared_local, "anyType")
            || builtin_name(&declared_local, "anySimpleType")
        {
            self.check_xsi_ur_type(&declared_local, &xsi_local, blocking, path);
            return xsi_type;
        }
        // Every *atomic* type derives from the atomic ur-type xs:anyAtomicType; a list or union type
        // derives from anySimpleType (not anyAtomicType), and a complex type is not simple at all, so
        // only an atomic xsi:type is valid on an anyAtomicType-declared element (XSTS
        // Simple/simple050.v02: xsi:type="xs:date"). A simple restriction honours block="restriction".
        if builtin_name(&declared_local, "anyAtomicType") {
            self.check_xsi_any_atomic_type(&xsi_local, blocking, path);
            return xsi_type;
        }
        let verdict = self.xsi_derivation_verdict(&xsi_local, &declared_local, blocking);
        if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring an exhausted validation resource budget lets xsi:type validation continue and time out.")]
        self.resource_failed() {
            self.restore_resource_failure();
            return xsi_type;
        }
        match verdict {
            XsiDerivationVerdict::Allowed => {}
            XsiDerivationVerdict::Unrelated => {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    &format!(
                        "xsi:type '{xsi_name}' is not derived from the declared type '{declared}'"
                    ),
                );
            }
            XsiDerivationVerdict::Blocked(method) => {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    &format!("xsi:type substitution by {method:?} is blocked on this element"),
                );
            }
        }
        xsi_type
    }

    fn xsi_derivation_verdict(
        &self,
        derived: &str,
        declared: &str,
        blocking: DerivationSet,
    ) -> XsiDerivationVerdict {
        let flags = usize::from(blocking.extension) | (usize::from(blocking.restriction) << 1);
        if let Some(verdict) = self
            .xsi_derivation_cache
            .borrow()
            .get(derived)
            .and_then(|types| types.get(declared))
            .and_then(|entries| entries[flags])
        {
            return verdict;
        }
        let verdict = match self.derivation_method(derived, declared) {
            None => match self.union_member_kind(derived, declared) {
                Some(true) => XsiDerivationVerdict::Allowed,
                Some(false) => Self::xsi_restriction_verdict(blocking),
                None if self.resource_failed() => return XsiDerivationVerdict::Unrelated,
                None if self.type_derives_from(derived, declared) => {
                    Self::xsi_restriction_verdict(blocking)
                }
                None => XsiDerivationVerdict::Unrelated,
            },
            Some(_) => self
                .chain_blocked_method(derived, declared, blocking)
                .map_or(XsiDerivationVerdict::Allowed, XsiDerivationVerdict::Blocked),
        };
        if self.resource_failed() {
            return verdict;
        }
        if self.xsi_derivation_entries.get() < 1024 {
            self.xsi_derivation_cache
                .borrow_mut()
                .entry(CompactString::from(derived))
                .or_default()
                .entry(CompactString::from(declared))
                .or_insert([None; 4])[flags] = Some(verdict);
            self.xsi_derivation_entries
                .set(self.xsi_derivation_entries.get() + 1);
        }
        verdict
    }

    fn xsi_restriction_verdict(blocking: DerivationSet) -> XsiDerivationVerdict {
        if blocking.blocks(DerivationMethod::Restriction) {
            XsiDerivationVerdict::Blocked(DerivationMethod::Restriction)
        } else {
            XsiDerivationVerdict::Allowed
        }
    }

    /// Validate an `xsi:type` against an element whose declared type is an ur-type
    /// (`xs:anyType`/`xs:anySimpleType`). Every type derives from the ur-types, so any `xsi:type` is
    /// valid, except: `xsi:type="xs:anyType"` on an `anySimpleType`-declared element (anyType is
    /// anySimpleType's *super*-type, XSTS `SimpleType_w3c/stZ056`); and a `block="restriction"`
    /// forbids a simple `xsi:type`, or a complex one whose chain to anyType includes a restriction
    /// (XSTS `Additional_w3c/addB028`, `Particles_w3c/particlesIg003`).
    fn check_xsi_ur_type(
        &mut self,
        declared_local: &str,
        xsi_local: &str,
        blocking: DerivationSet,
        path: Path<'_>,
    ) {
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The sole caller passes only declared anyType or anySimpleType and has already returned for equal derived/declared keys; consequently xsi anyType reaches this helper only when the declaration is anySimpleType")]
        builtin_name(declared_local, "anySimpleType") && builtin_name(xsi_local, "anyType") {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "xsi:type 'anyType' is not validly derived from anySimpleType",
            );
            return;
        }
        if blocking.blocks(DerivationMethod::Restriction)
            && match self.resolve_local_type(xsi_local) {
                ResolvedType::Simple(_) => true,
                ResolvedType::Complex(_) => {
                    self.complex_chain_to_anytype_has_restriction(xsi_local)
                }
            }
        {
            self.err(
                ValidationErrorCategory::Type,
                path,
                "xsi:type substitution by Restriction is blocked on this element",
            );
        }
    }

    /// Validate an `xsi:type` against an element declared as `xs:anyAtomicType`: only an atomic type
    /// derives from the atomic ur-type (a list/union derives from anySimpleType, a complex type is
    /// not simple at all), and a simple restriction honours `block="restriction"` (XSTS
    /// `saxonData/Simple/simple050.v02`).
    fn check_xsi_any_atomic_type(
        &mut self,
        xsi_local: &str,
        blocking: DerivationSet,
        path: Path<'_>,
    ) {
        if matches!(
            self.resolve_local_type(xsi_local),
            ResolvedType::Simple(st) if matches!(st.variety, SimpleVariety::Atomic(_))
        ) {
            if blocking.blocks(DerivationMethod::Restriction) {
                self.err(
                    ValidationErrorCategory::Type,
                    path,
                    "xsi:type substitution by Restriction is blocked on this element",
                );
            }
        } else {
            self.err(
                ValidationErrorCategory::Type,
                path,
                &format!(
                    "xsi:type '{xsi_local}' is not derived from the declared type 'anyAtomicType'"
                ),
            );
        }
    }

    /// Whether `xsi_local` relates to the declared union type `declared_local`: `Some(true)` if it
    /// is a direct member, `Some(false)` if it is a restriction of a member, `None` otherwise.
    pub(super) fn union_member_kind(&self, xsi_local: &str, declared_local: &str) -> Option<bool> {
        let ResolvedType::Simple(st) = self.resolve_local_type(declared_local) else {
            return None;
        };
        self.union_admits_xsi_type(xsi_local, &st, 0)
    }

    /// Whether `xsi_local` is a member of the union simple type `st`, searching nested member unions
    /// transitively: `Some(true)` when it names a member (possibly nested inside a member union),
    /// `Some(false)` when it is a *restriction* of a member, and `None` when `st` is not a plain
    /// union or `xsi_local` is unrelated (XSTS `ibmData/S3_16_2/s3_16_2v07` names a member of a nested
    /// union via xsi:type).
    pub(super) fn union_admits_xsi_type(
        &self,
        xsi_local: &str,
        st: &SimpleType,
        depth: u32,
    ) -> Option<bool> {
        let mut memo = AddressMap::default();
        self.union_admits_xsi_type_memo(xsi_local, st, depth, &mut memo)
    }

    fn union_admits_xsi_type_memo(
        &self,
        xsi_local: &str,
        st: &SimpleType,
        depth: u32,
        memo: &mut AddressMap<usize, (u32, Option<bool>)>,
    ) -> Option<bool> {
        let SimpleVariety::Union(members) = &st.variety else {
            return None;
        };
        // Only a *plain* union (no further restricting facets, including XSD 1.1 assertions)
        // admits its member as an xsi:type; a union restricted by an enumeration, pattern, or
        // assertion is a distinct case (bug 5784, SimpleType_w3c/stZ073b), left to the ordinary
        // derivation check so xsi:type cannot drop restricting facets.
        let depth_or_enum = depth > 32 || !st.facets.enumeration.is_empty();
        // #[gamma::skip(logical.or_remove_left, logical.or_remove_right, tag = "timeout", reason = "Dropping the union depth/enumeration guard or pattern guard timed out during mutation testing.")]
        let restricted_or_deep = depth_or_enum || !st.facets.patterns.is_empty();
        if restricted_or_deep || !st.facets.assertions.is_empty() {
            return None;
        }
        let key = ptr::from_ref(st) as usize;
        if let Some(&(cached_depth, cached)) = memo.get(&key)
            && (cached.is_some() || cached_depth <= depth)
        {
            return cached;
        }
        let mut derived = false;
        for m in members {
            if !self.charge_validation_work(1) {
                return None;
            }
            let SimpleRef::Named(n) = m else { continue };
            let ml = n.as_str();
            if ml == xsi_local {
                memo.insert(key, (depth, Some(true)));
                return Some(true);
            }
            // A member that is itself a union is searched recursively so a nested member also counts
            // as a member of the outer union.
            if let ResolvedType::Simple(member_st) = self.resolve_local_type(ml) {
                if let Some(member_kind) =
                    self.union_admits_xsi_type_memo(xsi_local, &member_st, depth + 1, memo)
                {
                    if member_kind {
                        memo.insert(key, (depth, Some(true)));
                        return Some(true);
                    }
                    derived = true;
                }
                if self.resource_failed() {
                    return None;
                }
            }
            if self.type_derives_from(xsi_local, ml) {
                derived = true;
            }
        }
        let result = derived.then_some(false);
        memo.insert(key, (depth, result));
        result
    }

    /// Walk the complex derivation chain from `derived` to `base`; return the first derivation
    /// method that the `blocking` set forbids, or `None` if every step is allowed.
    /// Whether a **complex** `xsi:type`'s derivation chain up to the ur-type `xs:anyType` contains a
    /// restriction step — including the implicit restriction of `anyType` at a type with no explicit
    /// derivation. Such a type is blocked by `block="restriction"` on an `anyType`-declared element
    /// (XSD Type Derivation OK; XSTS `Particles_w3c/particlesIg003`, where `ext` extends a `base`
    /// that itself restricts `anyType`).
    pub(super) fn complex_chain_to_anytype_has_restriction(&self, xsi_local: &str) -> bool {
        let mut current = xsi_local;
        for _ in
            // #[gamma::skip(literal.int_increment, range.exclusive_to_inclusive, tag = "equivalent", reason = "The bound is one larger than the number of stored complex types: n visits suffice for every productive acyclic chain; changing the spare iteration only adds/removes a terminal failed lookup, or repeats a cycle, without changing the result or charging validation work")]
            0..self.schema.complex_derivation_walk_limit()
        {
            let (ns, local) = reference_parts(current);
            let Some(ct) = self.schema.complex_type_by(ns, local) else {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                false;
            };
            match ct.derivation.as_ref() {
                // No explicit complex/simpleContent derivation: an implicit restriction of anyType.
                None => return true,
                Some(d) if d.method == DerivationMethod::Restriction => return true,
                Some(d) => {
                    let base_local = d.base.as_str();
                    if builtin_name(base_local, "anyType") {
                        return
                        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                        false;
                    }
                    current = base_local;
                }
            }
        }
        false
    }

    pub(super) fn chain_blocked_method(
        &self,
        derived: &str,
        base: &str,
        blocking: DerivationSet,
    ) -> Option<DerivationMethod> {
        let mut current = derived;
        for _ in
            // #[gamma::skip(literal.int_increment, range.exclusive_to_inclusive, tag = "equivalent", reason = "At most one productive visit per stored complex type is needed before finding the base/block or missing metadata; n rather than n+1 visits still suffice, and an extra visit only repeats an unsuccessful cycle or failed lookup without charging validation work")]
            0..self.schema.complex_derivation_walk_limit()
        {
            let (ns, local) = reference_parts(current);
            let ct = self.schema.complex_type_by(ns, local)?;
            let d = ct.derivation.as_ref()?;
            if blocking.blocks(d.method) {
                return Some(d.method);
            }
            let base_local = d.base.as_str();
            if reference_parts(base_local) == reference_parts(base) {
                return None;
            }
            current = base_local;
        }
        None
    }

    /// Whether `derived` is (transitively) a simple-type restriction of `base`, using the schema's
    /// `simple_type_bases` map. Complex derivation is handled separately by `derivation_method`.
    pub(super) fn type_derives_from(&self, derived: &str, base: &str) -> bool {
        // Built-in derivation (e.g. xs:integer restricts xs:decimal), including when a user
        // restriction chain reaches a built-in that derives from the base built-in. A name is a
        // genuine built-in only if it round-trips through `BuiltIn::resolve`/`xsd_name` (an unknown
        // user type resolves to the `String` fallback, which must not be treated as a base).
        let is_builtin = |name: &str| {
            let (ns, local) = reference_parts(name);
            ns == Some(XSD_NS) && BuiltIn::resolve(local).xsd_name() == local
        };
        let base_bi = BuiltIn::resolve(reference_parts(base).1);
        let base_is_builtin = is_builtin(base);
        let builtin_ok = |name: &str| {
            base_is_builtin
                && is_builtin(name)
                && builtin_derives_from(BuiltIn::resolve(reference_parts(name).1), base_bi)
        };
        if builtin_ok(derived) {
            return true;
        }
        let mut current = derived;
        for _ in
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A successful acyclic walk needs at most one step per stored base edge; the removed extra iteration only repeats an unsuccessful cycle or encounters an absent edge")]
            0..=self.schema.simple_type_bases.len()
        {
            let Some(next) = self.schema.simple_type_bases.get(current) else {
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                return false;
            };
            if next == base || builtin_ok(next) {
                return true;
            }
            current = next;
        }
        false
    }

    /// Walk the derivation chain from `derived` toward `base`; return the (outermost) derivation
    /// method used if `derived` is derived from `base`, else `None`.
    pub(super) fn derivation_method(&self, derived: &str, base: &str) -> Option<DerivationMethod> {
        let mut current = derived;
        let mut first_method = None;
        for _ in
            // #[gamma::skip(literal.int_increment, range.exclusive_to_inclusive, tag = "equivalent", reason = "n stored complex types bound all productive visits before the base or absent metadata; n, n+1 and n+2 iterations differ only in terminal failed lookups or unsuccessful cycle repetitions, never the first derivation method or validation charges")]
            0..self.schema.complex_derivation_walk_limit()
        {
            let (ns, local) = reference_parts(current);
            let ct = self.schema.complex_type_by(ns, local)?;
            let d = ct.derivation.as_ref()?;
            let base_local = d.base.as_str();
            first_method.get_or_insert(d.method);
            if reference_parts(base_local) == reference_parts(base) {
                return first_method;
            }
            current = base_local;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::err_expect,
        reason = "QName pin failures inspect the complete error diagnostic"
    )]
    use super::*;
    use crate::xsd::validate::validate_for_test as validate;

    #[test]
    fn campaign_xsi_type_rejects_an_extra_colon_before_builtin_resolution() {
        let schema = Schema::new();
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                r#"<r xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            ),
        )
        .expect("document");
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let checker = Checker::new(&schema, &doc);
        assert!(checker.qname_type_in_scope(root, "xs:string"));
        assert!(!checker.qname_type_in_scope(root, "xs:xs:string"));
    }

    #[test]
    fn zero_dec11_xsi_type_qname_scanner_validates_prefix_before_namespace_resolution() {
        for invalid in [
            ":string",
            "1prefix:string",
            "-prefix:string",
            "prefix:",
            "prefix:a:b",
        ] {
            assert!(checked_type_qname(invalid).is_none(), "{invalid:?}");
        }
        assert_eq!(
            checked_type_qname("xs:string"),
            Some((Some("xs"), "string"))
        );
        assert_eq!(checked_type_qname("string"), Some((None, "string")));
        assert_eq!(checked_type_qname("é:_value"), Some((Some("é"), "_value")));
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test document fixture")]
    fn campaign_xsi_type_ignores_same_local_attributes_in_other_namespaces() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:other="urn:other" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" type="plain" other:type="foreign" xsi:type="  xs:string  "/>"#,
        )).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        assert_eq!(Checker::xsi_type(root).as_deref(), Some("xs:string"));
    }

    #[test]
    fn campaign_owned_xsi_type_trims_asymmetric_surrounding_whitespace() {
        use crate::dom::ReadOnlyDocument;

        for value in ["   xs:string\n", "xs:string   ", "\txs:string"] {
            assert_eq!(
                Checker::<ReadOnlyDocument>::trim_xsi_type(Cow::Owned(value.into())),
                "xs:string"
            );
            assert_eq!(
                Checker::<ReadOnlyDocument>::trim_xsi_type(Cow::Borrowed(value)),
                "xs:string"
            );
        }
    }

    #[test]
    fn campaign_builtin_ur_type_names_do_not_admit_unrelated_user_types() {
        for name in ["anyType", "anySimpleType", "anyAtomicType"] {
            let source = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:p="urn:types" targetNamespace="urn:types"><xs:complexType name="{name}"/><xs:element name="r" type="p:{name}"/></xs:schema>"#
            );
            let xml = r#"<p:r xmlns:p="urn:types" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="xs:string">text</p:r>"#;
            let error = validate(&source, xml, |_| None)
                .err()
                .expect("a builtin simple type does not derive from a user complex type");
            assert!(error.to_string().contains("not derived"), "{error}");
        }
    }

    #[test]
    fn campaign_inline_complex_mismatch_reports_derivation_not_implicit_ur_blocking() {
        let source = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:element name="r" block="restriction"><xs:complexType/></xs:element></xs:schema>"#
        );
        let xml = r#"<r xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="xs:string">text</r>"#;
        let error = validate(&source, xml, |_| None)
            .err()
            .expect("a simple type cannot derive from the inline complex type");
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("simple xsi:type"), "{diagnostic}");
        assert!(
            !diagnostic.contains("Restriction is blocked"),
            "{diagnostic}"
        );
    }

    #[test]
    fn campaign_anonymous_substitution_walk_accepts_a_base_without_explicit_derivation() {
        let source = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}">
                <xs:complexType name="Base"/>
                <xs:element name="head" type="xs:anyType" abstract="true"/>
                <xs:element name="member" substitutionGroup="head">
                    <xs:complexType><xs:complexContent><xs:extension base="Base"/></xs:complexContent></xs:complexType>
                </xs:element>
                <xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="head"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#
        );
        validate(&source, "<root><member/></root>", |_| None)
            .expect("the anonymous member extends Base, which implicitly restricts anyType");
    }

    #[test]
    fn campaign_builtin_any_type_stops_before_imported_schema_namespace_metadata() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let imported = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="{XSD_NS}"><xs:complexType name="anyType"/></xs:schema>"#
        );
        let source = format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}">
                <xs:import namespace="{XSD_NS}" schemaLocation="schema-types.xsd"/>
                <xs:complexType name="Derived"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType>
                <xs:element name="r" type="xs:anyType" block="restriction"/></xs:schema>"#
        );
        let xml =
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Derived"/>"#;
        let compiled = crate::xsd::validate::parse::compile(&source, &|location| {
            (location == "schema-types.xsd").then(|| imported.clone())
        })
        .expect("schema namespace metadata can be imported");
        let imported_base = compiled
            .complex_type_by(Some(XSD_NS), "anyType")
            .expect("the imported base declaration is present");
        assert!(imported_base.derivation.is_none());
        validate(&source, xml, |location| {
            (location == "schema-types.xsd").then(|| {
                ReadOnlyDocument::parse(StringEventReader::from_str(&imported))
                    .expect("imported schema document")
            })
        })
        .expect("an explicit extension of the builtin anyType does not introduce restriction");
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test fixture and cache assertions")]
    fn campaign_xsi_cache_separates_block_flags_and_stops_at_its_entry_limit() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut schema = Schema::new();
        let declared = expanded_key(Some(XSD_NS), "string");
        for index in 0..257 {
            let derived = expanded_key(None, &format!("T{index}"));
            schema.simple_types_ns.insert(
                derived.clone(),
                Arc::new(SimpleType::atomic(BuiltIn::String)),
            );
            schema.simple_type_bases.insert(derived, declared.clone());
        }
        let checker = Checker::new(&schema, &doc);
        for index in 0..256 {
            let derived = expanded_key(None, &format!("T{index}"));
            for flags in 0..4 {
                let blocking = DerivationSet {
                    extension: flags & 1 != 0,
                    restriction: flags & 2 != 0,
                    ..DerivationSet::default()
                };
                let verdict = checker.xsi_derivation_verdict(&derived, &declared, blocking);
                assert!(matches!(
                    (verdict, blocking.restriction),
                    (XsiDerivationVerdict::Allowed, false)
                        | (
                            XsiDerivationVerdict::Blocked(DerivationMethod::Restriction),
                            true
                        )
                ));
                let cached = checker.xsi_derivation_cache.borrow()[derived.as_str()]
                    [declared.as_str()][flags]
                    .unwrap();
                assert!(matches!(
                    (cached, blocking.restriction),
                    (XsiDerivationVerdict::Allowed, false)
                        | (
                            XsiDerivationVerdict::Blocked(DerivationMethod::Restriction),
                            true
                        )
                ));
                let entries = checker.xsi_derivation_entries.get();
                let _ = checker.xsi_derivation_verdict(&derived, &declared, blocking);
                assert_eq!(checker.xsi_derivation_entries.get(), entries);
            }
        }
        assert_eq!(checker.xsi_derivation_entries.get(), 1024);
        let overflow = expanded_key(None, "T256");
        assert!(matches!(
            checker.xsi_derivation_verdict(&overflow, &declared, DerivationSet::default()),
            XsiDerivationVerdict::Allowed
        ));
        assert_eq!(checker.xsi_derivation_entries.get(), 1024);
        assert!(
            !checker
                .xsi_derivation_cache
                .borrow()
                .contains_key(overflow.as_str())
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_xsi_scope_keeps_resolvable_and_unresolvable_named_types_distinct() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let mut schema = Schema::new();
        schema.has_unresolved_types = true;
        schema.simple_types_ns.insert(
            expanded_key(None, "A"),
            Arc::new(SimpleType::atomic(BuiltIn::String)),
        );
        schema.simple_types_ns.insert(
            expanded_key(None, "B"),
            Arc::new(SimpleType {
                variety: SimpleVariety::List(Box::new(SimpleRef::Named("\u{1f}Missing".into()))),
                ..SimpleType::atomic(BuiltIn::String)
            }),
        );
        let checker = Checker::new(&schema, &doc);
        assert!(checker.qname_type_in_scope(root, "A"));
        assert!(!checker.qname_type_in_scope(root, "B"));
        assert!(!checker.qname_type_in_scope(root, "unbound:A"));
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test code")]
    fn latest_union_xsi_member_admission_respects_each_facet_and_recursive_depth_edge() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let target = expanded_key(Some(XSD_NS), "int");
        for last in [32, 33] {
            let mut schema = Schema::new();
            for index in (0..=last).rev() {
                let member = if index == last {
                    target.clone()
                } else {
                    expanded_key(None, &format!("U{}", index + 1))
                };
                let union = Arc::new(SimpleType {
                    variety: SimpleVariety::Union(vec![SimpleRef::Named(member.into())]),
                    ..SimpleType::atomic(BuiltIn::String)
                });
                schema
                    .simple_types_ns
                    .insert(expanded_key(None, &format!("U{index}")), union);
            }
            let checker = Checker::new(&schema, &doc);
            assert_eq!(
                checker.union_admits_xsi_type(
                    &target,
                    schema
                        .simple_types_ns
                        .get(&expanded_key(None, "U0"))
                        .unwrap(),
                    0
                ),
                (last == 32).then_some(true)
            );
        }
        for pattern in [false, true] {
            let mut union = SimpleType {
                variety: SimpleVariety::Union(vec![SimpleRef::Named(target.clone().into())]),
                ..SimpleType::atomic(BuiltIn::String)
            };
            if pattern {
                union.facets.patterns = vec![vec![super::super::super::regex::Regex::compile("a")]];
            } else {
                union.facets.enumeration = vec!["1".into()];
            }
            let schema = Schema::new();
            assert_eq!(
                Checker::new(&schema, &doc).union_admits_xsi_type(&target, &union, 0),
                None
            );
        }
    }

    #[test]
    fn latest_xsi_pin_scan_reaches_each_second_type_and_keeps_declared_pin_precedence() {
        for (base, derived, simple) in [
            (
                "",
                r#"<xs:complexContent><xs:extension base="t:Base"><xs:attribute ref="xsi:type" fixed="t:Other"/></xs:extension></xs:complexContent>"#,
                false,
            ),
            (
                r#"<xs:attribute ref="xsi:type"/>"#,
                r#"<xs:complexContent><xs:restriction base="t:Base"><xs:attribute ref="xsi:type" fixed="t:Other"/></xs:restriction></xs:complexContent>"#,
                false,
            ),
            (
                "",
                r#"<xs:simpleContent><xs:extension base="xs:string"><xs:attribute ref="xsi:type" fixed="t:Other"/></xs:extension></xs:simpleContent>"#,
                true,
            ),
        ] {
            let declared = if simple { "xs:string" } else { "t:Base" };
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:t="urn:t" targetNamespace="urn:t"><xs:complexType name="Base">{base}</xs:complexType><xs:complexType name="Actual">{derived}</xs:complexType><xs:complexType name="Other"/><xs:element name="r" type="{declared}"/></xs:schema>"#
            );
            let xml = r#"<q:r xmlns:q="urn:t" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="q:Actual"/>"#;
            let error = validate(&source, xml, |_| None)
                .err()
                .expect("the selected type has a mismatching pin")
                .to_string();
            assert!(
                error.contains("must equal the declared fixed value"),
                "{error}"
            );
        }
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:t="urn:t" targetNamespace="urn:t"><xs:complexType name="Base"><xs:attribute ref="xsi:type" fixed=" t:Expected "/></xs:complexType><xs:complexType name="Actual"><xs:complexContent><xs:restriction base="t:Base"><xs:attribute ref="xsi:type" fixed="t:Expected"/></xs:restriction></xs:complexContent></xs:complexType><xs:complexType name="Expected"/><xs:element name="r" type="t:Base"/></xs:schema>"#;
        let error = validate(source, r#"<q:r xmlns:q="urn:t" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="q:Actual"/>"#, |_| None).err().expect("the selected type differs from both pins").to_string();
        assert!(error.contains(r#"fixed value " t:Expected ""#), "{error}");
    }

    const XSI: &str = concat!(
        r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
        r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#
    );

    fn errors(body: &str, xml: &str) -> String {
        let xsd =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        match validate(&xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        }
    }

    #[test]
    fn repeated_xsi_types_keep_each_declarations_block_flags() {
        let result = errors(
            "<xs:complexType name='Base'/><xs:complexType name='Derived'><xs:complexContent><xs:extension base='Base'/></xs:complexContent></xs:complexType><xs:element name='root'><xs:complexType><xs:choice maxOccurs='unbounded'><xs:element name='allowed' type='Base'/><xs:element name='blocked' type='Base' block='extension'/></xs:choice></xs:complexType></xs:element>",
            &format!(
                "<root {XSI}><allowed xsi:type='Derived'/><blocked xsi:type='Derived'/><allowed xsi:type='Derived'/><blocked xsi:type='Derived'/></root>"
            ),
        );
        assert!(result.contains("/root/blocked"));
        assert!(!result.contains("/root/allowed"));
        assert_eq!(
            result
                .matches("xsi:type substitution by Extension is blocked on this element")
                .count(),
            2
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "schema and document test fixtures")]
    fn repeated_xsi_lexical_names_follow_rebound_namespaces() {
        use crate::xsd::Schema as PreparedSchema;

        let xsd = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:t' targetNamespace='urn:t' elementFormDefault='qualified'><xs:simpleType name='integer'><xs:restriction base='xs:string'/></xs:simpleType><xs:element name='root'><xs:complexType><xs:sequence><xs:element name='i' type='xs:integer' maxOccurs='unbounded'/></xs:sequence></xs:complexType></xs:element></xs:schema>";
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<root xmlns='urn:t' xmlns:p='http://www.w3.org/2001/XMLSchema' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'><i xsi:type='p:integer'>1</i><i xmlns:p='urn:t' xsi:type='p:integer'>1</i><i xsi:type='p:integer'>1</i></root>"
            )
        ).unwrap();
        let schema = PreparedSchema::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(xsd),
            )
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let report = schema.validate(&doc).unwrap();
        assert_eq!(report.findings().len(), 1, "{:?}", report.findings());
        assert_eq!(report.findings()[0].path(), Some("/root/i"));
        assert!(report.findings()[0].message().contains("is not derived"));
    }

    #[test]
    fn owned_xsi_type_text_trims_only_xml_whitespace_and_preserves_unicode_space() {
        let value = " \t\r\n p:Type \n\t ";
        assert_eq!(
            Checker::<crate::dom::ReadOnlyDocument>::trim_xsi_type(Cow::Owned(value.to_string())),
            "p:Type"
        );
        let unicode = "\u{2003} p:Type \u{2003}";
        assert_eq!(
            Checker::<crate::dom::ReadOnlyDocument>::trim_xsi_type(Cow::Owned(unicode.to_string())),
            unicode
        );
        assert_eq!(
            Checker::<crate::dom::ReadOnlyDocument>::trim_xsi_type(Cow::Owned(
                " \t\r\n ".to_string()
            )),
            ""
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test fixtures")]
    fn union_xsi_type_memo_and_resource_failure_paths() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Inner"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>
          <xs:simpleType name="Outer"><xs:union memberTypes="Inner xs:boolean"/></xs:simpleType>
          <xs:simpleType name="NoInt"><xs:union memberTypes="xs:string xs:boolean"/></xs:simpleType>
          <xs:simpleType name="SubNoInt"><xs:restriction base="NoInt"/></xs:simpleType>
          <xs:simpleType name="OuterDeriv"><xs:union memberTypes="NoInt"/></xs:simpleType>
          <xs:element name="root" type="Inner"/>
        </xs:schema>"#;
        let schema = super::super::super::parse::compile(xsd, &|_| None).unwrap();
        let xml = format!(r#"<root {XSI} xsi:type="xs:int">1</root>"#);
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(&xml),
        )
        .unwrap();

        // L368: restore_resource_failure records ResourceLimit entry when derivation hits work limit.
        let mut checker = Checker::new(&schema, &doc);
        checker.validation_work.set(0);
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let root_decl = schema.element_by(None, "root").unwrap();
        let _ = checker.check_xsi_type(root, root_decl, "xs:int", Path::Root("root"));
        assert!(
            checker
                .entries
                .iter()
                .any(|e| e.category() == ValidationErrorCategory::ResourceLimit),
            "{:?}",
            checker.entries
        );

        // L412: resource_failed guard returns Unrelated instead of falling through to type_derives_from
        // even when validation_work itself is still positive (e.g. after a prior XPath resource failure).
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(100);
        checker
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        assert!(matches!(
            checker.xsi_derivation_verdict("SubNoInt", "NoInt", DerivationSet::default()),
            XsiDerivationVerdict::Unrelated
        ));

        let inner_st = schema.simple_types.get("Inner").unwrap();
        let outer_st = schema.simple_types.get("Outer").unwrap();
        let outer_deriv_st = schema.simple_types.get("OuterDeriv").unwrap();
        let inner_key = ptr::from_ref(inner_st.as_ref()) as usize;
        let outer_key = ptr::from_ref(outer_st.as_ref()) as usize;
        let int_key = crate::xsd::validate::schema::expanded_key(Some(crate::xsd::XSD_NS), "int");

        // L564: cached Some(true) at deeper depth hits cache without charging work.
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(0);
        let mut memo = AddressMap::default();
        memo.insert(inner_key, (10, Some(true)));
        assert_eq!(
            checker.union_admits_xsi_type_memo(&int_key, inner_st, 1, &mut memo),
            Some(true)
        );

        // L564: cached None at deeper depth must NOT suppress search at shallower depth.
        let checker = Checker::new(&schema, &doc);
        let mut memo = AddressMap::default();
        memo.insert(inner_key, (10, None));
        assert_eq!(
            checker.union_admits_xsi_type_memo(&int_key, inner_st, 1, &mut memo),
            Some(true)
        );

        // L570 & L571: exact work cost 1 succeeds; work 0 returns None.
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(1);
        let mut memo = AddressMap::default();
        assert_eq!(
            checker.union_admits_xsi_type_memo(&int_key, inner_st, 0, &mut memo),
            Some(true)
        );
        // L576: direct member match caches (depth, Some(true)).
        assert_eq!(memo.get(&inner_key), Some(&(0, Some(true))));

        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(0);
        let mut memo = AddressMap::default();
        assert_eq!(
            checker.union_admits_xsi_type_memo(&int_key, inner_st, 0, &mut memo),
            None
        );

        // L586: nested union match caches (depth, Some(true)) on the outer union.
        let checker = Checker::new(&schema, &doc);
        let mut memo = AddressMap::default();
        assert_eq!(
            checker.union_admits_xsi_type_memo(&int_key, outer_st, 0, &mut memo),
            Some(true)
        );
        assert_eq!(memo.get(&outer_key), Some(&(0, Some(true))));

        // L590 & L592: work exhaustion inside nested union returns None even when xsi_local derives from that member.
        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(2);
        let mut memo = AddressMap::default();
        assert_eq!(
            checker.union_admits_xsi_type_memo("SubNoInt", outer_deriv_st, 0, &mut memo),
            None
        );
    }

    #[test]
    fn xsi_derivation_and_union_memo_short_circuit_on_xpath_resource_failure() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:simpleType name="NoInt"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:simpleType name="SubNoInt"><xs:restriction base="NoInt"/></xs:simpleType>
            <xs:simpleType name="InnerDeriv"><xs:union memberTypes="NoInt"/></xs:simpleType>
            <xs:simpleType name="OuterDeriv"><xs:union memberTypes="InnerDeriv"/></xs:simpleType>
            <xs:element name="root" type="OuterDeriv"/>
        </xs:schema>"#;
        let schema = super::super::super::parse::compile(xsd, &|_| None).expect("schema compiles");
        let doc = crate::dom::Document::parse(
            crate::stream::adapters::StringEventReader::from_str("<root>x</root>"),
        )
        .expect("document parses");
        let outer_deriv_st = schema
            .simple_types
            .get("OuterDeriv")
            .expect("OuterDeriv type exists");

        let sub_no_int_key = crate::xsd::validate::schema::expanded_key(None, "SubNoInt");
        let no_int_key = crate::xsd::validate::schema::expanded_key(None, "NoInt");

        // Sanity check: without a prior resource failure, SubNoInt derives from NoInt and is
        // admitted by OuterDeriv via InnerDeriv.
        let healthy = Checker::new(&schema, &doc);
        assert!(healthy.type_derives_from(&sub_no_int_key, &no_int_key));
        assert!(matches!(
            healthy.xsi_derivation_verdict(&sub_no_int_key, &no_int_key, DerivationSet::default()),
            XsiDerivationVerdict::Allowed
        ));
        let mut healthy_memo = AddressMap::default();
        assert_eq!(
            healthy.union_admits_xsi_type_memo(
                &sub_no_int_key,
                outer_deriv_st,
                0,
                &mut healthy_memo
            ),
            Some(false)
        );

        let checker = Checker::new(&schema, &doc);
        checker.validation_work.set(100);
        checker
            .xpath_failure
            .borrow_mut()
            .replace(crate::Error::resource_limit(crate::Position::START));
        assert!(matches!(
            checker.xsi_derivation_verdict(&sub_no_int_key, &no_int_key, DerivationSet::default()),
            XsiDerivationVerdict::Unrelated
        ));
        let mut memo = AddressMap::default();
        assert_eq!(
            checker.union_admits_xsi_type_memo(&sub_no_int_key, outer_deriv_st, 0, &mut memo),
            None
        );
        assert!(memo.is_empty());
    }

    /// An element with no type of its own has the implicit ur-type, so a simple `xsi:type` is a
    /// restriction substitution and `block="restriction"` forbids it by name.
    #[test]
    fn implicit_any_type_element_reports_a_blocked_restriction_substitution() {
        let blocked = errors(
            r#"<xs:element name="root" block="restriction"/>"#,
            &format!(r#"<root {XSI} xsi:type="xs:string">x</root>"#),
        );
        assert!(
            blocked.contains("xsi:type substitution by Restriction is blocked on this element"),
            "expected the blocked-restriction diagnostic; got {blocked:?}"
        );
        assert!(
            errors(
                r#"<xs:element name="root"/>"#,
                &format!(r#"<root {XSI} xsi:type="xs:string">x</root>"#),
            )
            .is_empty(),
            "without a block the same substitution is allowed"
        );
    }

    /// Neither an inline anonymous `simpleType` nor an inline anonymous `complexType` admits a
    /// named `xsi:type` override, because no named type can be validly derived from an anonymous
    /// local type (XSD §3.3.4.3).
    #[test]
    fn an_inline_type_declaration_rejects_a_simple_xsi_type() {
        let e = errors(
            r#"<xs:element name="root">
                 <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
               </xs:element>"#,
            &format!(r#"<root {XSI} xsi:type="xs:string">x</root>"#),
        );
        assert!(
            e.contains("is not validly derived from the element's inline type"),
            "an inline simple type must reject xsi:type; got {e:?}"
        );

        let inline_complex_with_complex_xsi = errors(
            r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>
               <xs:element name="root"><xs:complexType><xs:sequence/></xs:complexType></xs:element>"#,
            &format!(r#"<root {XSI} xsi:type="T"/>"#),
        );
        assert!(
            !inline_complex_with_complex_xsi.contains("simple xsi:type")
                && inline_complex_with_complex_xsi
                    .contains("not validly derived from the element's inline type"),
            "{inline_complex_with_complex_xsi:?}"
        );

        let inline_complex_fallback = errors(
            r#"<xs:element name="root">
                 <xs:complexType><xs:sequence><xs:element name="need" type="xs:string"/></xs:sequence></xs:complexType>
               </xs:element>"#,
            &format!(r#"<root {XSI} xsi:type="xs:int">42</root>"#),
        );
        assert!(
            inline_complex_fallback.contains("simple xsi:type")
                && inline_complex_fallback.contains("need"),
            "{inline_complex_fallback:?}"
        );

        let complex = errors(
            r#"<xs:element name="root">
                 <xs:complexType>
                   <xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent>
                 </xs:complexType>
               </xs:element>"#,
            &format!(r#"<root {XSI} xsi:type="xs:string">x</root>"#),
        );
        assert!(
            complex.contains("is not validly derived from the element's complex type"),
            "an inline complex type still rejects a simple xsi:type; got {complex:?}"
        );
    }

    /// Fixed and instance `xsi:type` values use their own namespace contexts, so different prefixes
    /// for the same namespace still match.
    #[test]
    fn a_fixed_xsi_type_is_compared_as_an_expanded_qname() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                                xmlns:t="urn:t" targetNamespace="urn:t"
                                elementFormDefault="qualified">
                       <xs:complexType name="Base">
                         <xs:attribute ref="xsi:type" fixed="t:Sub"/>
                       </xs:complexType>
                       <xs:complexType name="Sub">
                         <xs:complexContent><xs:extension base="t:Base"/></xs:complexContent>
                       </xs:complexType>
                       <xs:complexType name="Other">
                         <xs:complexContent><xs:extension base="t:Base"/></xs:complexContent>
                       </xs:complexType>
                       <xs:element name="root" type="t:Base"/>
                     </xs:schema>"#;
        let run = |xml: &str| match validate(xsd, xml, |_| None) {
            Ok(()) => String::new(),
            Err(e) => ToString::to_string(&e),
        };
        let ok = run(&format!(
            r#"<q:root xmlns:q="urn:t" {XSI} xsi:type="q:Sub"/>"#
        ));
        assert!(
            ok.is_empty(),
            "a different prefix for the same namespace still matches the fixed QName: {ok}"
        );
        let bad = run(&format!(
            r#"<q:root xmlns:q="urn:t" xmlns:t="urn:t" {XSI} xsi:type="q:Other"/>"#
        ));
        assert!(
            bad.contains("must equal the declared fixed value"),
            "a different type must be reported against the fixed value; got {bad:?}"
        );
    }

    /// An `xsi:type` that restricts a member of the declared union type is a restriction
    /// substitution, reported with the restriction-block diagnostic.
    #[test]
    fn a_restriction_of_a_union_member_reports_the_restriction_block() {
        let body = r#"<xs:simpleType name="U">
                        <xs:union memberTypes="xs:string xs:int"/>
                      </xs:simpleType>
                      <xs:simpleType name="ShortString">
                        <xs:restriction base="xs:string"><xs:maxLength value="4"/></xs:restriction>
                      </xs:simpleType>
                      <xs:element name="root" type="U" block="restriction"/>
                      <xs:element name="open" type="U"/>"#;
        let blocked = errors(
            body,
            &format!(r#"<root {XSI} xsi:type="ShortString">abc</root>"#),
        );
        assert!(
            blocked.contains("xsi:type substitution by Restriction is blocked on this element"),
            "expected the union-member restriction diagnostic; got {blocked:?}"
        );
        let open = errors(
            body,
            &format!(r#"<open {XSI} xsi:type="ShortString">abc</open>"#),
        );
        assert!(
            open.is_empty(),
            "without a block the same xsi:type is allowed: {open}"
        );
    }

    /// The block walk stops as soon as it reaches the declared base: a derivation step *below*
    /// that base is not the element's to forbid.
    #[test]
    fn the_block_walk_stops_at_the_declared_base_type() {
        let body = r#"<xs:complexType name="Root"><xs:sequence/></xs:complexType>
                      <xs:complexType name="Base">
                        <xs:complexContent>
                          <xs:restriction base="Root"><xs:sequence/></xs:restriction>
                        </xs:complexContent>
                      </xs:complexType>
                      <xs:complexType name="Derived">
                        <xs:complexContent>
                          <xs:extension base="Base"><xs:sequence/></xs:extension>
                        </xs:complexContent>
                      </xs:complexType>
                      <xs:element name="root" type="Base" block="restriction"/>"#;
        let e = errors(body, &format!(r#"<root {XSI} xsi:type="Derived"/>"#));
        assert!(
            e.is_empty(),
            "Base's own restriction of Root is below the declared base and must not block: {e}"
        );
    }

    /// Simple-type derivation is walked transitively, so a grandchild restriction still counts.
    #[test]
    fn simple_type_derivation_is_walked_transitively() {
        let body = r#"<xs:simpleType name="A"><xs:restriction base="xs:string"/></xs:simpleType>
                      <xs:simpleType name="B"><xs:restriction base="A"/></xs:simpleType>
                      <xs:simpleType name="C"><xs:restriction base="B"/></xs:simpleType>
                      <xs:element name="root" type="A"/>"#;
        let e = errors(body, &format!(r#"<root {XSI} xsi:type="C">x</root>"#));
        assert!(e.is_empty(), "C derives from A through B: {e}");
        let unrelated = r#"<xs:simpleType name="A"><xs:restriction base="xs:string"/></xs:simpleType>
                           <xs:simpleType name="Z"><xs:restriction base="xs:string"/></xs:simpleType>
                           <xs:element name="root" type="A"/>"#;
        assert!(
            errors(unrelated, &format!(r#"<root {XSI} xsi:type="Z">x</root>"#))
                .contains("is not derived from the declared type"),
            "an unrelated simple type is still rejected"
        );
    }

    /// The walk to the ur-type stops at a base named `anyType`: the chain has reached the ur-type
    /// and does not continue into a same-named user type.
    #[test]
    fn the_ur_type_walk_stops_at_a_base_named_any_type() {
        let body = r#"<xs:complexType name="anyType">
                        <xs:complexContent>
                          <xs:restriction base="xs:anyType"><xs:sequence/></xs:restriction>
                        </xs:complexContent>
                      </xs:complexType>
                      <xs:complexType name="Ext">
                        <xs:complexContent>
                          <xs:extension base="xs:anyType"><xs:sequence/></xs:extension>
                        </xs:complexContent>
                      </xs:complexType>
                      <xs:element name="root" block="restriction"/>"#;
        let e = errors(body, &format!(r#"<root {XSI} xsi:type="Ext"/>"#));
        assert!(
            e.is_empty(),
            "Ext extends the ur-type, so no restriction step is on its chain: {e}"
        );
    }
    /// Built-in derivation is only consulted when *both* names are genuine built-ins. `xs:ID` is
    /// spelled differently from the `NCName` it folds onto, so it is not one, and its own base
    /// `xs:NCName` is not a valid restriction of it.
    #[test]
    fn builtin_derivation_needs_both_names_to_round_trip() {
        let body = r#"<xs:element name="root" type="xs:ID"/>
                      <xs:element name="ncname" type="xs:NCName"/>"#;
        let e = errors(
            body,
            &format!(r#"<root {XSI} xsi:type="xs:NCName">abc</root>"#),
        );
        assert!(
            e.contains("is not derived from the declared type"),
            "xs:NCName is the base of xs:ID, not a restriction of it; got {e:?}"
        );
        assert!(
            errors(
                body,
                &format!(r#"<ncname {XSI} xsi:type="xs:Name">abc</ncname>"#)
            )
            .contains("is not derived from the declared type"),
            "the same holds for a genuine built-in pair in the wrong direction"
        );
        assert!(
            errors(
                body,
                &format!(r#"<ncname {XSI} xsi:type="xs:NCName">abc</ncname>"#)
            )
            .is_empty(),
            "the identical type is always allowed"
        );
    }

    #[test]
    fn xsi_derivation_verdict_skips_cache_after_resource_failure_and_ignores_complex_union_member()
    {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::validate::model::{ComplexType, Derivation, DerivationSet};
        use crate::{Error, Position};

        let mut schema = Schema::new();
        schema
            .complex_types
            .insert("Base".into(), Arc::new(ur_any_type()));
        schema.complex_types.insert(
            "Sub".into(),
            Arc::new(ComplexType {
                derivation: Some(Derivation {
                    base: "Base".into(),
                    method: DerivationMethod::Extension,
                }),
                ..ur_any_type()
            }),
        );
        let union_type = SimpleType {
            variety: SimpleVariety::Union(vec![
                SimpleRef::Named("Base".into()),
                SimpleRef::Named("xs:decimal".into()),
            ]),
            ..SimpleType::atomic(BuiltIn::String)
        };
        schema
            .simple_types
            .insert("MixedUnion".into(), Arc::new(union_type));

        let doc =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("test document");
        let checker = Checker::new(&schema, &doc);
        assert_eq!(
            checker.union_member_kind("xs:int", "MixedUnion"),
            Some(false)
        );
        assert_eq!(checker.union_member_kind("xs:string", "MixedUnion"), None);

        checker.record_xpath_failure(&Error::resource_limit(Position::START));
        assert!(matches!(
            checker.xsi_derivation_verdict("Sub", "Base", DerivationSet::default()),
            XsiDerivationVerdict::Allowed
        ));
        assert_eq!(checker.xsi_derivation_entries.get(), 0);
        assert!(checker.xsi_derivation_cache.borrow().is_empty());
    }
}
