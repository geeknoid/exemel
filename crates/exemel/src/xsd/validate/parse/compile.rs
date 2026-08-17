//! Schema compilation entry points and document-level attribute checks.

use super::*;
use alloc::borrow::Cow;
use alloc::vec;
use core::iter;

/// Compile the main schema (plus any resolvable `include`/`import`/`redefine`d documents) into a
/// [`Schema`]. Returns an error string only if the main document is not a well-formed `xs:schema`.
#[cfg(test)]
pub(crate) fn compile(
    main_xsd: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<Schema, String> {
    compile_with_options(
        main_xsd,
        resolver,
        crate::xsd::schema_options::SchemaOptions::default(),
    )
}

#[cfg(test)]
pub(crate) fn compile_with_options(
    main_xsd: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
    options: crate::xsd::schema_options::SchemaOptions,
) -> Result<Schema, String> {
    compile_with_options_and_hints(main_xsd, resolver, options, &[])
}

/// Like [`compile_with_options`], additionally seeding the loaded-document set with the schema
/// documents an instance points to via `xsi:schemaLocation` (`instance_hints` = `(namespace,
/// location)` pairs). A hint is loaded only when no already-loaded document supplies its namespace,
/// so components an instance references but the main schema does not directly import become
/// available (XSD; XSTS `Wildcards_w3c/wildO*`, `Particles_w3c`).
#[cfg(test)]
pub(in crate::xsd::validate) fn compile_with_options_and_hints(
    main_xsd: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
    options: crate::xsd::schema_options::SchemaOptions,
    instance_hints: &[(Option<String>, String)],
) -> Result<Schema, String> {
    let mut loading = DocumentLoading::new(main_xsd)?;
    loading.set_version(options.version());
    supply_all(&mut loading, resolver);

    // Seed additional documents from the instance's schemaLocation hints, but only for namespaces
    // no loaded document already supplies (so the main schema and its imports are never re-loaded).
    let loaded_ns: Vec<Option<String>> = loading
        .docs
        .iter()
        .map(|d| {
            d.root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node)
                .and_then(|r| attr(r, "targetNamespace"))
                .map(|s| s.to_string())
        })
        .collect();
    for (ns, loc) in instance_hints {
        let key = document_loading::canonical_location(None, loc);
        if loading.loaded_schemas.contains_key(key.as_str()) || loaded_ns.iter().any(|n| n == ns) {
            continue;
        }
        // An instance hint is not a chameleon include: a no-namespace hinted document keeps the
        // absent namespace (XSTS Wildcards_w3c/wildG031).
        loading.enqueue_hint(loc);
    }
    supply_all(&mut loading, resolver);
    compile_loaded(loading, options)
        .map(|(schema, _upa_prechecked)| schema)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn supply_all(loading: &mut DocumentLoading, resolver: &dyn Fn(&str) -> Option<String>) {
    while loading.next_request().is_some() {
        if loading.pending_copy() {
            loading.supply_copy();
            continue;
        }
        let answer = loading.pending_location().and_then(resolver);
        loading.supply(answer);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one compilation context owns declarations, parse caches, and resource state"
)]
pub(crate) fn compile_loaded(
    loading: DocumentLoading,
    options: crate::xsd::schema_options::SchemaOptions,
) -> Result<(Schema, bool), crate::xsd::CompilationError> {
    let DocumentLoading {
        docs,
        doc_effective_ns,
        loaded_schemas,
        namespace_copies,
        load_errors,
        load_error_context,
        target_ns,
        attribute_form_qualified,
        ..
    } = loading;
    let imports_present = docs.iter().any(|d| {
        d.root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .is_some_and(|r| xsd_children(r).any(|c| is_xsd(c, "import")))
    });
    let namespaceless_import = any_namespaceless_import(&docs);
    let mut ctx = Ctx {
        docs,
        regex_scratch: RefCell::new(super::super::regex::MatchScratch::default()),
        value_work: Cell::new(crate::xsd::validate::schema::DEFAULT_VALIDATION_WORK_LIMIT),
        enumeration_namespace_pool: RefCell::default(),
        loaded_schemas,
        namespace_copies,
        doc_effective_ns,
        target_ns: target_ns.clone(),
        attribute_form_qualified,
        elements: BTreeMap::new(),
        elements_ns: BTreeMap::new(),
        attributes: BTreeMap::new(),
        attributes_ns: BTreeMap::new(),
        groups: BTreeMap::new(),
        attribute_groups: BTreeMap::new(),
        complex_types: BTreeMap::new(),
        simple_types: BTreeMap::new(),
        complex_types_ns: BTreeMap::new(),
        simple_types_ns: BTreeMap::new(),
        notations: BTreeSet::new(),
        notations_ns: BTreeSet::new(),
        imports_present,
        type_locals_unambiguous: OnceCell::new(),
        namespaceless_import,
        depth: Cell::new(0),
        depth_exhausted: Cell::new(false),
        group_depth_exhausted: Cell::new(false),
        parsing: RefCell::new(Vec::new()),
        options,
        errors: RefCell::new(load_errors),
        error_context: RefCell::new(load_error_context),
        ic_index: RefCell::new(None),
        attribute_closures: RefCell::new(None),
        redefine_attribute_closures: RefCell::new(None),
        default_open_content: RefCell::new(BTreeMap::new()),
        top_level_definitions: RefCell::new(BTreeMap::new()),
        substitution_forest: OnceCell::new(),
        substitution_ancestry: RefCell::new(BTreeMap::new()),
        complex_type_cache: RefCell::new(BTreeMap::new()),
        simple_type_cache: RefCell::new(BTreeMap::new()),
        model_pool: ModelPool::default(),
        type_peak_depth: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This private peak counter is written during compilation but never read by the compilation result or any public behavior")]
            0,
        ),
        type_cycle_failures: Cell::new(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This private diagnostic counter is written during compilation but never read by the compilation result or any public behavior")]
            0,
        ),
        component_expansions: Cell::new(0),
        regex_instructions: Cell::new(0),
        regex_table_work: Cell::new(0),
        regex_cache: RefCell::new(BTreeMap::new()),
        resource_failure: Cell::new(None),
    };
    // Register plain top-level components. The expanded-name tables (`*_ns`, `groups`,
    // `attribute_groups`) keep components from different namespaces apart; in the local-name
    // tables, and for a same-namespace duplicate (itself a schema error), the document registered
    // last wins. Redefinitions and overrides are registered afterwards, so they replace the plain
    // components.
    let doc_count = ctx.docs.len();
    for idx in 0..doc_count {
        register_top_level(&mut ctx, idx);
    }
    // A final pass registers xs:redefine/xs:override children (they win over the base document).
    // Process deepest-first (reverse of the breadth-first load order) so that when a redefine chain
    // re-redefines the same component (A redefines B which redefines C's `B`), the *outermost*
    // (nearest the main document) redefinition is inserted last and wins — it is the final component
    // every reference resolves to (XSTS SimpleType_w3c/stZ033, Additional_w3c/addB030).
    for idx in (0..doc_count).rev() {
        register_redefinitions(&mut ctx, idx);
    }
    // Overrides are applied deepest-first so a nearer document's override wins over a nested one's:
    // when schema A overrides B which overrides C, A's replacement of a component must take
    // precedence over B's (XSTS Override/over009). Documents load breadth-first from the main
    // (index 0), so processing in reverse index order applies the main's overrides last.
    for idx in (0..doc_count).rev() {
        register_overrides(&mut ctx, idx);
    }

    let mut schema = build_schema(&ctx, target_ns.clone());
    #[cfg(test)]
    tests::record_compile_work(0, ctx.component_expansions.get());
    if ctx.charge_expansions(schema.substitutions.values().map(BTreeSet::len).sum()) {
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The optional substitution index and its graph fallback answer the same transitive membership queries; construction and particle charges outside this assignment remain unchanged")]
        schema.preparation.substitutions =
            super::super::substitution_index::SubstitutionIndex::new(&schema.substitutions)
                .map(Rc::new);
        charge_substitution_particles(&ctx, &schema);
    }
    #[cfg(test)]
    tests::record_compile_work(1, ctx.component_expansions.get());
    if ctx.resource_exhausted() {
        return compilation_result(
            &ctx, schema,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "compilation_result checks the three flags that define resource_exhausted and returns Err(ResourceLimit) before reading upa_prechecked.")]
            false,
        );
    }
    #[cfg(test)]
    tests::record_compile_work(2, ctx.component_expansions.get());
    check_reserved_xsi_namespace(&ctx, target_ns.as_deref(), attribute_form_qualified);
    check_value_constraints(&ctx, &schema);
    check_override_duplicates(&ctx);
    check_open_content_schema(&ctx);
    check_default_attributes(&ctx);
    check_schema_attribute_values(&ctx);
    check_includes(&ctx);
    check_imports(&ctx);
    check_attribute_group_cycles(&ctx);
    check_group_cycles(&ctx);
    check_substitution_group_cycles(&ctx);
    check_type_cycles(&ctx);
    check_simple_type_cycles(&ctx);
    check_redefine(&ctx);
    // The exact Glushkov UPA check on content models also gates the schema verdict (not just
    // instance validation). It runs only when no schema document contains redefine or override.
    // It is substitution-group-aware: check_upa honours abstract-member exclusion (XSD 1.0) and the
    // element-over-wildcard priority (XSD 1.1), so it is FN-safe on substitution groups.
    let upa_checked = !ctx.resource_exhausted() && schema_upa_check_is_sound(&ctx);
    let mut upa_remaining = ctx.options.max_upa_work();
    if upa_checked {
        #[cfg(test)]
        tests::record_compile_work(3, ctx.component_expansions.get());
        for e in super::super::check::schema_upa_errors(
            &schema,
            schema.xsd11,
            ctx.options.max_upa_work(),
            &mut upa_remaining,
        )? {
            ctx.error(e);
        }
    }
    // The expanded index can also contain shadowed or lifted anonymous types.
    let upa_prechecked = upa_checked
        && schema.complex_types_ns.iter().all(|(name, ty)| {
            schema
                .complex_types
                .get(key_local(name))
                .is_some_and(|checked| ptr::eq(ty.as_ref(), checked.as_ref()))
        });
    schema.upa_work_limit = ctx.options.max_upa_work();
    schema.upa_work_remaining = upa_remaining;
    #[cfg(test)]
    tests::REGEX_TABLE_WORK.with(|work| work.set(ctx.regex_table_work.get()));
    compilation_result(&ctx, schema, upa_prechecked)
}

/// Charge each particle that admits a substitution group with its head's closure size, since every
/// content model built over the particle copies that closure. Each closure is sized once.
pub(super) fn charge_substitution_particles(ctx: &Ctx, schema: &Schema) {
    let mut sizes: BTreeMap<&str, usize> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut types: Vec<&ComplexType> = schema
        .complex_types_ns
        .values()
        .chain(schema.complex_types.values())
        .map(AsRef::as_ref)
        .collect();
    let mut elements: Vec<&ElementDecl> = schema.elements.values().collect();
    let mut groups: Vec<&Group> = Vec::new();
    loop {
        if let Some(group) = groups.pop() {
            for particle in &group.particles {
                match &particle.term {
                    Term::Element(decl) => {
                        if decl.reference && !decl.block.substitution {
                            let key = expanded_key(decl.namespace.as_deref(), &decl.name);
                            if let Some((head, _)) = schema.substitutions.get_key_value(&key) {
                                let size = *sizes.entry(head.as_str()).or_insert_with(|| {
                                    schema
                                        .preparation
                                        .substitutions
                                        .as_ref()
                                        .and_then(|index| index.closure(head))
                                        .map_or_else(
                                            || schema.substitutable_names(head).len(),
                                            <[_]>::len,
                                        )
                                });
                                if !ctx.charge_expansions(size) {
                                    return;
                                }
                            }
                        }
                        elements.push(decl);
                    }
                    Term::Group(inner) => groups.push(inner),
                    Term::Any(_) => {}
                }
            }
        } else if let Some(decl) = elements.pop() {
            for type_ref in iter::once(&decl.type_ref).chain(
                decl.alternatives
                    .iter()
                    .map(|alternative| &alternative.type_ref),
            ) {
                if let TypeRef::Inline(def) = type_ref
                    && let TypeDef::Complex(ct) = def.as_ref()
                {
                    types.push(ct);
                }
            }
        } else if let Some(ct) = types.pop() {
            if seen.insert(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "This local set contains only nonzero live ComplexType addresses; shifting every opaque identity by one preserves identity, ordering, visits, charges and allocation, and no key is dereferenced")]
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Every ComplexType fits its allocation above its start address; shifting every opaque identity by one preserves identity, ordering, visits, charges and allocation, and no key is dereferenced")]
                ptr::from_ref(ct) as usize,
            ) && let Content::Elements(group) = &ct.content
            {
                groups.push(group);
            }
        } else {
            return;
        }
    }
}

fn compilation_result(
    ctx: &Ctx,
    mut schema: Schema,
    upa_prechecked: bool,
) -> Result<(Schema, bool), crate::xsd::CompilationError> {
    let errors = ctx.errors.borrow();
    if ctx.depth_exhausted.get() {
        Err(crate::xsd::CompilationError::ResourceLimit {
            resource: crate::xsd::CompilationResource::TypeDerivationDepth,
            limit: MAX_COMPILE_DEPTH,
            location: None,
        })
    } else if ctx.group_depth_exhausted.get() {
        Err(crate::xsd::CompilationError::ResourceLimit {
            resource: crate::xsd::CompilationResource::CompositorDepth,
            limit: super::complex_type::MAX_GROUP_DEPTH,
            location: None,
        })
    } else if let Some((resource, limit)) = ctx.resource_failure.get() {
        Err(crate::xsd::CompilationError::ResourceLimit {
            resource,
            limit,
            location: None,
        })
    } else if errors.is_empty() {
        schema.preparation = super::super::check::Preparation::build_with_budget(
            &schema,
            ctx.docs[0].as_ref(),
            ctx.options
                .max_component_expansions()
                .saturating_sub(ctx.component_expansions.get()),
            ctx.options.max_component_expansions(),
            &ctx.options,
        )?;
        schema.references =
            super::super::check::ReferenceLinks::build(&schema, ctx.docs[0].as_ref());
        Ok((schema, upa_prechecked))
    } else {
        let contexts = ctx.error_context.borrow();
        Err(crate::xsd::CompilationError::Schema(
            errors
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    let mut diagnostic = crate::compile::CompilationDiagnostic::new(message);
                    if let Some((location, path)) = contexts.get(&index) {
                        if let Some(location) = location {
                            diagnostic = diagnostic.with_location(location);
                        }
                        if let Some(path) = path {
                            diagnostic = diagnostic.with_path(path);
                        }
                    }
                    diagnostic
                })
                .collect(),
        ))
    }
}

/// A complex type or attribute group may not declare two attributes with the same name, counting
/// those pulled in through `attributeGroup` references (XSD ct-props-correct / ag-props-correct;
/// XSTS `Attribute_w3c/attQ009`), and in XSD 1.0 may carry at most one attribute of type `xs:ID`.
pub(super) fn check_duplicate_attributes(node: SchemaRef<'_>, ctx: &Ctx) {
    // Inside xs:redefine/xs:override a self-reference denotes the original definition; the
    // redefinition is checked by the redefine checks and by the definitions that use it (XSTS
    // AttributeGroup_w3c/attgC007).
    if node
        .parent()
        .is_some_and(|p| matches!(p.local_name(), Some("redefine" | "override")))
    {
        return;
    }
    let xsd11 = ctx.version() == crate::xsd::schema_options::SchemaVersion::Xsd11;
    let mut closures = ctx.attribute_closures.borrow_mut();
    let closures = closures.get_or_insert_with(|| AttributeClosures::new(ctx, !xsd11));
    let closure = closures.of_definition(ctx, node);
    for name in closures.duplicated_names(&closure) {
        ctx.error(format!("duplicate attribute {name:?}"));
    }
    // A complex type may carry at most one attribute of type xs:ID — but only in XSD 1.0; XSD 1.1
    // legalised multiple ID attributes (XSTS ComplexType_w3c/ctM004 "Multiple ID attributes become
    // legal in XSD 1.1", saxon Id/id001).
    if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "XSD 1.1 constructs AttributeClosures with track_ids=false, so id_count is always zero and the removed version guard changes no branch.")]
    !xsd11 && closure.id_count() > 1 {
        ctx.error("a complex type may have at most one xs:ID-typed attribute".to_string());
    }
}

/// The number of distinct `xs:ID`-typed attribute declarations reachable from a complex type or
/// attribute group, capped at two.
#[cfg(test)]
pub(super) fn id_attribute_count(node: SchemaRef<'_>, ctx: &Ctx) -> usize {
    AttributeClosures::new(ctx, true)
        .of_definition(ctx, node)
        .id_count()
}

/// Collect the local names of every attribute a complex type / attribute group / derivation step
/// declares, following `attributeGroup` references (guarded against cycles).
/// The expanded name (namespace, local) of an attribute particle, so two same-named attributes from
/// different namespaces are not conflated.
///
/// A `ref` carries its namespace in its prefix. A local `name` is in the schema's target namespace
/// only when it is `form="qualified"` (or the document defaults to it); otherwise it is in the
/// absent namespace. Falling back to the document's own `targetNamespace` attribute can, under a
/// chameleon include, under-report a duplicate — never invent one.
/// The expanded name of a locally-declared attribute or element particle: its `ref`'s resolved
/// namespace, or — for a local `name` — the target namespace when `form`/the document's
/// `attributeFormDefault`/`elementFormDefault` qualifies it, and the absent namespace otherwise.
pub(super) fn declared_expanded_name(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    form_default: &str,
) -> (Option<CompactString>, CompactString) {
    let doc = node.document();
    if let Some(r) = attr(node, "ref") {
        let ns = resolve_ref_namespace(node, r.trim());
        return (ns, CompactString::from(local_ref(r.trim())));
    }
    let local = attr(node, "name").unwrap_or_default();
    let local = CompactString::from(local_ref(local.trim()));
    let root = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node);
    let qualified = match attr(node, "form").as_deref() {
        Some("qualified") => true,
        Some(_) => false,
        None => root.is_some_and(|r| attr(r, form_default).as_deref() == Some("qualified")),
    };
    let ns = if qualified {
        root.and_then(|r| attr(r, "targetNamespace"))
            .or_else(|| ctx.target_ns.clone())
    } else {
        None
    };
    (ns, local)
}

pub(super) fn attribute_expanded_name(
    node: SchemaRef<'_>,
    ctx: &Ctx,
) -> (Option<CompactString>, CompactString) {
    declared_expanded_name(node, ctx, "attributeFormDefault")
}

#[cfg(test)]
std::thread_local! {
    pub(super) static ATTRIBUTE_NAME_WALKS: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn collect_attribute_names(
    node: SchemaRef<'_>,
    ctx: &Ctx,
    names: &mut Vec<(Option<CompactString>, CompactString)>,
    guard: &mut BTreeSet<String>,
) {
    #[cfg(test)]
    ATTRIBUTE_NAME_WALKS.with(|count| count.set(count.get() + 1));
    let doc = node.document();
    let mut pending = vec![(doc, xsd_children(node))];
    while let Some((doc, mut children)) = pending.pop() {
        if let Some(c) = children.next() {
            pending.push((doc, children));
            match c.local_name() {
                Some("attribute") => {
                    if c.as_element()
                        .and_then(|element| element.attribute("name"))
                        .map(Cow::into_owned)
                        .is_some()
                        || c.as_element()
                            .and_then(|element| element.attribute("ref"))
                            .map(Cow::into_owned)
                            .is_some()
                    {
                        names.push(attribute_expanded_name(c, ctx));
                    }
                }

                Some("attributeGroup") => {
                    if let Some(r) = attr(c, "ref") {
                        let name = component_reference_key(ctx, c, &r);
                        if guard.insert(name.clone())
                            && let Some(&(gidx, gnode)) = ctx.attribute_groups.get(&name)
                        {
                            let gdoc = ctx.doc(gidx);
                            let gnode = NodeRef::new(gdoc, gnode);
                            // A redefined attribute group's self-reference denotes the *original*
                            // definition, so expand it too (it is skipped above as an already-guarded
                            // ref) — this is what lets a duplicate that only appears after the redefine
                            // expands be seen (XSTS Attribute_w3c/attQ011, attQ017).
                            if let Some(redef) = gnode
                                .parent()
                                .filter(|p| matches!(p.local_name(), Some("redefine" | "override")))
                                && xsd_children(gnode).any(|cc| {
                                    cc.local_name() == Some("attributeGroup")
                                        && attr(cc, "ref").is_some_and(|cr| {
                                            component_reference_key(ctx, cc, &cr) == name
                                        })
                                })
                                && let Some(oidx) = redefine_original_doc(ctx, redef)
                                && let Some(onode) = top_level_definition(
                                    ctx,
                                    oidx,
                                    "attributeGroup",
                                    key_local(&name),
                                )
                            {
                                pending.push((ctx.doc(oidx), xsd_children(onode)));
                            }
                            pending.push((gdoc, xsd_children(gnode)));
                        }
                    }
                }
                // Descend through the content-model derivation wrappers to reach their attributes.
                Some("complexContent" | "simpleContent" | "restriction" | "extension") => {
                    pending.push((doc, xsd_children(c)));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_push_string,
        clippy::assertions_on_result_states,
        reason = "compiler admission boundary fixtures"
    )]
    #![expect(clippy::unwrap_used, reason = "test fixture shape assertions")]

    use crate::stream::adapters::StringEventReader;

    std::thread_local! {
        pub(super) static REGEX_TABLE_WORK: Cell<u64> = const { Cell::new(0) };
    }

    #[test]
    fn zero_dec11_compilation_accounts_only_actual_regex_table_work() {
        use crate::xsd::validate::regex::{Regex, RegexConfig, TABLE_WORK_PER_INSTRUCTION};
        let mut allowance = 64 * TABLE_WORK_PER_INSTRUCTION;
        let initial = allowance;
        let (regex, _) =
            Regex::compile_with_budget("(a|b)*c", RegexConfig::default(), 64, &mut allowance)
                .expect("pattern");
        assert!(regex.is_match("ababc"));
        let expected = initial - allowance;
        assert!(expected > 0);
        let schema = super::compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="(a|b)*c"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_max_regex_instructions(64),
        ).expect("schema");
        assert!(schema.element_by(None, "r").is_some());
        assert_eq!(REGEX_TABLE_WORK.with(Cell::get), expected);
    }

    #[test]
    fn zero_dec11_attribute_form_default_makes_named_and_referenced_uses_duplicates() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" attributeFormDefault="qualified"><xs:complexType name="T"><xs:attribute name="a"/><xs:attribute ref="t:a"/></xs:complexType></xs:schema>"#,
            ),
        ).expect("document");
        let ctx = super::super::test_support::empty_ctx(vec![document]);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "complexType"))
            .expect("complex type");
        let mut names = Vec::new();
        collect_attribute_names(node, &ctx, &mut names, &mut BTreeSet::new());
        assert_eq!(names, vec![(Some("urn:t".into()), "a".into()); 2]);
        check_duplicate_attributes(node, &ctx);
        assert!(!ctx.errors.borrow().is_empty());
    }
    use super::*;

    std::thread_local! {
        static COMPILE_WORK: Cell<[usize; 4]> = const { Cell::new([usize::MAX; 4]) };
    }

    pub(super) fn record_compile_work(stage: usize, expansions: usize) {
        COMPILE_WORK.with(|work| {
            let mut stages = work.get();
            stages[stage] = expansions;
            work.set(stages);
        });
    }

    #[test]
    fn campaign_compilation_starts_with_an_unspent_component_allowance_and_descends_local_inline_types()
     {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e" type="xs:string"/></xs:schema>"#;
        compile_with_options(
            source,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_max_component_expansions(4),
        )
        .expect("root, declaration scan, element parse, and inline-type admission fit exactly");
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="head" type="xs:string"/><xs:element name="member" type="xs:string" substitutionGroup="head"/><xs:element name="root"><xs:complexType><xs:sequence><xs:element name="local"><xs:complexType><xs:sequence><xs:element ref="head"/></xs:sequence></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
        let schema = compile(source, &|_| None).expect("nested local type");
        let ctx = super::super::test_support::empty_ctx(Vec::new());
        charge_substitution_particles(&ctx, &schema);
        assert_eq!(ctx.component_expansions.get(), 2);
    }

    #[test]
    fn campaign_duplicate_checks_defer_redefinitions_and_explicit_qualified_names_keep_their_namespace()
     {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:own"><xs:redefine schemaLocation="base"><xs:attributeGroup name="G"><xs:attribute name="a"/><xs:attribute name="a"/></xs:attributeGroup></xs:redefine><xs:complexType name="C"><xs:attribute name="qualified" form="qualified"/></xs:complexType></xs:schema>"#;
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(source)).unwrap();
        let ctx = super::super::test_support::empty_ctx(vec![doc]);
        let group = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "attributeGroup"))
            .unwrap();
        check_duplicate_attributes(group, &ctx);
        assert!(ctx.errors.borrow().is_empty());
        let attribute = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| attr(node, "name").as_deref() == Some("qualified"))
            .unwrap();
        assert_eq!(
            declared_expanded_name(attribute, &ctx, "attributeFormDefault"),
            (Some("urn:own".into()), "qualified".into())
        );
    }

    #[test]
    fn latest_compile_resource_failures_stop_at_substitution_admission_and_before_upa() {
        let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="head" type="xs:string"/><xs:element name="member" type="xs:string" substitutionGroup="head"/><xs:element name="v" default="a"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element></xs:schema>"#;
        COMPILE_WORK.with(|work| work.set([usize::MAX; 4]));
        compile(xml, &|_| None).expect("warm-up");
        let full = COMPILE_WORK.with(Cell::get);
        assert_eq!(full[1], full[0] + 1);
        for (allowance, checks) in [(full[0], false), (full[1], true)] {
            COMPILE_WORK.with(|work| work.set([usize::MAX; 4]));
            let result = compile_with_options(
                xml,
                &|_| None,
                crate::xsd::SchemaOptions::default().with_max_component_expansions(allowance),
            );
            assert!(result.is_err());
            let stages = COMPILE_WORK.with(Cell::get);
            assert_eq!(stages[2] != usize::MAX, checks);
            assert_eq!(
                stages[3],
                usize::MAX,
                "exhausted compilation must not build UPA"
            );
        }
    }

    #[test]
    fn latest_compiler_initial_depth_and_regex_counter_have_exact_admission_edges() {
        let mut body = String::new();
        for index in 0..MAX_COMPILE_DEPTH {
            let base = if index + 1 == MAX_COMPILE_DEPTH {
                "xs:string".into()
            } else {
                format!("T{}", index + 1)
            };
            body.push_str(&format!(
                r#"<xs:simpleType name="T{index}"><xs:restriction base="{base}"/></xs:simpleType>"#
            ));
        }
        let source =
            format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#);
        assert!(compile(&source, &|_| None).is_ok());
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:pattern value="a"/></xs:restriction></xs:simpleType></xs:schema>"#;
        assert!(
            compile_with_options(
                source,
                &|_| None,
                crate::xsd::SchemaOptions::default().with_max_regex_instructions(2)
            )
            .is_ok()
        );
    }

    #[test]
    fn latest_outer_redefine_and_override_win_over_their_nested_replacements() {
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="b"><xs:simpleType name="T"><xs:restriction base="T"><xs:minInclusive value="2"/></xs:restriction></xs:simpleType></xs:redefine></xs:schema>"#;
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:redefine schemaLocation="c"><xs:simpleType name="T"><xs:restriction base="T"><xs:minInclusive value="1"/></xs:restriction></xs:simpleType></xs:redefine></xs:schema>"#;
        let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:int"><xs:minInclusive value="0"/></xs:restriction></xs:simpleType></xs:schema>"#;
        let schema = compile(main, &table(&[("b", b), ("c", c)])).unwrap();
        assert_eq!(
            schema.simple_types["T"].facets.min_inclusive.as_deref(),
            Some("2")
        );
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="b"><xs:simpleType name="T"><xs:restriction base="xs:string"><xs:enumeration value="outer"/></xs:restriction></xs:simpleType></xs:override></xs:schema>"#;
        let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:override schemaLocation="c"><xs:simpleType name="T"><xs:restriction base="xs:string"><xs:enumeration value="inner"/></xs:restriction></xs:simpleType></xs:override></xs:schema>"#;
        let c = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#;
        let schema = compile_with_options(
            main,
            &table(&[("b", b), ("c", c)]),
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .unwrap();
        assert_eq!(
            schema.simple_types["T"]
                .facets
                .enumeration
                .iter()
                .map(|value| value.lexical.as_str())
                .collect::<Vec<_>>(),
            vec!["outer"]
        );
    }

    #[test]
    fn latest_compilation_runs_open_content_prelude_order_checks() {
        let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/><xs:defaultOpenContent mode="none"/></xs:schema>"#;
        let error = compile_with_options(
            source,
            &|_| None,
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd11),
        )
        .unwrap_err();
        assert!(
            error.contains("defaultOpenContent must appear before any component"),
            "{error}"
        );
    }

    #[test]
    fn latest_attribute_name_collection_keeps_refs_and_distinguishes_group_self_references() {
        use super::super::test_support::empty_ctx;
        fn parse(xml: &str) -> Document {
            Document::parse(StringEventReader::from_str(xml)).unwrap()
        }
        let ctx = empty_ctx(vec![parse(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p"><xs:complexType name="T"><xs:attribute ref="p:a"/></xs:complexType></xs:schema>"#,
        )]);
        let node = ctx
            .doc(0)
            .root()
            .descendants()
            .find(|&node| is_xsd(node, "complexType"))
            .unwrap();
        let mut names = Vec::new();
        collect_attribute_names(node, &ctx, &mut names, &mut BTreeSet::new());
        assert_eq!(names, vec![(Some("urn:p".into()), "a".into())]);
        for (child, expected) in [
            (r#"<xs:attributeGroup ref="H"/>"#, "new"),
            (r#"<xs:attribute ref="G"/>"#, "G"),
        ] {
            let main = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attribute name="G" type="xs:string"/><xs:redefine schemaLocation="base"><xs:attributeGroup name="G">{child}</xs:attributeGroup></xs:redefine><xs:attributeGroup name="H"><xs:attribute name="new"/></xs:attributeGroup><xs:complexType name="T"><xs:attributeGroup ref="G"/></xs:complexType></xs:schema>"#
            );
            let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:attributeGroup name="G"><xs:attribute name="old"/></xs:attributeGroup></xs:schema>"#;
            let mut ctx = empty_ctx(vec![parse(&main), parse(base)]);
            ctx.loaded_schemas
                .insert("base".into(), LoadedSchema::Document(1));
            register_top_level(&mut ctx, 1);
            register_top_level(&mut ctx, 0);
            register_redefinitions(&mut ctx, 0);
            let node = ctx
                .doc(0)
                .root()
                .descendants()
                .find(|&node| is_xsd(node, "complexType"))
                .unwrap();
            let mut names = Vec::new();
            collect_attribute_names(node, &ctx, &mut names, &mut BTreeSet::new());
            assert_eq!(names, vec![(None, expected.into())], "{child}");
            let mut attributes = Vec::new();
            collect_attributes(node, &ctx, &mut Vec::new(), &mut attributes, &mut None);
            assert_eq!(
                attributes
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>(),
                vec![expected],
                "{child}"
            );
        }
    }

    fn table<'a>(entries: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |location| {
            entries
                .iter()
                .find(|(name, _)| *name == location)
                .map(|(_, schema)| (*schema).to_string())
        }
    }

    #[test]
    fn schema_root_requires_both_the_xsd_namespace_and_schema_local_name() {
        for (not_schema, path) in [
            (
                r#"<schema xmlns="urn:not-xsd"/>"#,
                "/Q{urn:not-xsd}schema[1]",
            ),
            (
                r#"<xs:notSchema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
                "/Q{http://www.w3.org/2001/XMLSchema}notSchema[1]",
            ),
        ] {
            assert_eq!(
                compile(not_schema, &|_| None).unwrap_err(),
                format!("{path}: schema root is not xs:schema")
            );
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one end-to-end include and hint dependency scenario"
    )]
    #[test]
    fn document_scans_follow_includes_and_nested_hint_dependencies() {
        let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="included" type="xs:string"/>
        </xs:schema>"#;
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:include schemaLocation="included.xsd"/>
            </xs:schema>"#,
            &table(&[("included.xsd", included)]),
        )
        .unwrap();
        assert!(
            schema
                .elements
                .values()
                .any(|element| element.name.as_str() == "included")
        );

        let hinted = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:hint">
            <xs:import namespace="urn:child" schemaLocation="child.xsd"/>
            <xs:include schemaLocation="chameleon.xsd"/>
        </xs:schema>"#;
        let chameleon = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="chameleon" type="xs:string"/>
        </xs:schema>"#;
        let child = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:child">
            <xs:import namespace="urn:leaf" schemaLocation="leaf.xsd"/>
        </xs:schema>"#;
        let leaf = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:leaf">
            <xs:element name="leaf" type="xs:string"/>
        </xs:schema>"#;
        let documents = [
            ("hinted.xsd", hinted),
            ("chameleon.xsd", chameleon),
            ("child.xsd", child),
            ("leaf.xsd", leaf),
        ];
        let schema = compile_with_options_and_hints(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &table(&documents),
            crate::xsd::SchemaOptions::default(),
            &[(Some("urn:hint".to_string()), "hinted.xsd".to_string())],
        )
        .unwrap();
        let chameleon = schema
            .elements
            .values()
            .find(|element| element.name.as_str() == "chameleon")
            .expect("chameleon element is loaded");
        assert_eq!(chameleon.namespace.as_deref(), Some("urn:hint"));
        assert!(
            schema
                .elements
                .values()
                .any(|element| element.name.as_str() == "leaf")
        );

        let calls_to_hint = Cell::new(0);
        let resolver = |location: &str| match location {
            "imported.xsd" => Some(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    targetNamespace="urn:already-loaded"/>"#
                    .to_string(),
            ),
            "hint.xsd" => {
                calls_to_hint.set(calls_to_hint.get() + 1);
                Some(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                        targetNamespace="urn:already-loaded"/>"#
                        .to_string(),
                )
            }
            _ => None,
        };
        compile_with_options_and_hints(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:import namespace="urn:already-loaded" schemaLocation="imported.xsd"/>
            </xs:schema>"#,
            &resolver,
            crate::xsd::SchemaOptions::default(),
            &[(
                Some("urn:already-loaded".to_string()),
                "hint.xsd".to_string(),
            )],
        )
        .unwrap();
        assert_eq!(calls_to_hint.get(), 0);

        let hinted_schema = compile_with_options_and_hints(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &resolver,
            crate::xsd::SchemaOptions::default(),
            &[(
                Some("urn:already-loaded".to_string()),
                "hint.xsd".to_string(),
            )],
        )
        .unwrap();
        assert_eq!(calls_to_hint.get(), 1);
        assert!(hinted_schema.elements.is_empty());
        let unknown_schema = compile_with_options_and_hints(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
            &resolver,
            crate::xsd::SchemaOptions::default(),
            &[(Some("urn:unknown".to_string()), "unknown.xsd".to_string())],
        )
        .unwrap();
        assert!(unknown_schema.elements.is_empty());
    }

    #[test]
    fn any_loaded_import_disables_the_import_unsafe_local_upa_diagnostic() {
        let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:imported"/>"#;
        let main = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:import namespace="urn:imported" schemaLocation="imported.xsd"/>
            <xs:element name="root"><xs:complexType><xs:choice>
                <xs:any namespace="##any"/>
                <xs:any namespace="##any"/>
            </xs:choice></xs:complexType></xs:element>
        </xs:schema>"###;
        let error = compile(main, &table(&[("imported.xsd", imported)])).unwrap_err();
        assert!(
            !error.contains("xs:choice has overlapping wildcard branches"),
            "{error}"
        );
    }

    #[test]
    fn a_redefinition_in_the_last_loaded_document_is_registered() {
        let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>
        </xs:schema>"#;
        let wrapper = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:redefine schemaLocation="base.xsd">
                <xs:simpleType name="T"><xs:restriction base="T">
                    <xs:pattern value="[0-9]+"/>
                </xs:restriction></xs:simpleType>
            </xs:redefine>
        </xs:schema>"#;
        let schema = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:include schemaLocation="base.xsd"/>
                <xs:include schemaLocation="wrapper.xsd"/>
                <xs:element name="root" type="T"/>
            </xs:schema>"#,
            &table(&[("base.xsd", base), ("wrapper.xsd", wrapper)]),
        )
        .unwrap();
        assert!(!schema.simple_types["T"].facets.patterns.is_empty());
    }

    #[test]
    fn duplicate_id_diagnostic_and_unnamed_attributes_remain_distinct() {
        let options =
            crate::xsd::SchemaOptions::default().with_version(crate::xsd::SchemaVersion::Xsd10);
        let error = compile_with_options(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:complexType name="C">
                    <xs:attribute name="a" type="xs:ID"/>
                    <xs:attribute name="b" type="xs:ID"/>
                </xs:complexType>
            </xs:schema>"#,
            &|_| None,
            options,
        )
        .unwrap_err();
        assert!(
            error.contains("a complex type may have at most one xs:ID-typed attribute"),
            "{error}"
        );

        let error = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:complexType name="C"><xs:attribute/><xs:attribute/></xs:complexType>
            </xs:schema>"#,
            &|_| None,
        )
        .unwrap_err();
        assert!(!error.contains("duplicate attribute"), "{error}");
    }

    #[test]
    fn a_redefined_attribute_group_expands_its_original_definition() {
        let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:attributeGroup name="G"><xs:attribute name="a"/></xs:attributeGroup>
        </xs:schema>"#;
        let error = compile(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:redefine schemaLocation="base.xsd">
                    <xs:attributeGroup name="G">
                        <xs:attributeGroup ref="G"/>
                        <xs:attribute name="a"/>
                    </xs:attributeGroup>
                </xs:redefine>
                <xs:complexType name="C"><xs:attributeGroup ref="G"/></xs:complexType>
            </xs:schema>"#,
            &table(&[("base.xsd", base)]),
        )
        .unwrap_err();
        assert!(error.contains("duplicate attribute"), "{error}");
    }
}
