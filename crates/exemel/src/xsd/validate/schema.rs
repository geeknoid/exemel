//! The parsed schema: top-level declarations and the substitution-group index, consulted during
//! validation.

use super::attribute_index::{AttributeIndex, MIN_INDEXED_ATTRIBUTES};
use super::attribute_summary::{AttributeSummary, MIN_SUMMARIZED_ATTRIBUTES};
use core::ptr;

use super::built_in::BuiltIn;
use super::check::{Preparation, ReferenceLinks};
use super::expanded_key::{ExpandedKey, SEPARATOR};
use super::model::{
    ComplexType, Content, ElementDecl, SimpleRef, SimpleType, SimpleVariety, TypeDef, TypeRef,
};
use super::secure_collections::Map as SecureMap;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::ops::Deref;
use core::ops::DerefMut;

pub(super) const ANONYMOUS_TYPE_NS: &str = "\0exemel:anonymous-type";
/// Default validation work units. It ends pathological content-model and identity-constraint
/// searches; callers can change it with `with_max_validation_work`.
pub(in crate::xsd::validate) const DEFAULT_VALIDATION_WORK_LIMIT: u64 = 10_000_000;

/// A compiled schema: top-level element declarations, named type definitions, and the
/// substitution-group index. The index maps a head's `namespace + U+001F + local` key to its members.
/// A head without a namespace uses only its local name.
#[derive(Debug, Clone)]
pub(crate) struct Schema {
    pub(in crate::xsd) validation_work_limit: u64,
    pub(in crate::xsd) identity_tuple_bytes: usize,
    pub(in crate::xsd) identity_tuple_entries: usize,
    pub(super) upa_work_limit: usize,
    pub(super) upa_work_remaining: usize,
    components: Arc<SchemaComponents>,
}

#[derive(Debug)]
pub(crate) struct SchemaComponents {
    pub(super) preparation: Preparation,
    pub(super) references: ReferenceLinks,
    pub(super) target_namespace: Option<CompactString>,
    /// Whether this schema was compiled under XSD 1.1 semantics (vs 1.0). Consulted by the UPA
    /// check, whose element-vs-wildcard and abstract-substitution-member rules are version-specific.
    pub(super) xsd11: bool,
    /// Missing references into genuinely unloaded namespaces are retained, never locally rebound.
    pub(super) has_unresolved_types: bool,
    pub(crate) elements: BTreeMap<String, ElementDecl>,
    pub(super) complex_types: BTreeMap<String, Arc<ComplexType>>,
    pub(super) simple_types: BTreeMap<String, Arc<SimpleType>>,
    /// Legacy local-name projection used for metadata on hand-built references.
    pub(super) type_namespaces: SecureMap<String, Option<String>>,
    /// Canonical named-type tables, keyed by expanded name, including the absent namespace.
    pub(super) complex_types_ns: SecureMap<String, Arc<ComplexType>>,
    pub(super) simple_types_ns: SecureMap<String, Arc<SimpleType>>,
    pub(super) substitutions: BTreeMap<String, BTreeSet<String>>,
    pub(crate) notations: BTreeSet<CompactString>,
    /// Notation declarations keyed by expanded `{namespace}local` name, for namespace-aware NOTATION
    /// value validation (a `NOTATION` value is a `QName` that must denote a *declared* notation by
    /// expanded name, not just local name — XSTS Override/over015).
    pub(super) notations_ns: BTreeSet<String>,
    /// Expanded keys of every globally-declared attribute, for resolving an attribute wildcard's
    /// `notQName="##defined"` exclusion (XSD 1.1).
    pub(super) global_attributes: BTreeSet<String>,
    /// Global attribute declarations keyed by expanded name, so a `strict`/`lax` attribute wildcard
    /// can ·assess· a matched attribute against its declared type (XSD cvc-wildcard).
    pub(super) global_attribute_decls: BTreeMap<String, super::model::AttributeDecl>,
    /// Expanded names of simple restriction types and their bases. List/union definitions have
    /// no restriction edge; their member references carry their own expanded identities.
    pub(super) simple_type_bases: BTreeMap<String, String>,
}

impl Deref for Schema {
    type Target = SchemaComponents;

    fn deref(&self) -> &Self::Target {
        &self.components
    }
}

impl DerefMut for Schema {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::get_mut(&mut self.components)
            .expect("compiled schema components are immutable once shared")
    }
}

/// The owned key under which the expanded name `(ns, local)` is *stored* in the schema's tables.
///
/// Use [`ExpandedKey`] instead for a lookup, which holds short names inline.
pub(super) fn expanded_key(ns: Option<&str>, local: &str) -> String {
    let ns = ns.unwrap_or("");
    let mut s = String::with_capacity(ns.len() + SEPARATOR.len_utf8() + local.len());
    s.push_str(ns);
    s.push(SEPARATOR);
    s.push_str(local);
    s
}

/// The child-tuple key under which the expanded name `(ns, local)` is carried during content-model
/// matching. Short names stay inline in a [`CompactString`]. New long namespaced
/// keys allocate storage; content-model scratch can reuse an existing matching key.
pub(super) fn expanded_key_compact(ns: Option<&str>, local: &str) -> CompactString {
    let ns = ns.unwrap_or("");
    let mut s = CompactString::with_capacity(
        (
            // #[gamma::skip(arith.add_to_mul, tag="equivalent", reason="The one-byte separator changes this initial reservation from ns.len()+1 to ns.len()*1. All three subsequent pushes retain the identical expanded name, and CompactString grows for the missing byte.")]
            ns.len() + SEPARATOR.len_utf8()
        ) + local.len(),
    );
    s.push_str(ns);
    s.push(SEPARATOR);
    s.push_str(local);
    s
}

/// The local-name part of an `expanded_key`.
pub(super) fn key_local(key: &str) -> &str {
    key.rsplit('\u{1f}').next().unwrap_or(key)
}

/// The namespace part of an `expanded_key` (`None` for the no-namespace case).
pub(super) fn key_ns(key: &str) -> Option<&str> {
    match key.rsplit_once('\u{1f}') {
        Some(("", _)) | None => None,
        Some((ns, _)) => Some(ns),
    }
}

/// Compiled references use expanded keys; bare names remain for hand-built models.
pub(super) fn reference_parts(name: &str) -> (Option<&str>, &str) {
    if name.contains(SEPARATOR) {
        (key_ns(name), key_local(name))
    } else if let Some(local) = name
        .strip_prefix("xs:")
        .or_else(|| name.strip_prefix("xsd:"))
    {
        (Some(crate::xsd::XSD_NS), local)
    } else {
        (None, name)
    }
}

enum ReferenceComponent<'a> {
    Type(&'a TypeRef),
    Named(Option<&'a str>, &'a str),
    Simple(&'a SimpleType),
    Complex(&'a ComplexType),
    SimpleRef(&'a SimpleRef),
}

impl Schema {
    #[cfg(test)]
    pub(in crate::xsd) fn shares_components(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.components, &other.components)
    }

    pub(super) fn new() -> Self {
        Self {
            validation_work_limit: DEFAULT_VALIDATION_WORK_LIMIT,
            identity_tuple_bytes: super::identity_budget::DEFAULT_TUPLE_BYTES,
            identity_tuple_entries: super::identity_budget::DEFAULT_TUPLE_ENTRIES,
            upa_work_limit: 10_000_000,
            upa_work_remaining: 10_000_000,
            components: Arc::new(SchemaComponents {
                preparation: Preparation::default(),
                references: ReferenceLinks::default(),
                target_namespace: None,
                xsd11: false,
                has_unresolved_types: false,
                elements: BTreeMap::new(),
                complex_types: BTreeMap::new(),
                simple_types: BTreeMap::new(),
                complex_types_ns: SecureMap::new(),
                simple_types_ns: SecureMap::new(),
                substitutions: BTreeMap::new(),
                notations: BTreeSet::new(),
                notations_ns: BTreeSet::new(),
                global_attributes: BTreeSet::new(),
                global_attribute_decls: BTreeMap::new(),
                simple_type_bases: BTreeMap::new(),
                type_namespaces: SecureMap::new(),
            }),
        }
    }

    pub(super) fn type_reference_resolves(&self, reference: &TypeRef) -> bool {
        !self.has_unresolved_types || self.references_resolve(ReferenceComponent::Type(reference))
    }

    pub(super) fn simple_reference_resolves(&self, reference: &SimpleRef) -> bool {
        !self.has_unresolved_types
            || self.references_resolve(ReferenceComponent::SimpleRef(reference))
    }

    fn references_resolve<'a>(&'a self, first: ReferenceComponent<'a>) -> bool {
        let mut pending = vec![first];
        let mut seen = BTreeSet::new();
        while let Some(reference) = pending.pop() {
            match reference {
                ReferenceComponent::Type(TypeRef::Named { ns, local, .. }) => {
                    pending.push(ReferenceComponent::Named(ns.as_deref(), local));
                }
                ReferenceComponent::Type(TypeRef::Inline(def)) => {
                    pending.push(match def.as_ref() {
                        TypeDef::Simple(st) => ReferenceComponent::Simple(st),
                        TypeDef::Complex(ct) => ReferenceComponent::Complex(ct),
                    });
                }
                ReferenceComponent::Named(ns, local) => {
                    if ns == Some(crate::xsd::XSD_NS) {
                        if matches!(BuiltIn::resolve(local), BuiltIn::Unsupported)
                            && !matches!(local, "anyType" | "anyAtomicType")
                        {
                            return false;
                        }
                        continue;
                    }
                    let key = expanded_key(ns, local);
                    if
                    // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring visited types repeats cyclic type dependencies.")]
                    !seen.insert(key.clone()) {
                        // #[gamma::skip(loop.delete_continue, tag = "timeout", reason = "Revisiting an already-seen type repeats cyclic dependencies.")]
                        continue;
                    }
                    if let Some(ct) = self.complex_type_by(ns, local) {
                        pending.push(ReferenceComponent::Complex(ct));
                    } else if let Some(st) = self.simple_type_by(ns, local) {
                        pending.push(ReferenceComponent::Simple(st));
                        if let Some(base) = self.simple_type_bases.get(&key) {
                            let (ns, local) = reference_parts(base);
                            pending.push(ReferenceComponent::Named(ns, local));
                        }
                    } else {
                        return false;
                    }
                }
                ReferenceComponent::Simple(st) => match &st.variety {
                    SimpleVariety::Atomic(BuiltIn::Unsupported) => return false,
                    SimpleVariety::Atomic(_) => {}
                    SimpleVariety::List(item) => pending.push(ReferenceComponent::SimpleRef(item)),
                    SimpleVariety::Union(members) => {
                        pending.extend(members.iter().map(ReferenceComponent::SimpleRef));
                    }
                },
                ReferenceComponent::SimpleRef(SimpleRef::Named(name)) => {
                    let (ns, local) = reference_parts(name);
                    pending.push(ReferenceComponent::Named(ns, local));
                }
                ReferenceComponent::SimpleRef(SimpleRef::Inline(st)) => {
                    pending.push(ReferenceComponent::Simple(st));
                }
                ReferenceComponent::Complex(ct) => {
                    if let Some(derivation) = &ct.derivation {
                        let (ns, local) = reference_parts(&derivation.base);
                        pending.push(ReferenceComponent::Named(ns, local));
                    }
                    if let Content::Simple(simple) = &ct.content {
                        pending.push(ReferenceComponent::SimpleRef(simple));
                    }
                }
            }
        }
        true
    }

    pub(super) fn attribute_index(&self, ct: &ComplexType) -> Option<&AttributeIndex> {
        (ct.attributes.len() >= MIN_INDEXED_ATTRIBUTES)
            .then(|| {
                self.preparation
                    .attributes
                    .get(&(ptr::from_ref(ct) as usize))
            })
            .flatten()
    }

    pub(super) fn attribute_summary(&self, ct: &ComplexType) -> Option<&AttributeSummary> {
        (ct.attributes.len() >= MIN_SUMMARIZED_ATTRIBUTES)
            .then(|| {
                self.preparation
                    .attribute_summaries
                    .get(&(ptr::from_ref(ct) as usize))
            })
            .flatten()
    }

    /// Whether any element heads a substitution group.
    ///
    /// Without one, the substitutable names of every head are just the head itself.
    pub(super) fn has_substitution_groups(&self) -> bool {
        !self.substitutions.is_empty()
    }

    /// The transitive set of member element names that may substitute for `head` (including
    /// `head` itself), head first and then depth first in name order.
    ///
    /// A substitution forest reads the closure from the prepared index; any other graph is walked
    /// once, visiting each name at most once.
    pub(super) fn substitutable_names(&self, head: &str) -> Vec<String> {
        if let Some(closure) = self
            .preparation
            .substitutions
            .as_ref()
            .and_then(|index| index.closure(head))
        {
            return closure.iter().map(|name| String::from(&**name)).collect();
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stack = vec![head];
        while let Some(name) = stack.pop() {
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring visited substitution names repeats cyclic dependencies.")]
            !seen.insert(name) {
                // #[gamma::skip(loop.delete_continue, tag = "timeout", reason = "Revisiting a substitution name repeats its dependencies.")]
                continue;
            }
            if let Some(members) = self.substitutions.get(name) {
                stack.extend(members.iter().rev().map(String::as_str));
            }
            out.push(name.to_string());
        }
        out
    }

    pub(super) fn can_substitute(&self, head: &str, member: &str) -> bool {
        if head == member {
            return true;
        }
        let Some(members) = self.substitutions.get(head) else {
            return false;
        };
        if members.contains(member) {
            return true;
        }
        if let Some(index) = &self.preparation.substitutions {
            return index.contains(head, member);
        }
        let mut visited = BTreeSet::from([head]);
        let mut stack: Vec<_> = members.iter().map(String::as_str).collect();
        #[cfg(test)]
        tests::SUBSTITUTION_FRONTIER.with(|count| count.set(count.get() + stack.len()));
        while let Some(name) = stack.pop() {
            if name == member {
                return true;
            }
            if visited.insert(name)
                && let Some(children) = self.substitutions.get(name)
            {
                stack.extend(children.iter().map(String::as_str));
            }
        }
        false
    }

    pub(super) fn element_by(&self, ns: Option<&str>, local: &str) -> Option<&ElementDecl> {
        self.elements.get(ExpandedKey::new(ns, local).as_str())
    }

    pub(super) fn element_by_key(&self, key: &str) -> Option<&ElementDecl> {
        self.elements.get(key)
    }

    /// One more step than there are named complex types, so a derivation walk covers every acyclic
    /// chain the schema can hold and still ends on a cycle.
    pub(super) fn complex_derivation_walk_limit(&self) -> usize {
        let named_complex_types = self.complex_types_ns.len() + self.complex_types.len();
        // #[gamma::skip(arith.add_to_mul, expr.increment, expr.decrement, tag = "equivalent", reason = "The sum counts every named complex type, including aliases. Every productive walk step resolves one such type, so the sum alone covers every admitted acyclic chain; the extra terminating lookup changes no result.")]
        named_complex_types +
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Every productive walk step resolves one named complex type. The preceding sum already covers all of them, including when a restriction starts at an anonymous type; zero through two additional terminating lookups give identical results on admitted acyclic schemas.")]
            1
    }

    /// Resolve an exact expanded name. Local-only models retain their no-namespace fallback;
    /// a compiled schema never searches a different namespace on a miss.
    pub(super) fn complex_type_by(
        &self,
        ns: Option<&str>,
        local: &str,
    ) -> Option<&Arc<ComplexType>> {
        if !self.complex_types_ns.is_empty()
            && let Some(ct) = self
                .complex_types_ns
                .get(ExpandedKey::new(ns, local).as_str())
        {
            return Some(ct);
        }
        (ns.is_none() && self.complex_types_ns.is_empty() && self.simple_types_ns.is_empty())
            .then(|| self.complex_types.get(local))
            .flatten()
    }

    /// Like [`Self::complex_type_by`] for named simple types.
    pub(super) fn simple_type_by(&self, ns: Option<&str>, local: &str) -> Option<&Arc<SimpleType>> {
        if !self.simple_types_ns.is_empty()
            && let Some(st) = self
                .simple_types_ns
                .get(ExpandedKey::new(ns, local).as_str())
        {
            return Some(st);
        }
        (ns.is_none() && self.complex_types_ns.is_empty() && self.simple_types_ns.is_empty())
            .then(|| self.simple_types.get(local))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::default_trait_access,
        reason = "hand-built unresolved reference fixtures"
    )]
    use super::*;
    use core::cell::Cell;

    std::thread_local! {
        pub(super) static SUBSTITUTION_FRONTIER: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_direct_substitution_members_do_not_allocate_a_graph_frontier() {
        let mut schema = Schema::new();
        schema.substitutions.insert(
            "head".into(),
            BTreeSet::from(["direct".into(), "other".into()]),
        );
        SUBSTITUTION_FRONTIER.with(|count| count.set(0));
        assert!(schema.can_substitute("head", "direct"));
        assert_eq!(SUBSTITUTION_FRONTIER.with(Cell::get), 0);
    }

    #[test]
    fn campaign_substitution_walk_keeps_pending_siblings_after_a_cycle() {
        let mut schema = Schema::new();
        schema
            .substitutions
            .insert("head".into(), BTreeSet::from(["a".into(), "b".into()]));
        schema
            .substitutions
            .insert("a".into(), BTreeSet::from(["head".into()]));
        assert_eq!(schema.substitutable_names("head"), ["head", "a", "b"]);
        schema
            .substitutions
            .insert("a".into(), BTreeSet::from(["leaf".into()]));
        schema.preparation.substitutions =
            super::super::substitution_index::SubstitutionIndex::new(&schema.substitutions)
                .map(Arc::new);
        assert!(schema.preparation.substitutions.is_some());
        assert!(schema.can_substitute("head", "leaf"));
        assert!(!schema.can_substitute("b", "leaf"));
    }

    #[test]
    fn campaign_local_type_aliases_do_not_cross_namespace_table_boundaries() {
        for populated in [0, 1, 2] {
            let mut schema = Schema::new();
            let simple = Arc::new(SimpleType::atomic(BuiltIn::String));
            let complex = Arc::new(ComplexType {
                attributes: Vec::new(),
                attribute_wildcard: None,
                content: Content::Empty,
                mixed: false,
                is_abstract: false,
                derivation: None,
                final_: Default::default(),
                block: Default::default(),
                assertions: Vec::new(),
                open_content: None,
            });
            schema.simple_types.insert("T".into(), Arc::clone(&simple));
            schema
                .complex_types
                .insert("T".into(), Arc::clone(&complex));
            match populated {
                1 => {
                    schema
                        .simple_types_ns
                        .insert(expanded_key(Some("urn:known"), "Other"), simple);
                }
                2 => {
                    schema
                        .complex_types_ns
                        .insert(expanded_key(Some("urn:known"), "Other"), complex);
                }
                _ => {}
            }
            assert!(schema.simple_type_by(Some("urn:foreign"), "T").is_none());
            assert!(schema.complex_type_by(Some("urn:foreign"), "T").is_none());
            assert_eq!(schema.simple_type_by(None, "T").is_some(), populated == 0);
            assert_eq!(schema.complex_type_by(None, "T").is_some(), populated == 0);
        }
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "cyclic reference fixture")]
    fn latest_reference_cycles_are_memoized_without_hiding_pending_missing_members() {
        let mut schema = Schema::new();
        for (name, member) in [("A", "B"), ("B", "A")] {
            schema.simple_types_ns.insert(
                expanded_key(None, name),
                Arc::new(SimpleType {
                    variety: SimpleVariety::Union(vec![SimpleRef::Named(
                        expanded_key(None, member).into(),
                    )]),
                    facets: Default::default(),
                    id_kind: Default::default(),
                    base: None,
                }),
            );
        }
        assert!(schema.references_resolve(ReferenceComponent::Named(None, "A")));
        let a = schema
            .simple_types_ns
            .get_mut(&expanded_key(None, "A"))
            .unwrap();
        let SimpleVariety::Union(members) = &mut Arc::make_mut(a).variety else {
            unreachable!()
        };
        members.insert(0, SimpleRef::Named(expanded_key(None, "missing").into()));
        assert!(!schema.references_resolve(ReferenceComponent::Named(None, "A")));
    }

    #[test]
    fn latest_reference_resolution_does_not_skip_pending_failures_or_nested_bases() {
        let mut schema = Schema::new();
        let atomic = Arc::new(SimpleType::atomic(BuiltIn::String));
        schema
            .simple_types_ns
            .insert(expanded_key(None, "A"), atomic);
        for members in [
            vec![
                SimpleRef::Named("\u{1f}Missing".into()),
                SimpleRef::Named("http://www.w3.org/2001/XMLSchema\u{1f}string".into()),
            ],
            vec![
                SimpleRef::Named("\u{1f}Missing".into()),
                SimpleRef::Named("\u{1f}A".into()),
                SimpleRef::Named("\u{1f}A".into()),
            ],
        ] {
            let union = SimpleType {
                variety: SimpleVariety::Union(members),
                ..SimpleType::atomic(BuiltIn::String)
            };
            assert!(!schema.references_resolve(ReferenceComponent::Simple(&union)));
        }
        schema
            .simple_type_bases
            .insert(expanded_key(None, "A"), "\u{1f}Missing".into());
        assert!(!schema.references_resolve(ReferenceComponent::Named(None, "A")));
        let complex = ComplexType {
            content: Content::Simple(SimpleRef::Named("\u{1f}Missing".into())),
            attributes: Vec::new(),
            attribute_wildcard: None,
            mixed: false,
            is_abstract: false,
            derivation: None,
            final_: Default::default(),
            block: Default::default(),
            assertions: Vec::new(),
            open_content: None,
        };
        assert!(!schema.references_resolve(ReferenceComponent::Complex(&complex)));
    }

    #[test]
    fn expanded_key_helpers_preserve_both_name_components() {
        let owned = expanded_key(Some("urn:items"), "entry");
        assert_eq!(owned, "urn:items\u{1f}entry");
        assert_eq!(expanded_key_compact(Some("urn:items"), "entry"), owned);
        assert_eq!(key_ns(&owned), Some("urn:items"));
        assert_eq!(key_local(&owned), "entry");

        let local = expanded_key(None, "entry");
        assert_eq!(key_ns(&local), None);
        assert_eq!(key_local(&local), "entry");
    }

    #[test]
    fn campaign_long_expanded_keys_reserve_only_the_complete_output() {
        let namespace = "urn:".repeat(64);
        let local = "entry".repeat(30);
        let owned = expanded_key(Some(&namespace), &local);
        let compact = expanded_key_compact(Some(&namespace), &local);
        assert_eq!(key_ns(&owned), Some(namespace.as_str()));
        assert_eq!(key_local(&owned), local);
        assert_eq!(owned, compact.as_str());
        assert_eq!(owned.capacity(), owned.len());
        assert_eq!(compact.capacity(), compact.len());
    }

    #[test]
    fn a_new_schema_declares_nothing_and_defaults_to_xsd_1_0() {
        let schema = Schema::new();
        assert_eq!(schema.target_namespace, None);
        assert!(
            !schema.xsd11,
            "1.0 semantics unless the parser says otherwise"
        );
        assert!(schema.elements.is_empty());
        assert!(schema.complex_types.is_empty());
        assert!(schema.simple_types.is_empty());
        assert!(schema.substitutions.is_empty());
        assert!(schema.notations.is_empty());
        assert!(schema.global_attributes.is_empty());
        assert!(schema.type_namespaces.is_empty());
        assert_eq!(schema.upa_work_limit, 10_000_000);
        assert_eq!(schema.upa_work_remaining, 10_000_000);
    }

    #[test]
    fn substitution_cycles_skip_only_the_repeated_member() {
        let mut schema = Schema::new();
        schema.substitutions.insert(
            "head".to_string(),
            BTreeSet::from(["a".to_string(), "b".to_string()]),
        );
        schema
            .substitutions
            .insert("b".to_string(), BTreeSet::from(["head".to_string()]));

        let names = schema.substitutable_names("head");
        assert!(names.contains(&"head".to_string()));
        assert!(names.contains(&"a".to_string()));
        assert!(names.contains(&"b".to_string()));
        // The cycle guard drops the repeat rather than the member: each name appears exactly once.
        assert_eq!(names.len(), 3, "{names:?}");
        assert!(schema.can_substitute("head", "head"));
        assert!(schema.can_substitute("absent", "absent"));
        assert!(schema.can_substitute("head", "a"));
        assert!(!schema.can_substitute("absent", "a"));
    }

    #[test]
    fn unresolved_reference_checks_reject_unknown_builtins_and_revisit_nothing() {
        let mut schema = Schema::new();
        schema.has_unresolved_types = true;
        schema.simple_types.insert(
            "Code".to_string(),
            Arc::new(SimpleType::atomic(BuiltIn::String)),
        );
        let builtin = |local: &str| TypeRef::Named {
            ns: Some(crate::xsd::XSD_NS.into()),
            local: local.into(),
            linked: super::super::model::ReferenceId::default(),
        };
        assert!(!schema.type_reference_resolves(&builtin("notABuiltin")));
        assert!(schema.type_reference_resolves(&builtin("anyType")));
        assert!(schema.type_reference_resolves(&builtin("anyAtomicType")));
        assert!(schema.type_reference_resolves(&builtin("int")));

        let union = |members: [&str; 2]| {
            SimpleRef::Inline(Arc::new(SimpleType {
                variety: SimpleVariety::Union(
                    members.map(|name| SimpleRef::Named(name.into())).into(),
                ),
                ..SimpleType::atomic(BuiltIn::String)
            }))
        };
        assert!(schema.simple_reference_resolves(&union(["Code", "Code"])));
        assert!(!schema.simple_reference_resolves(&union(["Code", "Missing"])));
    }
}
