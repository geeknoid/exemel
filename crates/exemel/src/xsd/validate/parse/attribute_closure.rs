//! The attribute declarations a complex type or attribute group reaches through `attributeGroup`
//! references, computed once per attribute group and shared by every definition that refers to it.
//!
//! Checking each definition with its own walk of the reference graph costs O(n²) for a chain of n
//! attribute groups. Instead, each strongly connected set of attribute groups gets one summary that
//! extends the summaries of the groups it references. Summaries are persistent tries, so extending
//! one shares its storage instead of copying it.

use super::*;
use core::mem;
#[test]
fn zero_dec11_attribute_trie_width_and_overflow_sentinel_are_admitted_numerically() {
    for (count, bits) in [(0, 0), (1, 0), (2, 1), (3, 2), (4, 2), (5, 3)] {
        assert_eq!(tracked_name_bits(count), bits);
        assert_eq!(
            tracked_name_id(count),
            u32::try_from(count).expect("small count")
        );
    }
    assert_eq!(tracked_name_bits(u32::MAX as usize), 32);
    assert_eq!(tracked_name_id(u32::MAX as usize), u32::MAX);
    #[cfg(target_pointer_width = "64")]
    {
        let count = u32::MAX as usize + 1;
        assert_eq!(tracked_name_bits(count), 32);
        assert_eq!(tracked_name_id(count), u32::MAX);
    }
}

#[cfg(test)]
pub(super) mod latest_tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures")]
    use super::*;
    std::thread_local! {
        pub(super) static MISSING_VISITS: Cell<usize> = const { Cell::new(0) };
        pub(super) static MERGED_CLOSURES: Cell<usize> = const { Cell::new(0) };
        pub(super) static LAST_REACHED: Cell<usize> = const { Cell::new(0) };
        pub(in crate::xsd::validate::parse) static SCANS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn dec10_attribute_closures_merge_both_sides_of_the_largest_and_keep_wrapper_siblings() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:attributeGroup name="A"><xs:attribute name="a"/></xs:attributeGroup>
          <xs:attributeGroup name="B"><xs:attribute name="b"/></xs:attributeGroup>
          <xs:attributeGroup name="C"><xs:attribute name="c"/><xs:attribute name="d"/></xs:attributeGroup>
          <xs:complexType name="Tail"><xs:complexContent/><xs:attribute name="tail"/></xs:complexType>
        </xs:schema>"#,
        );
        let mut closures = AttributeClosures::of_all_names(&ctx);
        let reached: Vec<_> = ["A", "C", "B"]
            .into_iter()
            .map(|name| {
                let key = expanded_key(None, name);
                closures.of_group(&ctx, ctx.attribute_groups[&key], &key)
            })
            .collect();
        let combined = closures.combine(&[], Decls::default(), &reached);
        for name in ["a", "b", "c", "d"] {
            assert!(closures.reaches(&combined, &(None, name.into())), "{name}");
        }
        assert!(!combined.has_duplicates());
        let loc = ctx.complex_types["Tail"];
        let closure = closures.of_definition(&ctx, NodeRef::new(ctx.doc(loc.0), loc.1));
        assert!(closures.reaches(&closure, &(None, "tail".into())));
    }

    #[test]
    fn dec10_default_attribute_closures_respect_version_kind_opt_out_and_same_named_groups() {
        let mut ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" defaultAttributes="Defaults">
          <xs:attributeGroup name="Defaults"><xs:attribute name="defaulted"/></xs:attributeGroup>
          <xs:attributeGroup name="Shared"><xs:attribute name="grouped"/></xs:attributeGroup>
          <xs:complexType name="Shared" defaultAttributesApply="false"><xs:attributeGroup ref="Shared"/><xs:attribute name="own"/></xs:complexType>
          <xs:complexType name="Enabled"><xs:attribute name="enabled"/></xs:complexType>
        </xs:schema>"#,
        );
        for version in [
            crate::xsd::schema_options::SchemaVersion::Xsd10,
            crate::xsd::schema_options::SchemaVersion::Xsd11,
        ] {
            ctx.options =
                crate::xsd::schema_options::SchemaOptions::default().with_version(version);
            let mut closures = AttributeClosures::of_all_names(&ctx);
            for name in ["Shared", "Enabled"] {
                let loc = ctx.complex_types[name];
                let closure = closures.of_definition(&ctx, NodeRef::new(ctx.doc(loc.0), loc.1));
                assert_eq!(
                    closures.reaches(&closure, &(None, "defaulted".into())),
                    version == crate::xsd::schema_options::SchemaVersion::Xsd11
                        && name == "Enabled"
                );
                if name == "Shared" {
                    assert!(closures.reaches(&closure, &(None, "grouped".into())));
                    assert!(closures.reaches(&closure, &(None, "own".into())));
                } else {
                    assert!(closures.reaches(&closure, &(None, "enabled".into())));
                }
            }
            let originals = [
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" defaultAttributes="Defaults"><xs:attributeGroup name="Defaults"><xs:attribute name="defaulted"/></xs:attributeGroup><xs:attributeGroup name="G"><xs:attribute name="original"/></xs:attributeGroup></xs:schema>"#,
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="base.xsd"><xs:attributeGroup name="G"><xs:attributeGroup ref="G"/></xs:attributeGroup></xs:redefine></xs:schema>"#,
            ].into_iter().map(|text| crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(text)).unwrap()).collect();
            let mut redefined = super::super::test_support::empty_ctx(originals);
            redefined
                .loaded_schemas
                .insert("base.xsd".into(), LoadedSchema::Document(0));
            register_top_level(&mut redefined, 0);
            let old_location = redefined.attribute_groups[&expanded_key(None, "G")];
            register_top_level(&mut redefined, 1);
            register_redefinitions(&mut redefined, 1);
            let mut closures = AttributeClosures::of_all_names(&redefined);
            let old = closures.of_definition(
                &redefined,
                NodeRef::new(redefined.doc(old_location.0), old_location.1),
            );
            assert!(closures.reaches(&old, &(None, "original".into())));
            assert!(
                !closures.reaches(&old, &(None, "defaulted".into())),
                "a replaced attribute group never receives a complex type's defaults"
            );
        }
    }

    #[test]
    fn campaign_shared_attribute_tries_skip_shared_subtrees_and_do_not_merge_the_largest_twice() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="G"><xs:attribute name="a"/><xs:attribute name="b"/></xs:attributeGroup></xs:schema>"#,
        );
        let mut closures = AttributeClosures::of_all_names(&ctx);
        let key = expanded_key(None, "G");
        let loc = ctx.attribute_groups[&key];
        let closure = closures.of_group(&ctx, loc, &key);
        MISSING_VISITS.with(|count| count.set(0));
        assert_eq!(
            closures.names_missing_from(&closure, &closure),
            Vec::<CompactString>::new()
        );
        assert_eq!(MISSING_VISITS.with(Cell::get), 1);
        MERGED_CLOSURES.with(|count| count.set(0));
        let combined = closures.combine(&[], Decls::default(), &[Rc::clone(&closure)]);
        assert_eq!(combined.len, 2);
        assert_eq!(MERGED_CLOSURES.with(Cell::get), 0);
        SCANS.with(|count| count.set(0));
        let cached = closures.of_definition(&ctx, NodeRef::new(ctx.doc(loc.0), loc.1));
        assert_eq!(cached.len, 2);
        assert_eq!(SCANS.with(Cell::get), 0);
    }

    #[test]
    fn campaign_attribute_roots_coalesce_distinct_references_to_the_same_cyclic_closure() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="A"><xs:attribute name="a"/><xs:attributeGroup ref="B"/></xs:attributeGroup><xs:attributeGroup name="B"><xs:attribute name="b"/><xs:attributeGroup ref="A"/></xs:attributeGroup><xs:complexType name="C"><xs:attributeGroup ref="A"/><xs:attributeGroup ref="B"/></xs:complexType></xs:schema>"#,
        );
        let mut closures = AttributeClosures::of_all_names(&ctx);
        let loc = ctx.complex_types["C"];
        let root = NodeRef::new(ctx.doc(loc.0), loc.1);
        let closure = closures.of_roots(&ctx, &[root], None);
        assert_eq!(closure.len, 2);
        assert_eq!(LAST_REACHED.with(Cell::get), 1);
    }

    fn context(xml: &str) -> Ctx {
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(xml),
        )
        .unwrap();
        let mut ctx = super::super::test_support::empty_ctx(vec![doc]);
        register_top_level(&mut ctx, 0);
        ctx
    }

    #[test]
    fn campaign_redefinition_walk_agreement_requires_each_self_reference_to_share_namespace() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;

        for (reference, expected) in [("m:G", false), ("m:A", true)] {
            let original = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" targetNamespace="urn:original"><xs:attributeGroup name="G"/></xs:schema>"#
            );
            let replacement = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:m="urn:replacement" targetNamespace="urn:replacement"><xs:attributeGroup name="A"/><xs:redefine schemaLocation="base.xsd"><xs:attributeGroup name="G"><xs:attributeGroup ref="{reference}"/></xs:attributeGroup></xs:redefine></xs:schema>"#
            );
            let docs = [&original, &replacement]
                .into_iter()
                .map(|source| ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
                .collect();
            let mut ctx = super::super::test_support::empty_ctx(docs);
            ctx.doc_effective_ns =
                vec![Some("urn:original".into()), Some("urn:replacement".into())];
            ctx.loaded_schemas
                .insert("base.xsd".into(), LoadedSchema::Document(0));
            register_top_level(&mut ctx, 0);
            register_top_level(&mut ctx, 1);
            register_redefinitions(&mut ctx, 1);
            assert_eq!(ctx.attribute_groups.len(), 3);
            assert_eq!(
                AttributeClosures::find_walks_agree(&ctx),
                expected,
                "{reference}"
            );
        }
    }

    #[test]
    fn campaign_tracking_counts_only_named_attribute_declarations_and_references() {
        use core::fmt::Write as _;
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="a"/><xs:attribute name="once"/><xs:attributeGroup name="A"><xs:attribute ref="a"/><xs:attribute/><xs:attributeGroup ref="B"/></xs:attributeGroup><xs:attributeGroup name="B"><xs:attribute ref="a"/><xs:attribute/><xs:attributeGroup ref="A"/></xs:attributeGroup></xs:schema>"#,
        );
        for closures in [
            AttributeClosures::tracking(&ctx, false, 2),
            AttributeClosures::new(&ctx, false),
        ] {
            assert_eq!(closures.locals, ["a"]);
            assert_eq!(closures.bits, 0);
        }
        for count in [0_u32, 1, 2, 3, 4, 7, 8, 9, 16, 17] {
            let mut xml = format!(r#"<xs:schema xmlns:xs="{XSD_NS}">"#);
            for index in 0..count {
                write!(xml, "<xs:attribute name='a{index}'/>").unwrap();
            }
            xml.push_str("</xs:schema>");
            let ctx = context(&xml);
            let closures = AttributeClosures::tracking(&ctx, false, 1);
            let width = if count < 2 {
                0
            } else {
                u32::try_from(format!("{:b}", count - 1).len()).unwrap()
            };
            assert_eq!(closures.bits, width);
            assert_eq!(closures.locals.len(), usize::try_from(count).unwrap());
        }
    }

    #[test]
    fn latest_name_trie_preserves_ids_new_names_and_duplicate_filtering() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="a"/><xs:attribute name="b"/></xs:schema>"#,
        );
        let a = ctx.attributes["a"];
        let b = ctx.attributes["b"];
        let (one, added) = NameTrie::insert(None, 1, 2, a).unwrap();
        assert!(added);
        let (two, added) = NameTrie::insert(Some(&one), 3, 2, b).unwrap();
        assert!(added);
        let (duplicate, added) = NameTrie::insert(Some(&two), 1, 2, b).unwrap();
        assert!(!added);
        assert!(!two.duplicated);
        assert!(duplicate.duplicated);
        assert!(NameTrie::insert(Some(&duplicate), 1, 2, a).is_none());
        assert!(NameTrie::insert(Some(&duplicate), 1, 2, b).is_none());
        for (only_duplicates, expected) in [(false, vec![1, 3]), (true, vec![1])] {
            let mut found = Vec::new();
            NameTrie::for_each(
                Some(&duplicate),
                2,
                0,
                only_duplicates,
                &mut |id, declarations| {
                    found.push(id);
                    assert_eq!(declarations.iter().count(), if id == 1 { 2 } else { 1 });
                },
            );
            assert_eq!(found, expected);
        }
    }

    #[test]
    fn latest_attribute_tracking_ignores_annotations_without_abandoning_other_roots() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="A"><xs:attribute name="x"/><xs:attribute name="y"/></xs:attributeGroup><xs:annotation><xs:appinfo><xs:attribute name="x"/><xs:attribute name="hidden"/><xs:attribute name="hidden"/></xs:appinfo></xs:annotation><xs:attributeGroup name="B"><xs:attribute name="y"/></xs:attributeGroup></xs:schema>"#,
        );
        assert_eq!(
            AttributeClosures::tracking(&ctx, false, 2).locals,
            vec!["y"]
        );
    }

    #[test]
    fn latest_attribute_sccs_keep_nested_lowlinks_cached_successors_and_component_boundaries() {
        let ctx = context(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="A"><xs:attribute name="a"/><xs:attributeGroup ref="B"/><xs:attributeGroup ref="E"/></xs:attributeGroup><xs:attributeGroup name="B"><xs:attribute name="b"/><xs:attributeGroup ref="C"/></xs:attributeGroup><xs:attributeGroup name="C"><xs:attribute name="c"/><xs:attributeGroup ref="A"/><xs:attributeGroup ref="D"/></xs:attributeGroup><xs:attributeGroup name="D"><xs:attribute name="d"/></xs:attributeGroup><xs:attributeGroup name="E"><xs:attribute name="e"/><xs:attributeGroup ref="D"/></xs:attributeGroup></xs:schema>"#,
        );
        let mut closures = AttributeClosures::of_all_names(&ctx);
        let key = expanded_key(None, "A");
        let a = closures.of_group(&ctx, ctx.attribute_groups[&key], &key);
        for (name, expected) in [
            ("A", vec!["a", "b", "c", "d", "e"]),
            ("B", vec!["a", "b", "c", "d", "e"]),
            ("C", vec!["a", "b", "c", "d", "e"]),
            ("D", vec!["d"]),
            ("E", vec!["d", "e"]),
        ] {
            let key = expanded_key(None, name);
            let closure = closures.of_group(&ctx, ctx.attribute_groups[&key], &key);
            let mut names = Vec::new();
            NameTrie::for_each(
                closure.names.as_ref(),
                closures.bits,
                0,
                false,
                &mut |id, _| {
                    names.push(closures.local(id).unwrap());
                },
            );
            assert_eq!(names, expected, "{name}");
            assert_eq!(closure.len, expected.len(), "{name}");
            if matches!(name, "A" | "B" | "C") {
                assert!(Rc::ptr_eq(&a, &closure));
            }
        }
    }
}

/// Up to two distinct declarations: enough to tell "declared once" from "declared more than once".
#[derive(Clone, Copy, Default)]
struct Decls([Option<Loc>; 2]);

impl Decls {
    /// Add `decl`, returning whether that changed the set.
    fn insert(&mut self, decl: Loc) -> bool {
        match self.0 {
            [None, _] => self.0[0] = Some(decl),
            [Some(first), None] if first != decl => self.0[1] = Some(decl),
            _ => {
                return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
            }
        }
        true
    }

    fn is_full(&self) -> bool {
        self.0[1].is_some()
    }

    fn iter(self) -> impl Iterator<Item = Loc> {
        self.0.into_iter().flatten()
    }
}

/// A persistent binary trie from a contested-name id to its declarations, branching on the id's
/// bits from the most significant down. Leaves sit at depth [`AttributeClosures::bits`] and use
/// only `decls`; branches use only `children`.
#[derive(Default)]
struct NameTrie {
    children: [Option<Rc<Self>>; 2],
    decls: Decls,
    /// Whether some leaf in this subtree holds two declarations.
    duplicated: bool,
}

impl NameTrie {
    /// The trie with `decl` added under `id`, or `None` when it already held it (or two others).
    /// The `bool` is whether `id` had no entry before.
    fn insert(node: Option<&Rc<Self>>, id: u32, level: u32, decl: Loc) -> Option<(Rc<Self>, bool)> {
        let mut next = node.map_or_else(Self::default, |n| Self {
            children: n.children.clone(),
            decls: n.decls,
            duplicated:
                // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "Both leaf and branch insertion overwrite duplicated before returning; an unchanged insertion discards this temporary copy")]
                n.duplicated,
        });
        let added = if level == 0 {
            if !next.decls.insert(decl) {
                return None;
            }

            next.duplicated = next.decls.is_full();
            node.is_none()
        } else {
            let bit = usize::from((id >> (level - 1)) & 1 == 1);
            let (child, added) = Self::insert(next.children[bit].as_ref(), id, level - 1, decl)?;
            next.children[bit] = Some(child);
            next.duplicated = next.children.iter().flatten().any(|c| c.duplicated);
            added
        };
        Some((Rc::new(next), added))
    }

    fn contains(mut node: Option<&Rc<Self>>, id: u32, mut level: u32) -> bool {
        while let Some(current) = node {
            if level == 0 {
                return true;
            }
            let bit = usize::from((id >> (level - 1)) & 1 == 1);
            node = current.children[bit].as_ref();
            level -= 1;
        }
        false
    }

    /// Call `f` with each id under `node` that has no entry under `other`, in id order, skipping
    /// the subtrees the two tries share.
    fn for_each_missing(
        node: Option<&Rc<Self>>,
        other: Option<&Rc<Self>>,
        level: u32,
        id: u32,
        f: &mut dyn FnMut(u32),
    ) {
        #[cfg(test)]
        latest_tests::MISSING_VISITS.with(|count| count.set(count.get() + 1));
        let Some(node) = node else {
            return;
        };
        if other.is_some_and(|other| Rc::ptr_eq(node, other)) {
            return;
        }
        if level == 0 {
            if other.is_none() {
                f(id);
            }
            return;
        }
        for (bit, child) in node.children.iter().enumerate() {
            Self::for_each_missing(
                child.as_ref(),
                other.and_then(|other| other.children[bit].as_ref()),
                level - 1,
                (id << 1) | u32::from(bit == 1),
                f,
            );
        }
    }

    fn for_each(
        node: Option<&Rc<Self>>,
        level: u32,
        id: u32,
        only_duplicated: bool,
        f: &mut dyn FnMut(u32, Decls),
    ) {
        let Some(node) = node else {
            return;
        };
        if only_duplicated && !node.duplicated {
            return;
        }
        if level == 0 {
            f(id, node.decls);
            return;
        }
        for (bit, child) in node.children.iter().enumerate() {
            let bit = u32::from(bit == 1);
            Self::for_each(
                child.as_ref(),
                level - 1,
                (id << 1) | bit,
                only_duplicated,
                f,
            );
        }
    }
}

/// Every attribute declaration reachable from one definition: the contested names among them with
/// up to two declarations each, and up to two `xs:ID`-typed declarations (counted only for XSD 1.0).
#[derive(Clone, Default)]
pub(super) struct AttributeClosure {
    names: Option<Rc<NameTrie>>,
    len: usize,
    ids: Decls,
}

impl AttributeClosure {
    /// The number of `xs:ID`-typed attribute declarations reachable, capped at two.
    pub(super) fn id_count(&self) -> usize {
        self.ids.iter().count()
    }

    /// Whether some tracked name is reached through two distinct declarations.
    pub(super) fn has_duplicates(&self) -> bool {
        self.names.as_ref().is_some_and(|names| names.duplicated)
    }
}

/// One definition's own contribution: its attribute declarations and the attribute groups it refers
/// to.
#[derive(Default)]
struct Scan {
    names: Vec<(u32, Loc)>,
    ids: Decls,
    /// Each resolved reference, with the key it was resolved under (`None` for the original
    /// definition a redefinition's self-reference denotes).
    successors: Vec<(Loc, Option<String>)>,
}

/// Memoized [`AttributeClosure`]s for the schema's attribute groups.
pub(super) struct AttributeClosures {
    /// Each tracked expanded attribute name, numbered in order. These are the names declared more
    /// than once anywhere in the schema, since only these can ever be duplicates, or every declared
    /// name for [`Self::of_all_names`].
    contested: BTreeMap<(Option<CompactString>, CompactString), u32>,
    /// The local name of each contested id, for messages.
    locals: Vec<CompactString>,
    /// The bit width of a contested id: the depth of every [`NameTrie`].
    bits: u32,
    count_ids: bool,
    by_group: BTreeMap<Loc, Rc<AttributeClosure>>,
    /// Whether [`collect_attribute_names`] walks reach exactly the bodies these closures do. See
    /// [`Self::walks_agree`].
    walks_agree: bool,
}

fn tracked_name_id(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn tracked_name_bits(count: usize) -> u32 {
    u32::try_from(count).map_or(u32::BITS, |n| {
        u32::BITS - n.saturating_sub(1).leading_zeros()
    })
}

impl AttributeClosures {
    pub(super) fn new(ctx: &Ctx, count_ids: bool) -> Self {
        Self::tracking(ctx, count_ids, 2)
    }

    /// Closures that track every declared attribute name, so they tell which names a definition
    /// reaches and not only which it reaches twice.
    pub(super) fn of_all_names(ctx: &Ctx) -> Self {
        let mut closures = Self::tracking(
            ctx,
            // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="The only production consumers of all-name closures query names, missing names, reachability, and duplicate names. Extra bounded ID-type tracking is pure and its separate ids field is never read by those consumers.")]
            false,
            // #[gamma::skip(literal.int_decrement, tag="equivalent", reason="The counts map creates an entry only when incrementing it for a declaration, so every retained count is at least one; thresholds zero and one admit exactly the same names.")]
            1,
        );
        closures.walks_agree = Self::find_walks_agree(ctx);
        closures
    }

    /// Track the names declared at least `min_declarations` times.
    fn tracking(ctx: &Ctx, count_ids: bool, min_declarations: u8) -> Self {
        let mut counts: BTreeMap<(Option<CompactString>, CompactString), u8> = BTreeMap::new();
        for doc in ctx.docs.iter().map(Box::as_ref) {
            let mut pending: Vec<SchemaRef<'_>> = doc
                .root()
                .child_elements()
                .map(crate::dom::ElementRef::as_node)
                .collect();
            while let Some(node) = pending.pop() {
                if is_xsd(node, "annotation") {
                    continue;
                }
                if is_xsd(node, "attribute")
                    && (attr(node, "name").is_some() || attr(node, "ref").is_some())
                {
                    let count = counts
                        .entry(attribute_expanded_name(node, ctx))
                        .or_default();
                    *count = count.saturating_add(1);
                }
                pending.extend(xsd_children(node));
            }
        }
        let mut contested = BTreeMap::new();
        let mut locals = Vec::new();
        for (name, count) in counts {
            if count >= min_declarations {
                let id = tracked_name_id(locals.len());
                locals.push(name.1.clone());
                let _ = contested.insert(name, id);
            }
        }
        let bits = tracked_name_bits(locals.len());
        Self {
            contested,
            locals,
            bits,
            count_ids,
            by_group: BTreeMap::new(),
            walks_agree: false,
        }
    }

    /// Whether a [`collect_attribute_names`] walk from any bodies reaches exactly the bodies
    /// [`Self::of_roots`] does from them, expanding each at most once. Set only by
    /// [`Self::of_all_names`].
    pub(super) const fn walks_agree(&self) -> bool {
        self.walks_agree
    }

    /// The walk finds a redefinition's self-reference only among its direct children and resolves
    /// each name to one body, so it agrees with the closures when no registered redefinition nests
    /// content under a derivation wrapper and every self-referencing redefinition's original shares
    /// its registration key (so the original is never itself registered, and two redefinitions
    /// never share an original). No body is registered twice: its key is its document's effective
    /// namespace and its own name.
    fn find_walks_agree(ctx: &Ctx) -> bool {
        ctx.attribute_groups.iter().all(|(key, &loc)| {
            let node = NodeRef::new(ctx.doc(loc.0), loc.1);
            let Some(redefine) = node
                .parent()
                .filter(|p| matches!(p.local_name(), Some("redefine" | "override")))
            else {
                return true;
            };
            let mut self_reference = false;
            for child in xsd_children(node) {
                match child.local_name() {
                    Some("complexContent" | "simpleContent" | "restriction" | "extension") => {
                        return false;
                    }
                    Some("attributeGroup") => {
                        self_reference |= attr(child, "ref").is_some_and(|reference| {
                            component_reference_key(ctx, child, &reference) == *key
                        });
                    }
                    _ => {}
                }
            }
            !self_reference
                || (
                    // #[gamma::skip(logical.and_remove_left, tag="equivalent", reason="register_top_level, register_redefinitions and register_overrides each insert an attribute-group location under expanded_key(effective_namespace, the same raw name attribute). No production registration rewrites that local name, so the equality is true for every retained location; removing it changes no walk-agreement decision or resource charge.")]
                    attr(node, "name").as_deref() == Some(key_local(key))
                        && redefine_original_doc(ctx, redefine).is_none_or(|original| {
                            ctx.effective_ns(original) == ctx.effective_ns(loc.0)
                        })
                )
        })
    }

    /// The closure of `roots` and every body they reach, following each reference but those to
    /// `skip`. Unlike [`Self::of_definition`], a root's references to its own name are followed.
    pub(super) fn of_roots(
        &mut self,
        ctx: &Ctx,
        roots: &[SchemaRef<'_>],
        skip: Option<&str>,
    ) -> AttributeClosure {
        let mut names = Vec::new();
        let mut reached: Vec<Rc<AttributeClosure>> = Vec::new();
        for &root in roots {
            let scan = self.scan(ctx, root, None);
            names.extend(scan.names);
            for (target, key) in scan.successors {
                if let Some(key) = key
                    && Some(key.as_str()) != skip
                {
                    let closure = self.of_group(ctx, target, &key);
                    if !reached.iter().any(|seen| Rc::ptr_eq(seen, &closure)) {
                        reached.push(closure);
                    }
                }
            }
        }
        // Only `of_all_names` closures reach here, and they do not count IDs.
        self.combine(&names, Decls::default(), &reached)
    }

    /// Whether `closure` reaches a declaration of the tracked attribute name `name`.
    pub(super) fn reaches(
        &self,
        closure: &AttributeClosure,
        name: &(Option<CompactString>, CompactString),
    ) -> bool {
        self.contested
            .get(name)
            .is_some_and(|&id| NameTrie::contains(closure.names.as_ref(), id, self.bits))
    }

    /// The local name of every tracked attribute name `closure` reaches and `other` does not, in
    /// expanded-name order.
    pub(super) fn names_missing_from(
        &self,
        closure: &AttributeClosure,
        other: &AttributeClosure,
    ) -> Vec<CompactString> {
        let mut names = Vec::new();
        NameTrie::for_each_missing(
            closure.names.as_ref(),
            other.names.as_ref(),
            self.bits,
            0,
            &mut |id| names.extend(self.local(id)),
        );
        names
    }

    /// The closure of `node`, a complex type or a top-level attribute group, as the duplicate
    /// attribute checks see it: an attribute group never re-enters its own name, and an XSD 1.1
    /// complex type also reaches the schema's default attribute group unless it opts out.
    pub(super) fn of_definition(&mut self, ctx: &Ctx, node: SchemaRef<'_>) -> AttributeClosure {
        let doc = node.document();
        let own_key = if is_xsd(node, "attributeGroup") {
            attr(node, "name")
                .map(|name| expanded_key(ctx.effective_ns_of_doc(doc).as_deref(), name.trim()))
        } else {
            None
        };
        let loc = ctx.doc_index(doc).map(|index| (index, node.handle()));
        if let Some(key) = &own_key
            && let Some(loc) = loc
            && ctx.attribute_groups.get(key) == Some(&loc)
        {
            return AttributeClosure::clone(&self.of_group(ctx, loc, key));
        }
        // A complex type, or an attribute group another definition of its name replaced.
        // Without a registration key the scan resolves every successor under its own key.
        let scan = self.scan(ctx, node, None);
        let default_group = if ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11
            && is_xsd(node, "complexType")
            && xsd_boolean(attr(node, "defaultAttributesApply").as_deref()) != Some(false)
            && let Some(root) = doc
                .root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node)
            && let Some(group) = attr(root, "defaultAttributes")
        {
            let key = component_reference_key(ctx, root, &group);
            ctx.attribute_groups.get(&key).map(|&target| (target, key))
        } else {
            None
        };
        let reached: Vec<_> = scan
            .successors
            .into_iter()
            .filter_map(|(target, key)| {
                Some((
                    target,
                    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="This scan is invoked with no redefinition key. Its ordinary attributeGroup edges always carry Some(key); the sole None edge is added only when scan itself receives Some(key).")]
                    key?,
                ))
            })
            .filter(|(_, key)| own_key.as_ref() != Some(key))
            .chain(default_group)
            .map(|(target, key)| self.of_group(ctx, target, &key))
            .collect();
        self.combine(&scan.names, scan.ids, &reached)
    }

    /// The local name of every contested attribute name `closure` reaches more than once, in id
    /// order.
    pub(super) fn duplicated_names(&self, closure: &AttributeClosure) -> Vec<CompactString> {
        let mut names = Vec::new();
        NameTrie::for_each(closure.names.as_ref(), self.bits, 0, true, &mut |id, _| {
            names.extend(self.local(id));
        });
        names
    }

    /// The local name of the tracked attribute name numbered `id`.
    fn local(&self, id: u32) -> Option<CompactString> {
        usize::try_from(id)
            .ok()
            .and_then(|id| self.locals.get(id))
            .cloned()
    }

    /// The closure of the registered attribute group at `loc` (registered under `key`), computing
    /// it and every group it reaches with Tarjan's strongly-connected-components algorithm.
    fn of_group(&mut self, ctx: &Ctx, loc: Loc, key: &str) -> Rc<AttributeClosure> {
        struct Visit {
            loc: Loc,
            scan: Scan,
            index: usize,
            lowlink: usize,
        }
        if let Some(closure) = self.by_group.get(&loc) {
            return Rc::clone(closure);
        }
        let mut visits: Vec<Visit> = Vec::new();
        let mut visit_of: BTreeMap<Loc, usize> = BTreeMap::new();
        let mut stack: Vec<usize> = Vec::new();
        // (visit, next successor position)
        let mut frames: Vec<(usize, usize)> = Vec::new();
        let start = |closures: &Self, visits: &mut Vec<Visit>, loc: Loc, key: Option<&str>| {
            let node = NodeRef::new(ctx.doc(loc.0), loc.1);
            let index = visits.len();
            visits.push(Visit {
                loc,
                scan: closures.scan(ctx, node, key),
                index,
                lowlink: index,
            });
            index
        };
        let root = start(self, &mut visits, loc, Some(key));
        let _ = visit_of.insert(loc, root);
        stack.push(root);
        frames.push((root, 0));
        while let Some(frame) = frames.last_mut() {
            let (visit, position) = *frame;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting successor advancement repeats the same attribute-group edge")]
            frame.1 +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero successor advance repeats the same attribute-group edge")]
                1;
            if let Some((target, target_key)) = visits[visit].scan.successors.get(position).cloned()
            {
                if self.by_group.contains_key(&target) {
                    continue;
                }
                // A visited group not yet summarized is still on the stack: a component is
                // summarized as soon as it leaves the stack.
                if let Some(&seen) = visit_of.get(&target) {
                    visits[visit].lowlink = visits[visit].lowlink.min(visits[seen].index);
                } else {
                    let next = start(self, &mut visits, target, target_key.as_deref());
                    let _ = visit_of.insert(target, next);
                    stack.push(next);
                    frames.push((next, 0));
                }
                continue;
            }
            let _ = frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                visits[parent].lowlink = visits[parent].lowlink.min(visits[visit].lowlink);
            }
            if visits[visit].lowlink != visits[visit].index {
                continue;
            }
            let mut members = Vec::new();
            while let Some(member) = stack.pop() {
                members.push(member);
                if member == visit {
                    break;
                }
            }
            let mut names = Vec::new();
            let mut ids = Decls::default();
            let mut reached: Vec<Rc<AttributeClosure>> = Vec::new();
            for &member in &members {
                let scan = mem::take(&mut visits[member].scan);
                names.extend(scan.names);
                for id in scan.ids.iter() {
                    let _ = ids.insert(id);
                }
                for (target, _) in scan.successors {
                    if let Some(closure) = self.by_group.get(&target)
                        && !reached.iter().any(|seen| Rc::ptr_eq(seen, closure))
                    {
                        reached.push(Rc::clone(closure));
                    }
                }
            }
            let closure = Rc::new(self.combine(&names, ids, &reached));
            for member in members {
                let _ = self
                    .by_group
                    .insert(visits[member].loc, Rc::clone(&closure));
            }
        }
        self.by_group.get(&loc).map_or_else(Rc::default, Rc::clone)
    }

    /// `node`'s own attribute declarations and resolved `attributeGroup` references, looking through
    /// derivation wrappers. A redefinition registered under `key` that refers to itself also reaches
    /// the original definition it replaces.
    fn scan(&self, ctx: &Ctx, node: SchemaRef<'_>, key: Option<&str>) -> Scan {
        #[cfg(test)]
        latest_tests::SCANS.with(|count| count.set(count.get() + 1));
        let doc = node.document();
        let index = ctx.doc_index(doc).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Both sentinels exceed every materializable nonzero-sized document-vector index; this opaque identity component is never dereferenced or used arithmetically.")]
            usize::MAX,
        );
        let mut scan = Scan::default();
        let mut pending = vec![xsd_children(node)];
        while let Some(mut children) = pending.pop() {
            let Some(child) = children.next() else {
                continue;
            };
            pending.push(children);
            match child.local_name() {
                Some("attribute") => {
                    let decl = (index, child.handle());
                    if (attr(child, "name").is_some() || attr(child, "ref").is_some())
                        && let Some(&id) = self.contested.get(&attribute_expanded_name(child, ctx))
                    {
                        scan.names.push((id, decl));
                    }
                    if self.count_ids
                        && let Some(ty) = attr(child, "type")
                        && type_derived_from_id(ctx, child, ty.trim())
                    {
                        let _ = scan.ids.insert(decl);
                    }
                }
                Some("attributeGroup") => {
                    if let Some(reference) = attr(child, "ref") {
                        let target_key = component_reference_key(ctx, child, &reference);
                        if let Some(&target) = ctx.attribute_groups.get(&target_key) {
                            scan.successors.push((target, Some(target_key)));
                        }
                    }
                }
                Some("complexContent" | "simpleContent" | "restriction" | "extension") => {
                    pending.push(xsd_children(child));
                }
                _ => {}
            }
        }
        // A redefinition's self-reference denotes the original definition (XSTS
        // Attribute_w3c/attQ011, attQ017).
        if let Some(key) = key
            && let Some(redefine) = node
                .parent()
                .filter(|p| matches!(p.local_name(), Some("redefine" | "override")))
            && scan
                .successors
                .iter()
                .any(|(_, target)| target.as_deref() == Some(key))
            && let Some(original_doc) = redefine_original_doc(ctx, redefine)
            && let Some(original) =
                top_level_definition(ctx, original_doc, "attributeGroup", key_local(key))
        {
            scan.successors
                .push(((original_doc, original.handle()), None));
        }
        scan
    }

    /// The closure of declarations `names`/`ids` together with every closure in `reached`, extending
    /// the largest of them in place of copying it.
    fn combine(
        &self,
        names: &[(u32, Loc)],
        ids: Decls,
        reached: &[Rc<AttributeClosure>],
    ) -> AttributeClosure {
        #[cfg(test)]
        latest_tests::LAST_REACHED.with(|count| count.set(reached.len()));
        let largest = reached
            .iter()
            .enumerate()
            .max_by_key(|(_, closure)| closure.len)
            .map(|(i, _)| i);
        let mut closure = largest.map_or_else(AttributeClosure::default, |i| {
            AttributeClosure::clone(&reached[i])
        });
        for (i, other) in reached.iter().enumerate() {
            if Some(i) == largest {
                continue;
            }
            #[cfg(test)]
            latest_tests::MERGED_CLOSURES.with(|count| count.set(count.get() + 1));
            NameTrie::for_each(
                other.names.as_ref(),
                self.bits,
                // #[gamma::skip(literal.int_increment, tag="equivalent", reason="for_each shifts this seed left once per trie level. Its sole consumer insert examines only the low self.bits bits, so the extra high seed bit is ignored (and is shifted out when bits is 32). Declaration IDs and trie paths are unchanged.")]
                0,
                false,
                &mut |id, decls| {
                    for decl in decls.iter() {
                        self.insert(&mut closure, id, decl);
                    }
                },
            );
            for id in other.ids.iter() {
                let _ = closure.ids.insert(id);
            }
        }
        for &(id, decl) in names {
            self.insert(&mut closure, id, decl);
        }
        for id in ids.iter() {
            let _ = closure.ids.insert(id);
        }
        closure
    }

    fn insert(&self, closure: &mut AttributeClosure, id: u32, decl: Loc) {
        if let Some((names, added)) = NameTrie::insert(closure.names.as_ref(), id, self.bits, decl)
        {
            closure.names = Some(names);
            closure.len += usize::from(added);
        }
    }
}
