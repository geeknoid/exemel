//! Referenced-schema loading and top-level component registration.

use super::*;
#[cfg(test)]
use crate::stream::adapters::StringEventReader;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::mem;

/// Resolve `location` against `base` (when present) and normalize it into the canonical
/// deduplication key shared by `SchemaSource`, `DocumentLoading`, and compiler lookups.
pub(super) fn canonical_location(base: Option<&str>, location: &str) -> CompactString {
    let resolved = crate::schema_loading::resolve_location(base, location);
    CompactString::from(crate::uri::normalize_location(&resolved).as_ref())
}

pub(crate) struct DocumentLoading {
    pub(super) docs: Vec<OwnedDocument>,
    pub(super) doc_effective_ns: Vec<Option<CompactString>>,
    pub(super) loaded_schemas: SecureMap<CompactString, LoadedSchema>,
    pub(super) namespace_copies: BTreeMap<(CompactString, Option<CompactString>), usize>,
    shared_sources: BTreeMap<usize, Arc<dyn Navigator + Send + Sync>>,
    pub(super) load_errors: Vec<String>,
    pub(super) load_error_context: BTreeMap<usize, DiagnosticContext>,
    pub(super) target_ns: Option<CompactString>,
    pub(super) attribute_form_qualified: bool,
    cursor: usize,
    xsd10: bool,
    pending: VecDeque<(
        CompactString,
        LoadKind,
        Option<CompactString>,
        Option<String>,
    )>,
}

impl DocumentLoading {
    #[cfg(test)]
    pub(crate) fn new(main_xsd: &str) -> Result<Self, String> {
        let main =
            Document::parse(StringEventReader::from_str(main_xsd)).map_err(|e| format!("{e}"))?;
        Self::from_document(Box::new(main)).map_err(|error| error.to_string())
    }

    pub(crate) fn from_document(
        main: OwnedDocument,
    ) -> Result<Self, crate::compile::CompilationDiagnostic> {
        Self::from_source(super::schema_source::own_source(main))
    }

    fn from_source(main: OwnedDocument) -> Result<Self, crate::compile::CompilationDiagnostic> {
        let root = main
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
            .ok_or_else(|| {
                crate::compile::CompilationDiagnostic::new("schema has no document element")
            })?;
        if root.namespace_uri() != Some(XSD_NS) || root.local_name() != Some("schema") {
            let diagnostic =
                crate::compile::CompilationDiagnostic::new("schema root is not xs:schema")
                    .with_path(crate::xsd::compilation_error::element_path(root));
            return Err(diagnostic);
        }
        let target_ns = attr(root, "targetNamespace");
        let attribute_form_qualified =
            attr(root, "attributeFormDefault").as_deref() == Some("qualified");
        let mut loaded_schemas = SecureMap::new();
        let main_origin = main
            .base_uri()
            .map(String::from)
            .or_else(|| crate::schema_loading::node_base_uri(root, None));
        if let Some(base) = main_origin {
            loaded_schemas.insert(canonical_location(None, &base), LoadedSchema::Document(0));
        }
        Ok(Self {
            docs: vec![main],
            doc_effective_ns: vec![target_ns.clone()],
            loaded_schemas,
            namespace_copies: BTreeMap::new(),
            shared_sources: BTreeMap::new(),
            load_errors: Vec::new(),
            load_error_context: BTreeMap::new(),
            target_ns,
            attribute_form_qualified,
            cursor: 0,
            xsd10: false,
            pending: VecDeque::new(),
        })
    }

    pub(crate) fn set_version(&mut self, version: crate::xsd::schema_options::SchemaVersion) {
        self.xsd10 = version == crate::xsd::schema_options::SchemaVersion::Xsd10;
        if self.xsd10 {
            self.docs = mem::take(&mut self.docs)
                .into_iter()
                .map(|doc| super::schema_source::for_version(doc, true))
                .collect();
        }
    }

    pub(crate) fn next_request(&mut self) -> Option<&str> {
        loop {
            if self.pending.front().is_some() {
                if self.loaded_schemas.contains_key(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The enclosing branch already established pending.front().is_some(), and no intervening operation mutates the queue.")]
                    self.pending.front()?.0.as_str(),
                ) && self.copy_source().is_none()
                {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The processed request must leave the pending queue.")]
                    self.pending.pop_front();
                    continue;
                }

                return self.pending.front().map(|entry| entry.0.as_str());
            }
            if self.cursor == self.docs.len() {
                return None;
            }
            let index = self.cursor;
            // #[gamma::skip(stmt.delete_assign, assign.add_to_mul, tag = "timeout", reason = "The document discovery cursor must advance.")]
            self.cursor += {
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero increment repeats the same document indefinitely.")]
                1
            };
            let parent = self.doc_effective_ns[index].clone();
            let source = self.docs[index].base_uri();
            self.pending
                .extend(
                    schema_references(self.docs[index].as_ref()).filter_map(|(node, kind)| {
                        let location = attr(node, "schemaLocation")?;
                        let base = crate::schema_loading::node_base_uri(node, source);
                        Some((location, kind, parent.clone(), base))
                    }),
                );
        }
    }

    /// The loaded document that the front pending reference needs again in another effective
    /// namespace, because it is a no-namespace document that a chameleon include (or an import)
    /// places in a namespace it has not been registered in yet.
    fn copy_source(&self) -> Option<usize> {
        let (location, kind, parent, _) = self.pending.front()?;
        let Some(&LoadedSchema::Document(index)) = self.loaded_schemas.get(location.as_str())
        else {
            return None;
        };
        let effective = effective_ns_of(self.docs[index].as_ref(), parent.as_deref(), *kind);
        (effective != self.doc_effective_ns[index]
            && !self
                .namespace_copies
                .contains_key(&(location.clone(), effective)))
        .then_some(index)
    }

    /// Whether the front pending reference is answered by [`Self::supply_copy`] rather than by the
    /// resolver.
    pub(crate) fn pending_copy(&self) -> bool {
        self.copy_source().is_some()
    }

    /// The source document index and navigator that [`Self::supply_copy`] will alias next.
    pub(crate) fn pending_copy_source(&self) -> Option<(usize, &dyn Navigator)> {
        let index = self.copy_source()?;
        Some((index, self.docs[index].as_ref()))
    }

    /// Register the already-parsed document of the front pending reference once more, under the
    /// effective namespace that reference gives it.
    pub(crate) fn supply_copy(&mut self) {
        let source = self
            .copy_source()
            .expect("callers supply a copy only when `pending_copy` holds");
        let (location, kind, parent, _) = self.pending.pop_front().expect("request is pending");
        let shared = self.shared_source(source, &location);
        let copy = super::schema_source::alias_source(shared);
        let effective = effective_ns_of(copy.as_ref(), parent.as_deref(), kind);
        self.namespace_copies
            .insert((location, effective.clone()), self.docs.len());
        self.docs.push(copy);
        self.doc_effective_ns.push(effective);
    }

    /// The document at `index` behind a shared handle, so each namespace copy reads the same tree
    /// through its own identity.
    fn shared_source(&mut self, index: usize, _location: &str) -> Arc<dyn Navigator + Send + Sync> {
        if let Some(shared) = self.shared_sources.get(&index) {
            return Arc::clone(shared);
        }
        let mut tail = self.docs.split_off(index);
        let shared: Arc<dyn Navigator + Send + Sync> = Arc::from(tail.remove(0));
        self.docs
            .push(super::schema_source::alias_source(Arc::clone(&shared)));
        self.docs.append(&mut tail);
        self.shared_sources.insert(index, Arc::clone(&shared));
        shared
    }

    pub(crate) fn pending_location(&self) -> Option<&str> {
        self.pending.front().map(|entry| entry.0.as_str())
    }

    pub(crate) fn pending_base_uri(&self) -> Option<&str> {
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The sole production caller is SchemaCompiler::advance after discover_document returns Some from this same pending queue. No mutation of loading occurs before this call, so front is necessarily Some.")]
        self.pending.front()?.3.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn supply(&mut self, answer: Option<String>) {
        let (location, kind, parent, _) = self.pending.pop_front().expect("request is pending");
        let answer = RefCell::new(answer);
        let previous_len = self.docs.len();
        load_schema_location(
            &location,
            kind,
            parent.as_deref(),
            &|_| answer.borrow_mut().take(),
            &mut self.docs,
            &mut self.doc_effective_ns,
            &mut self.loaded_schemas,
            &mut self.load_errors,
        );
        if self.xsd10 {
            let added = self.docs.split_off(previous_len);
            self.docs.extend(
                added
                    .into_iter()
                    .map(|doc| super::schema_source::for_version(doc, true)),
            );
        }
    }

    pub(crate) fn supply_shared_document(
        &mut self,
        answer: Option<Arc<dyn Navigator + Send + Sync>>,
    ) {
        let answer = answer.map(|doc| {
            let source = super::schema_source::own_source_with_base(doc, self.pending_location());
            super::schema_source::for_version(source, self.xsd10)
        });
        self.supply_source(answer);
    }

    fn supply_source(&mut self, answer: Option<OwnedDocument>) {
        let (location, kind, parent, _) = self.pending.pop_front().expect("request is pending");
        let context = answer.as_ref().and_then(|doc| {
            let root = doc
                .root()
                .child_elements()
                .next()
                .map(crate::dom::ElementRef::as_node);
            (kind == LoadKind::Chameleon && !root.is_some_and(|root| is_xsd(root, "schema"))).then(
                || {
                    #[cfg(test)]
                    tests::record_context_copy(location.len());
                    (
                        Some(location.to_string()),
                        root.map(|root| crate::xsd::compilation_error::element_path(root)),
                    )
                },
            )
        });
        let error_index = self.load_errors.len();
        load_schema_document(
            &location,
            kind,
            parent.as_deref(),
            answer,
            &mut self.docs,
            &mut self.doc_effective_ns,
            &mut self.loaded_schemas,
            &mut self.load_errors,
        );
        if
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "SchemaCompiler::discover_document drains known locations and namespace copies before its owned one-shot response; this location is absent. Some(context) then means a supplied non-schema Chameleon document, for which load_schema_document always pushes an error. At equal error counts context is None, so either comparison has identical insertion behavior")]
        self.load_errors.len() > error_index
            && let Some(context) = context
        {
            self.load_error_context.insert(error_index, context);
        }
    }

    fn main_base_uri(&self) -> Option<String> {
        let doc = self.docs.first()?;
        let root = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node);
        match root {
            Some(root) => crate::schema_loading::node_base_uri(root, doc.base_uri()),
            None => doc.base_uri().map(String::from),
        }
    }

    #[cfg(test)]
    pub(super) fn enqueue_hint(&mut self, location: &str) {
        let base = self.main_base_uri();
        let key = canonical_location(base.as_deref(), location);
        self.pending.push_back((key, LoadKind::Import, None, base));
    }

    pub(crate) fn enqueue_hints(&mut self, hints: &[crate::xsd::SchemaHint]) {
        if hints.is_empty() {
            return;
        }
        let main_base = self.main_base_uri();
        let loaded_ns: Vec<Option<String>> = self
            .docs
            .iter()
            .map(|doc| {
                #[cfg(test)]
                tests::HINT_NAMESPACE_ROWS.with(|count| count.set(count.get() + 1));
                doc.root()
                    .child_elements()
                    .next()
                    .map(crate::dom::ElementRef::as_node)
                    .and_then(|root| attr(root, "targetNamespace"))
                    .map(|ns| ns.to_string())
            })
            .collect();
        for hint in hints {
            let key = canonical_location(main_base.as_deref(), &hint.location);
            if !self.loaded_schemas.contains_key(key.as_str())
                && !loaded_ns.iter().any(|loaded| loaded == &hint.namespace)
            {
                self.pending
                    .push_back((key, LoadKind::Import, None, main_base.clone()));
            }
        }
    }
}

/// An `xs:include` or `xs:override` target must resolve (when the caller provides a document) to a
/// well-formed `xs:schema` whose `targetNamespace` matches the including document's (or is absent —
/// the chameleon case). A missing target (the caller answers `unavailable`) is left alone (XSTS
/// `Schema_w3c/schB4`, schC2; Override/over016, over017). Applied to `include`/`override` only:
/// `xs:redefine` is deliberately excluded from the namespace-match check, because a circular
/// redefine pair may legitimately have one member without a `targetNamespace`
/// (XSTS `Schema_w3c/schU1`). `redefine` targets that fail to *parse* are still hard errors — that
/// is [`load_schema_location`]'s job, and a separate concern from namespace agreement.
pub(super) fn check_includes(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        let including_ns = attr(root, "targetNamespace");
        for c in xsd_children(root) {
            if !(is_xsd(c, "include") || is_xsd(c, "override")) {
                continue;
            }
            let kind = c.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The preceding is_xsd include-or-override guard requires local_name to be Some of one of those names; rereading the same immutable node cannot reach this fallback")]
                "include",
            );
            let Some(loc) = attr(c, "schemaLocation") else {
                continue;
            };
            match ctx.loaded_schemas.get(loc.as_str()) {
                Some(LoadedSchema::Document(index)) => {
                    let target = ctx.doc(*index);
                    if let Some(troot) = target
                        .root()
                        .child_elements()
                        .next()
                        .map(crate::dom::ElementRef::as_node)
                        && let Some(tns) = attr(troot, "targetNamespace")
                        && including_ns.as_deref() != Some(tns.as_str())
                    {
                        ctx.error_at(c, format!(
                            "{kind}d schema targetNamespace {tns:?} does not match the {kind}ing schema"
                        ));
                    }
                }
                Some(LoadedSchema::Malformed | LoadedSchema::NotSchema) => {
                    ctx.error_at(c, format!("xs:{kind} {loc:?} does not resolve to a schema"));
                }
                Some(LoadedSchema::Missing) | None => {}
            }
        }
    }
}

/// When an `xs:import`'s `schemaLocation` resolves to a schema, that schema's `targetNamespace`
/// must equal the import's `namespace` attribute (both absent for a no-namespace import); a
/// mismatch is a schema error (XSTS `Schema_w3c/schE5,schE6`). A non-resolving `schemaLocation` is
/// only a hint and is left alone.
pub(super) fn check_imports(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        let own_ns = attr(root, "targetNamespace");
        for c in xsd_children(root) {
            if !is_xsd(c, "import") {
                continue;
            }
            let want_ns = attr(c, "namespace");
            // A schema may not import its own target namespace (XSD src-import).
            if want_ns.is_some() && want_ns == own_ns {
                ctx.error_at(
                    c,
                    "xs:import may not import the schema's own namespace".to_string(),
                );
            }
            // An `xs:import` `namespace`, if present, must be a non-empty (absolute) URI (XSD
            // src-import; XSTS Schema_w3c/schZ014).
            if want_ns.as_deref() == Some("") {
                ctx.error_at(c, "xs:import 'namespace' must not be empty".to_string());
            }
            // Importing no-namespace components (`namespace` absent) requires the enclosing schema
            // to have a targetNamespace (XSD src-import.1.2; XSTS Additional_w3c/addB008 = test65472).
            if want_ns.is_none() && own_ns.is_none() {
                ctx.error_at(
                    c,
                    "xs:import without a 'namespace' requires the enclosing schema to have a \
                     targetNamespace"
                        .to_string(),
                );
            }
            let Some(loc) = attr(c, "schemaLocation") else {
                continue;
            };
            match ctx.loaded_schemas.get(loc.as_str()) {
                Some(LoadedSchema::Malformed) => {
                    ctx.error_at(c, "imported document is not well-formed".to_string());
                }
                Some(LoadedSchema::NotSchema) => {
                    ctx.error_at(c, "imported document is not an xs:schema".to_string());
                }
                Some(LoadedSchema::Document(index)) => {
                    let target = ctx.doc(*index);
                    let troot = target
                        .root()
                        .child_elements()
                        .next()
                        .map_or_else(|| target.root(), crate::dom::ElementRef::as_node);
                    let tns = attr(troot, "targetNamespace");
                    if tns.as_deref() != want_ns.as_deref() {
                        ctx.error_at(c,
                            "imported schema targetNamespace does not match the import's 'namespace'"
                                .to_string(),
                        );
                    }
                }
                Some(LoadedSchema::Missing) | None => {}
            }
        }
    }
}

/// The `schemaLocation`s referenced by include/import/redefine in one document.
/// The effective target namespace of a freshly-loaded document `doc`, pulled in from a parent whose
/// effective namespace is `parent_eff` via `kind`. A document with its own `targetNamespace` keeps
/// it; a no-namespace document adopts `parent_eff` only for a chameleon include, staying in the
/// absent namespace for an import or instance hint.
fn effective_ns_of(
    doc: &dyn Navigator,
    parent_eff: Option<&str>,
    kind: LoadKind,
) -> Option<CompactString> {
    let own = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .and_then(|r| attr(r, "targetNamespace"));
    own.or_else(|| match kind {
        LoadKind::Chameleon => parent_eff.map(CompactString::from),
        LoadKind::Import => None,
    })
}

#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "keeps the three load loops identical"
)]
fn load_schema_location(
    loc: &str,
    kind: LoadKind,
    parent_effective_ns: Option<&str>,
    resolver: &dyn Fn(&str) -> Option<String>,
    docs: &mut Vec<OwnedDocument>,
    effective_namespaces: &mut Vec<Option<CompactString>>,
    loaded_schemas: &mut SecureMap<CompactString, LoadedSchema>,
    errors: &mut Vec<String>,
) {
    if loaded_schemas.contains_key(loc) {
        return;
    }
    let Some(text) = resolver(loc) else {
        loaded_schemas.insert(CompactString::from(loc), LoadedSchema::Missing);
        return;
    };
    let doc = match Document::parse_str_internal(&text) {
        Ok(doc) => doc,
        Err(e) if kind == LoadKind::Chameleon => {
            errors.push(format!(
                "referenced schema {loc:?} is not well-formed XML: {e}"
            ));
            loaded_schemas.insert(CompactString::from(loc), LoadedSchema::Malformed);
            return;
        }
        Err(_) => {
            loaded_schemas.insert(CompactString::from(loc), LoadedSchema::Malformed);
            return;
        }
    };
    let source: OwnedDocument = Box::new(doc);
    load_schema_document(
        loc,
        kind,
        parent_effective_ns,
        Some(super::schema_source::own_source_with_base(
            source,
            Some(loc),
        )),
        docs,
        effective_namespaces,
        loaded_schemas,
        errors,
    );
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares schema registration across input forms"
)]
fn load_schema_document(
    loc: &str,
    kind: LoadKind,
    parent_effective_ns: Option<&str>,
    answer: Option<OwnedDocument>,
    docs: &mut Vec<OwnedDocument>,
    effective_namespaces: &mut Vec<Option<CompactString>>,
    loaded_schemas: &mut SecureMap<CompactString, LoadedSchema>,
    errors: &mut Vec<String>,
) {
    if loaded_schemas.contains_key(loc) {
        return;
    }
    let Some(doc) = answer else {
        loaded_schemas.insert(CompactString::from(loc), LoadedSchema::Missing);
        return;
    };
    if doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .is_some_and(|r| is_xsd(r, "schema"))
    {
        let effective_ns = effective_ns_of(doc.as_ref(), parent_effective_ns, kind);
        let index = docs.len();
        docs.push(doc);
        effective_namespaces.push(effective_ns);
        loaded_schemas.insert(CompactString::from(loc), LoadedSchema::Document(index));
    } else if kind == LoadKind::Chameleon {
        errors.push(format!("referenced schema {loc:?} is not an xs:schema"));
        loaded_schemas.insert(CompactString::from(loc), LoadedSchema::NotSchema);
    } else {
        loaded_schemas.insert(CompactString::from(loc), LoadedSchema::NotSchema);
    }
}

pub(super) fn schema_locations(
    doc: &dyn Navigator,
) -> impl Iterator<Item = (CompactString, LoadKind)> + '_ {
    schema_references(doc)
        .filter_map(|(node, kind)| attr(node, "schemaLocation").map(|location| (location, kind)))
}

fn schema_references(doc: &dyn Navigator) -> impl Iterator<Item = (SchemaRef<'_>, LoadKind)> + '_ {
    doc.root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
        .into_iter()
        .flat_map(|root| xsd_children(root))
        .filter_map(|c| {
            let kind = match c.local_name() {
                Some("include" | "redefine" | "override") => LoadKind::Chameleon,
                Some("import") => LoadKind::Import,
                _ => return None,
            };
            Some((c, kind))
        })
}

/// An `xs:override` may not declare two components of the same kind and name for the same overridden
/// document — whether within one `override` element or across two `override`s pointing at the same
/// `schemaLocation` (a component can be overridden only once) (XSTS Override/over021, over022).
pub(super) fn check_override_duplicates(ctx: &Ctx) {
    for doc in ctx.docs.iter().map(Box::as_ref) {
        let Some(root) = doc
            .root()
            .child_elements()
            .next()
            .map(crate::dom::ElementRef::as_node)
        else {
            continue;
        };
        let mut seen: BTreeSet<(CompactString, String, CompactString)> = BTreeSet::new();
        for ov in xsd_children(root).filter(|&c| is_xsd(c, "override")) {
            let loc = attr(ov, "schemaLocation").unwrap_or_default();
            for child in xsd_children(ov) {
                let kind = child.local_name().unwrap_or(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields checked named Elements, so this fallback is unreachable.")]
                    "",
                );
                if !matches!(
                    kind,
                    "element"
                        | "attribute"
                        | "complexType"
                        | "simpleType"
                        | "group"
                        | "attributeGroup"
                        | "notation"
                ) {
                    continue;
                }
                let Some(name) = attr(child, "name") else {
                    continue;
                };
                if !seen.insert((loc.clone(), kind.to_string(), name.clone())) {
                    ctx.error(format!(
                        "xs:override declares component {name:?} more than once for {loc:?}"
                    ));
                }
            }
        }
    }
}

/// Whether the ·overridden schema· rooted at document `idx` contains a top-level component of the
/// given `kind` (`element`/`simpleType`/…) and `name`, following its transitive
/// include/redefine/override closure. Used to decide whether an `xs:override` child actually
/// overrides something (XSD 1.1 §4.2.5); one that does not is ignored.
pub(super) fn override_target_has_component(
    ctx: &Ctx,
    idx: usize,
    kind: &str,
    name: &str,
    seen: &mut Vec<usize>,
) -> bool {
    if seen.contains(&idx) {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    seen.push(idx);
    let doc = ctx.doc(idx);
    let Some(root) = doc
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    };
    let recurse = |ctx: &Ctx, child: SchemaRef<'_>, seen: &mut Vec<usize>| {
        attr(child, "schemaLocation")
            .and_then(|loc| ctx.loaded_doc(idx, &loc, LoadKind::Chameleon))
            .is_some_and(|tidx| override_target_has_component(ctx, tidx, kind, name, seen))
    };
    for child in xsd_children(root) {
        match child.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields validated element nodes, whose local name is always present")]
            "",
        ) {
            // A redefine/override block contributes its named children as components.
            "redefine" | "override" => {
                for gc in xsd_children(child) {
                    if gc.local_name() == Some(kind) && attr(gc, "name").as_deref() == Some(name) {
                        return true;
                    }
                }
                if recurse(ctx, child, seen) {
                    return true;
                }
            }
            "include" => {
                if recurse(ctx, child, seen) {
                    return true;
                }
            }
            k if k == kind && attr(child, "name").as_deref() == Some(name) => {
                return true;
            }
            _ => (),
        }
    }
    false
}

pub(super) fn register_overrides(ctx: &mut Ctx, idx: usize) {
    let Some(root) = ctx.docs[idx]
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return;
    };
    let doc_tns = ctx.effective_ns(idx);
    let overrides: Vec<NodeHandle> = xsd_children(root)
        .filter(|&c| is_xsd(c, "override"))
        .map(NodeRef::handle)
        .collect();
    for override_ in overrides {
        // XSD 1.1 §4.2.5: an <xs:override> child that does not override a same-kind, same-named
        // component in the ·overridden schema· (the target document and its transitive
        // include/redefine/override closure) is *ignored* — it is not added as a component. A
        // reference to such an ignored component is therefore a dangling reference (XSTS
        // Override/over026: `zonedDate` overrides nothing, so `type="zonedDate"` is invalid).
        let target = attr(
            NodeRef::new(ctx.doc(idx) as &dyn Navigator, override_),
            "schemaLocation",
        )
        .and_then(|loc| {
            // This lookup asks only whether a kind/local-name declaration exists. Namespace
            // copies have identical source content, so their effective namespace is irrelevant.
            match ctx.loaded_schemas.get(loc.as_str()) {
                Some(LoadedSchema::Document(index)) => Some(*index),
                _ => None,
            }
        });
        let children: Vec<NodeHandle> =
            xsd_children(NodeRef::new(ctx.doc(idx) as &dyn Navigator, override_))
                .map(NodeRef::handle)
                .collect();
        for child in children {
            let child_ref = NodeRef::new(ctx.doc(idx), child);
            let Some(name) = attr(child_ref, "name") else {
                continue;
            };
            let kind = child_ref.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This handle was collected from xsd_children, which yields validated elements with present local names")]
                "",
            );
            if let Some(tidx) = target
                && !override_target_has_component(ctx, tidx, kind, &name, &mut Vec::new())
            {
                continue;
            }
            match kind {
                "element" => {
                    ctx.elements_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.elements.insert(name, (idx, child));
                }
                "attribute" => {
                    ctx.attributes_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.attributes.insert(name, (idx, child));
                }
                "complexType" => {
                    ctx.complex_types_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.complex_types.insert(name, (idx, child));
                }
                "simpleType" => {
                    ctx.simple_types_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.simple_types.insert(name, (idx, child));
                }
                "group" => {
                    ctx.groups
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                }
                "attributeGroup" => {
                    ctx.attribute_groups
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                }
                "notation" => {
                    ctx.notations_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name));
                    ctx.notations.insert(name);
                }
                _ => (),
            }
        }
    }
}

pub(super) fn register_top_level(ctx: &mut Ctx, idx: usize) {
    let Some(root) = ctx.docs[idx]
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return;
    };
    let doc_tns = ctx.effective_ns(idx);
    let children: Vec<NodeHandle> = xsd_children(root).map(NodeRef::handle).collect();
    for child in children {
        let child_ref = NodeRef::new(ctx.doc(idx), child);
        let Some(name) = attr(child_ref, "name") else {
            continue;
        };
        match child_ref.local_name().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields checked named Elements, so this fallback is unreachable.")]
            "",
        ) {
            "element" => {
                ctx.elements_ns
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                ctx.elements.insert(name, (idx, child));
            }
            "attribute" => {
                ctx.attributes_ns
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                ctx.attributes.insert(name, (idx, child));
            }
            "group" => {
                ctx.groups
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
            }
            "attributeGroup" => {
                ctx.attribute_groups
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
            }
            "complexType" => {
                ctx.complex_types_ns
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                ctx.complex_types.insert(name, (idx, child));
            }
            "simpleType" => {
                ctx.simple_types_ns
                    .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                ctx.simple_types.insert(name, (idx, child));
            }
            "notation" => {
                ctx.notations_ns
                    .insert(expanded_key(doc_tns.as_deref(), &name));
                ctx.notations.insert(name);
            }
            _ => {}
        }
    }
}

pub(super) fn register_redefinitions(ctx: &mut Ctx, idx: usize) {
    let Some(root) = ctx.docs[idx]
        .root()
        .child_elements()
        .next()
        .map(crate::dom::ElementRef::as_node)
    else {
        return;
    };
    let doc_tns = ctx.effective_ns(idx);
    let redefines: Vec<NodeHandle> = xsd_children(root)
        .filter(|&c| is_xsd(c, "redefine"))
        .map(NodeRef::handle)
        .collect();
    for redefine in redefines {
        let children: Vec<NodeHandle> =
            xsd_children(NodeRef::new(ctx.doc(idx) as &dyn Navigator, redefine))
                .map(NodeRef::handle)
                .collect();
        for child in children {
            let child_ref = NodeRef::new(ctx.doc(idx), child);
            let Some(name) = attr(child_ref, "name") else {
                continue;
            };
            match child_ref.local_name().unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "xsd_children yields checked named Elements, so this fallback is unreachable.")]
                "",
            ) {
                "complexType" => {
                    ctx.complex_types_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.complex_types.insert(name, (idx, child));
                }
                "simpleType" => {
                    ctx.simple_types_ns
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                    ctx.simple_types.insert(name, (idx, child));
                }
                "group" => {
                    ctx.groups
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                }
                "attributeGroup" => {
                    ctx.attribute_groups
                        .insert(expanded_key(doc_tns.as_deref(), &name), (idx, child));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::needless_raw_string_hashes,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use super::super::test_support::empty_ctx;
    use super::*;
    use alloc::format;

    std::thread_local! {
        static CONTEXT_COPY_BYTES: Cell<usize> = const { Cell::new(0) };
        pub(super) static HINT_NAMESPACE_ROWS: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn campaign_loading_cached_requests_keep_discovering_documents_and_shared_sources_keep_identity()
     {
        let mut loading = DocumentLoading::new(&format!(r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:include schemaLocation="a"/><xs:include schemaLocation="a"/></xs:schema>"#)).unwrap();
        assert!(!loading.pending_copy());
        assert_eq!(loading.next_request(), Some("a"));
        loading.supply(Some(format!(
            r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:include schemaLocation="b"/></xs:schema>"#
        )));
        assert_eq!(loading.next_request(), Some("b"));
        let first = loading.shared_source(1, "a");
        let again = loading.shared_source(1, "a");
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(loading.docs.len(), 2);
        assert_eq!(loading.docs[1].base_uri(), Some("a"));
        loading.supply(None);
        assert!(loading.next_request().is_none());
    }

    #[test]
    fn campaign_loading_registers_the_main_location_and_keeps_default_version_eleven_components() {
        let main: Arc<dyn Navigator + Send + Sync> = Arc::new(latest_loading_document(
            "<xs:include schemaLocation='main.xsd'/>",
        ));
        let source = super::super::schema_source::own_source_with_base(main, Some("main.xsd"));
        let mut loading = DocumentLoading::from_source(source).unwrap();
        assert!(loading.next_request().is_none());
        assert_eq!(loading.docs.len(), 1);
        loading.enqueue_hint("extra");
        assert_eq!(loading.next_request(), Some("extra"));
        loading.supply(Some(format!(r#"<xs:schema xmlns:xs="{XSD_NS}" xmlns:vc="{VC_NS}"><xs:element name="eleven" vc:minVersion="1.1"/></xs:schema>"#)));
        assert!(
            loading.docs[1]
                .root()
                .descendants()
                .any(|node| attr(node, "name").as_deref() == Some("eleven"))
        );
    }

    #[test]
    fn campaign_loading_reuses_namespace_copies_and_does_not_scan_or_enqueue_redundant_hints() {
        let mut loading =
            DocumentLoading::new(&format!(r#"<xs:schema xmlns:xs="{XSD_NS}"/>"#)).unwrap();
        loading.enqueue_hint("a");
        loading.supply(Some(format!(r#"<xs:schema xmlns:xs="{XSD_NS}"/>"#)));
        loading.pending.push_back((
            "a".into(),
            LoadKind::Chameleon,
            Some("urn:copy".into()),
            None,
        ));
        assert_eq!(loading.copy_source(), Some(1));
        loading.supply_copy();
        assert_eq!(loading.docs.len(), 3);
        assert_eq!(loading.docs[2].base_uri(), Some("a"));
        loading.pending.push_back((
            "a".into(),
            LoadKind::Chameleon,
            Some("urn:copy".into()),
            None,
        ));
        assert!(loading.copy_source().is_none());
        loading.pending.clear();
        HINT_NAMESPACE_ROWS.with(|count| count.set(0));
        loading.enqueue_hints(&[]);
        assert_eq!(HINT_NAMESPACE_ROWS.with(Cell::get), 0);
        loading.enqueue_hints(&[crate::xsd::SchemaHint {
            location: "a".into(),
            namespace: Some("urn:not-loaded".into()),
        }]);
        assert!(loading.pending.is_empty());
    }

    #[test]
    fn campaign_redefinition_and_override_scans_skip_nameless_entries_and_later_documents() {
        let body = "<xs:redefine><xs:complexType/><xs:complexType name='C'/><xs:simpleType name='S'><xs:restriction base='xs:string'/></xs:simpleType></xs:redefine>";
        let mut ctx = empty_ctx(vec![latest_loading_document(body)]);
        register_redefinitions(&mut ctx, 0);
        assert_eq!(ctx.complex_types["C"].0, 0);
        assert_eq!(ctx.simple_types["S"].0, 0);
        let document = latest_loading_document(
            "<xs:override schemaLocation='a'><xs:annotation/><xs:complexType/><xs:complexType name='C'/><xs:complexType name='C'/></xs:override>",
        );
        let ctx = empty_ctx(vec![Document::new().unwrap(), document]);
        check_override_duplicates(&ctx);
        assert_eq!(ctx.errors.borrow().len(), 1);
        assert!(ctx.errors.borrow()[0].contains("more than once"));
    }

    pub(super) fn record_context_copy(bytes: usize) {
        CONTEXT_COPY_BYTES.with(|count| count.set(count.get() + bytes));
    }

    #[test]
    fn campaign_loaded_source_contexts_copy_locations_only_for_chameleon_errors() {
        for (kind, response, copies, errors) in [
            (
                "include",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
                0,
                0,
            ),
            ("include", "<wrong/>", "target.xsd".len(), 1),
            ("import", "<wrong/>", 0, 0),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="{XSD_NS}"><xs:{kind} schemaLocation="target.xsd"/></xs:schema>"#
            );
            let mut loading = DocumentLoading::new(&source).unwrap();
            assert_eq!(loading.next_request(), Some("target.xsd"));
            let answer = Document::parse(StringEventReader::from_str(response)).unwrap();
            CONTEXT_COPY_BYTES.with(|count| count.set(0));
            loading.supply_shared_document(Some(Arc::new(answer)));
            assert_eq!(CONTEXT_COPY_BYTES.with(Cell::get), copies);
            assert_eq!(loading.load_errors.len(), errors);
            assert_eq!(loading.load_error_context.len(), errors);
        }
    }

    #[test]
    fn campaign_include_validation_continues_after_empty_documents_and_missing_locations() {
        let mut ctx = empty_ctx(vec![
            Document::new().unwrap(),
            latest_loading_document(r#"<xs:include/><xs:override schemaLocation="target"/><xs:include schemaLocation="target"/>"#),
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"/>"#,
            )).unwrap(),
        ]);
        ctx.loaded_schemas
            .insert("target".into(), LoadedSchema::Document(2));
        check_includes(&ctx);
        let errors = ctx.errors.borrow();
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("override"));
        assert!(errors[1].contains("include"));
    }

    fn latest_loading_document(body: &str) -> Document {
        Document::parse(StringEventReader::from_str(&format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#
        )))
        .unwrap()
    }

    #[test]
    fn latest_override_registration_uses_the_nonzero_owner_and_every_component_kind() {
        let definitions = r#"<xs:element name="e" type="xs:string"/><xs:attribute name="a" type="xs:string"/><xs:complexType name="C"/><xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:group name="g"><xs:sequence/></xs:group><xs:attributeGroup name="ag"/>"#;
        let source = latest_loading_document(&format!(
            r#"<xs:override schemaLocation="target"><xs:annotation/>{definitions}</xs:override>"#
        ));
        let target = latest_loading_document(definitions);
        let mut ctx = empty_ctx(vec![Document::new().unwrap(), source, target]);
        ctx.doc_effective_ns[1] = Some("urn:source".into());
        ctx.doc_effective_ns[2] = Some("urn:target".into());
        ctx.loaded_schemas
            .insert("target".into(), LoadedSchema::Document(2));
        register_overrides(&mut ctx, 1);
        assert_eq!(ctx.elements["e"].0, 1);
        assert_eq!(ctx.elements_ns[&expanded_key(Some("urn:source"), "e")].0, 1);
        assert_eq!(ctx.attributes["a"].0, 1);
        assert_eq!(ctx.complex_types["C"].0, 1);
        assert_eq!(ctx.simple_types["S"].0, 1);
        assert_eq!(ctx.groups[&expanded_key(Some("urn:source"), "g")].0, 1);
        assert_eq!(
            ctx.attribute_groups[&expanded_key(Some("urn:source"), "ag")].0,
            1
        );
    }

    #[test]
    fn latest_override_target_scan_keeps_kind_namespace_copy_and_cycle_guards() {
        for body in [
            r#"<xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>"#,
            r#"<xs:redefine schemaLocation="absent"><xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType></xs:redefine>"#,
        ] {
            let ctx = empty_ctx(vec![latest_loading_document(body)]);
            assert!(!override_target_has_component(
                &ctx,
                0,
                "complexType",
                "T",
                &mut Vec::new()
            ));
        }
        let mut ctx = empty_ctx(vec![
            latest_loading_document(r#"<xs:include schemaLocation="target"/>"#),
            latest_loading_document(""),
            latest_loading_document(r#"<xs:complexType name="T"/>"#),
            latest_loading_document(""),
        ]);
        ctx.doc_effective_ns[0] = Some("urn:source".into());
        ctx.doc_effective_ns[1] = Some("urn:other".into());
        ctx.loaded_schemas
            .insert("target".into(), LoadedSchema::Document(3));
        ctx.namespace_copies
            .insert(("target".into(), Some("urn:source".into())), 2);
        assert!(override_target_has_component(
            &ctx,
            0,
            "complexType",
            "T",
            &mut Vec::new()
        ));
        let mut ctx = empty_ctx(vec![
            latest_loading_document(r#"<xs:include schemaLocation="b"/>"#),
            latest_loading_document(r#"<xs:include schemaLocation="a"/>"#),
        ]);
        ctx.loaded_schemas
            .insert("a".into(), LoadedSchema::Document(0));
        ctx.loaded_schemas
            .insert("b".into(), LoadedSchema::Document(1));
        assert!(!override_target_has_component(
            &ctx,
            0,
            "complexType",
            "Absent",
            &mut Vec::new()
        ));
    }

    #[test]
    fn latest_import_scan_skips_empty_documents_and_distinguishes_absent_namespaces() {
        let source = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:own"><xs:import namespace="urn:own"/></xs:schema>"#)).unwrap();
        let ctx = empty_ctx(vec![Document::new().unwrap(), source]);
        check_imports(&ctx);
        assert_eq!(
            *ctx.errors.borrow(),
            vec!["xs:import may not import the schema's own namespace".to_string()]
        );
        let ctx = empty_ctx(vec![latest_loading_document("<xs:import/>")]);
        check_imports(&ctx);
        assert_eq!(*ctx.errors.borrow(), vec!["xs:import without a 'namespace' requires the enclosing schema to have a targetNamespace".to_string()]);
    }

    #[test]
    fn loading_rejects_sources_without_a_document_element() {
        let document = crate::dom::ro_store::RoBuilder::new_fragment()
            .expect("empty document")
            .finish();
        let error = DocumentLoading::from_document(Box::new(document))
            .err()
            .expect("an empty source is not a schema");
        assert_eq!(error.to_string(), "schema has no document element");
    }

    #[test]
    fn loading_queries_return_none_without_copy_and_prefer_main_document_base_uri() {
        let first = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xml:base="https://first.test/a.xsd"/>"#,
        ))
        .unwrap();
        let second = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xml:base="https://second.test/b.xsd"/>"#,
        ))
        .unwrap();
        let mut loading = DocumentLoading::from_document(Box::new(first)).unwrap();
        assert!(loading.pending_copy_source().is_none());
        loading.docs.push(Box::new(second));
        assert_eq!(
            loading.main_base_uri().as_deref(),
            Some("https://first.test/a.xsd")
        );
        loading.docs.clear();
        assert_eq!(loading.main_base_uri(), None);
    }

    #[test]
    fn registering_a_cached_schema_preserves_the_first_document_and_namespace() {
        let mut documents = Vec::new();
        let mut namespaces = Vec::new();
        let mut loaded = SecureMap::new();
        let mut errors = Vec::new();
        for namespace in ["urn:first", "urn:replacement"] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{namespace}"/>"#
            );
            let document = Document::parse(StringEventReader::from_str(&source))
                .expect("valid schema document");
            load_schema_document(
                "cached.xsd",
                LoadKind::Import,
                None,
                Some(Box::new(document)),
                &mut documents,
                &mut namespaces,
                &mut loaded,
                &mut errors,
            );
        }
        assert_eq!(documents.len(), 1);
        assert_eq!(
            namespaces.as_slice(),
            &[Some(CompactString::from("urn:first"))]
        );
        assert!(matches!(
            loaded.get("cached.xsd"),
            Some(LoadedSchema::Document(0))
        ));
        let root = documents[0]
            .root()
            .child_elements()
            .next()
            .expect("retained schema")
            .as_node();
        assert_eq!(attr(root, "targetNamespace").as_deref(), Some("urn:first"));
        let no_errors: &[String] = &[];
        assert_eq!(errors.as_slice(), no_errors);
    }

    fn no_resolve(_: &str) -> Option<String> {
        None
    }

    fn table<'a>(entries: &'a [(&'static str, String)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |loc: &str| {
            entries
                .iter()
                .find(|(l, _)| *l == loc)
                .map(|(_, t)| t.clone())
        }
    }

    fn schema(body: &str) -> String {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    }

    fn parse_resolved_schema(
        location: &str,
        kind: LoadKind,
        text: &str,
    ) -> Result<Option<OwnedDocument>, String> {
        let resolver = |_: &str| Some(text.to_string());
        let mut docs = Vec::new();
        let mut effective_namespaces = Vec::new();
        let mut loaded_schemas = SecureMap::new();
        let mut errors = Vec::new();
        load_schema_location(
            location,
            kind,
            None,
            &resolver,
            &mut docs,
            &mut effective_namespaces,
            &mut loaded_schemas,
            &mut errors,
        );
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        match loaded_schemas.get(location) {
            Some(LoadedSchema::Document(index)) => Ok(Some(docs.remove(*index))),
            Some(LoadedSchema::Missing | LoadedSchema::Malformed | LoadedSchema::NotSchema)
            | None => Ok(None),
        }
    }

    /// A chameleon target (`include`/`redefine`/`override`) must be a well-formed `xs:schema`, so a
    /// failure there is a hard error; an `import` target that is not is merely not a schema document
    /// and is quietly ignored, because its `schemaLocation` is only a hint.
    #[test]
    fn only_a_chameleon_target_turns_an_unusable_document_into_an_error() {
        let malformed = "<unclosed>";
        let not_a_schema = "<html/>";
        let good = schema("");

        assert!(
            parse_resolved_schema("x.xsd", LoadKind::Import, malformed)
                .expect("malformed import targets are optional")
                .is_none(),
            "a malformed import target is only a hint"
        );
        assert!(
            parse_resolved_schema("x.xsd", LoadKind::Import, not_a_schema)
                .expect("non-schema import targets are optional")
                .is_none(),
            "a well-formed non-schema import target is only a hint"
        );

        let err = parse_resolved_schema("x.xsd", LoadKind::Chameleon, malformed)
            .err()
            .unwrap();
        assert!(
            err.contains(r#"referenced schema "x.xsd" is not well-formed XML"#),
            "{err}"
        );
        assert_eq!(
            parse_resolved_schema("x.xsd", LoadKind::Chameleon, not_a_schema)
                .err()
                .unwrap(),
            r#"referenced schema "x.xsd" is not an xs:schema"#
        );

        assert!(
            parse_resolved_schema("x.xsd", LoadKind::Import, &good)
                .unwrap()
                .is_some(),
            "a real schema is loaded whichever way it was reached"
        );
        assert!(
            parse_resolved_schema("x.xsd", LoadKind::Chameleon, &good)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn missing_and_malformed_locations_are_memoized() {
        for (kind, resolved) in [
            (LoadKind::Import, None),
            (LoadKind::Import, Some("<unclosed>".to_string())),
            (LoadKind::Chameleon, Some("<unclosed>".to_string())),
        ] {
            let calls = Cell::new(0);
            let resolver = |_: &str| {
                calls.set(calls.get() + 1);
                resolved.clone()
            };
            let mut docs = Vec::new();
            let mut effective_namespaces = Vec::new();
            let mut loaded_schemas = SecureMap::new();
            let mut errors = Vec::new();
            for _ in 0..2 {
                load_schema_location(
                    "same.xsd",
                    kind,
                    None,
                    &resolver,
                    &mut docs,
                    &mut effective_namespaces,
                    &mut loaded_schemas,
                    &mut errors,
                );
            }

            assert_eq!(calls.get(), 1, "{resolved:?}");
        }
    }

    #[test]
    fn unavailable_include_does_not_invent_schema_components() {
        let parsed = compile(
            &schema(r#"<xs:include schemaLocation="missing.xsd"/>"#),
            &no_resolve,
        )
        .unwrap();
        assert!(parsed.elements.is_empty());
        assert!(parsed.complex_types.is_empty());
    }

    /// A no-namespace document adopts the including namespace only through a chameleon include; an
    /// import (or instance hint) leaves it in the absent namespace, and a document with a namespace
    /// of its own always keeps it.
    #[test]
    fn only_a_chameleon_include_confers_the_including_namespace() {
        let plain = Document::parse(StringEventReader::from_str(&schema(""))).unwrap();
        let owned = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:own"/>"#,
        ))
        .unwrap();

        assert_eq!(
            effective_ns_of(&plain, Some("urn:parent"), LoadKind::Chameleon).as_deref(),
            Some("urn:parent")
        );
        assert_eq!(
            effective_ns_of(&plain, Some("urn:parent"), LoadKind::Import),
            None
        );
        assert_eq!(
            effective_ns_of(&owned, Some("urn:parent"), LoadKind::Chameleon).as_deref(),
            Some("urn:own")
        );
    }

    /// Each top-level child is judged on its own: a child that is not an `include`/`import` does not
    /// end the scan of the ones after it, and an unusable target after a good one is still reported.
    #[test]
    fn every_top_level_reference_is_checked_not_just_the_first() {
        let bad_include = schema(
            r#"<xs:element name="first" type="xs:string"/>
               <xs:include schemaLocation="bad.xsd"/>"#,
        );
        let err = compile(&bad_include, &table(&[("bad.xsd", "<html/>".to_string())])).unwrap_err();
        assert!(
            err.contains(r#"xs:include "bad.xsd" does not resolve to a schema"#),
            "{err}"
        );

        let bad_import = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m">
              <xs:element name="first" type="xs:string"/>
              <xs:import namespace="urn:x" schemaLocation="notschema.xsd"/>
              <xs:import namespace="urn:y" schemaLocation="wrongns.xsd"/>
            </xs:schema>"#;
        let entries = [
            ("notschema.xsd", "<html/>".to_string()),
            (
                "wrongns.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:z"/>"#
                    .to_string(),
            ),
        ];
        let err = compile(bad_import, &table(&entries)).unwrap_err();
        assert!(
            err.contains("imported document is not an xs:schema"),
            "{err}"
        );
        assert!(
            err.contains("imported schema targetNamespace does not match the import's 'namespace'"),
            "the import after the unusable one is still checked: {err}"
        );
        assert_eq!(
            err.matches("imported schema targetNamespace does not match")
                .count(),
            1,
            "a document that is not a schema has no targetNamespace to mismatch: {err}"
        );
        assert!(
            !err.contains("is not well-formed XML"),
            "an import target is a hint, not a chameleon reference: {err}"
        );

        let malformed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m">
              <xs:import namespace="urn:x" schemaLocation="broken.xsd"/>
            </xs:schema>"#;
        let err = compile(
            malformed,
            &table(&[("broken.xsd", "<unclosed>".to_string())]),
        )
        .unwrap_err();
        assert_eq!(
            err,
            "/Q{http://www.w3.org/2001/XMLSchema}schema[1]/Q{http://www.w3.org/2001/XMLSchema}import[1]: imported document is not well-formed"
        );
    }

    /// The two `xs:import` shape rules report what they are about.
    #[test]
    fn import_shape_errors_name_the_rule_they_enforce() {
        let empty_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m">
              <xs:import namespace=""/>
            </xs:schema>"#;
        let err = compile(empty_ns, &no_resolve).unwrap_err();
        assert!(
            err.contains("xs:import 'namespace' must not be empty"),
            "{err}"
        );

        let err = compile(&schema(r#"<xs:import/>"#), &no_resolve).unwrap_err();
        assert!(
            err.contains(
                "xs:import without a 'namespace' requires the enclosing schema to have a targetNamespace"
            ),
            "{err}"
        );
    }

    /// Two `xs:override`s of *different* documents may each replace a same-named component; only two
    /// replacements of the same component for the same document are a duplicate.
    #[test]
    fn override_duplicates_are_counted_per_overridden_document() {
        let base = schema(r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#);
        let replacement = r#"<xs:complexType name="T"><xs:sequence/><xs:attribute name="x" type="xs:string"/></xs:complexType>"#;

        let distinct = schema(&format!(
            r#"<xs:override schemaLocation="a.xsd">{replacement}</xs:override>
               <xs:override schemaLocation="b.xsd">{replacement}</xs:override>"#
        ));
        let entries = [("a.xsd", base.clone()), ("b.xsd", base.clone())];
        let compiled = compile(&distinct, &table(&entries));
        assert!(
            compiled.is_ok(),
            "each override targets a different document: {compiled:?}"
        );

        let same = schema(&format!(
            r#"<xs:override schemaLocation="a.xsd">{replacement}{replacement}</xs:override>"#
        ));
        let err = compile(&same, &table(&[("a.xsd", base)])).unwrap_err();
        assert!(
            err.contains(r#"xs:override declares component "T" more than once for "a.xsd""#),
            "{err}"
        );
    }

    /// Only the seven component kinds an `xs:override` may replace are counted; anything else it
    /// contains is passed over without ending the scan of the components after it.
    #[test]
    fn override_duplicate_counting_ignores_non_component_children() {
        let base = schema(r#"<xs:complexType name="T"><xs:sequence/></xs:complexType>"#);
        let src = schema(
            r#"<xs:override schemaLocation="a.xsd">
                 <xs:sequence name="notAComponent"/>
                 <xs:sequence name="notAComponent"/>
                 <xs:complexType name="T"><xs:sequence/></xs:complexType>
                 <xs:complexType name="T"><xs:sequence/></xs:complexType>
               </xs:override>"#,
        );

        let err = compile(&src, &table(&[("a.xsd", base)]))
            .err()
            .unwrap_or_default();
        assert!(
            err.contains(r#"xs:override declares component "T" more than once for "a.xsd""#),
            "the components after a non-component child are still counted: {err}"
        );
        assert!(
            !err.contains("notAComponent"),
            "an xs:sequence inside an override is not a component: {err}"
        );
    }

    /// Every child of an `xs:override` is considered: one that overrides nothing is dropped without
    /// dropping the ones after it, and each component kind lands in its own table.
    #[test]
    fn an_override_child_that_overrides_nothing_does_not_hide_the_others() {
        let base = schema(
            r#"<xs:complexType name="Present"><xs:sequence/></xs:complexType>
               <xs:simpleType name="PresentSimple"><xs:restriction base="xs:string"/></xs:simpleType>
               <xs:attribute name="presentAttr" type="xs:string"/>"#,
        );
        let src = schema(
            r#"<xs:override schemaLocation="a.xsd">
                 <xs:complexType name="Absent"><xs:sequence/></xs:complexType>
                 <xs:complexType name="Present"><xs:sequence/><xs:attribute name="added" type="xs:string"/></xs:complexType>
                 <xs:simpleType name="PresentSimple"><xs:restriction base="xs:string"><xs:minLength value="3"/></xs:restriction></xs:simpleType>
                 <xs:attribute name="presentAttr" type="xs:int"/>
               </xs:override>
               <xs:element name="uses" type="Present"/>"#,
        );

        let compiled = compile(&src, &table(&[("a.xsd", base)])).unwrap();
        let present = compiled.complex_types.get("Present").unwrap();
        assert!(
            present.attributes.iter().any(|a| a.name == "added"),
            "the override after the ignored one is still registered"
        );
        assert!(
            !compiled.complex_types.contains_key("Absent"),
            "an override of a component that does not exist is ignored"
        );
        assert!(
            compiled
                .simple_types
                .get("PresentSimple")
                .unwrap()
                .facets
                .min_length
                == Some(3),
            "the overridden simple type replaces the original"
        );
        assert!(
            compiled
                .global_attributes
                .contains(&expanded_key(None, "presentAttr")),
            "an overridden global attribute stays globally declared"
        );
    }

    /// An `xs:override` with no `schemaLocation` overrides nothing in particular, so each of its
    /// children is registered as a component of the overriding document — under both the
    /// expanded-name index and the local-name table every reference resolution consults.
    #[test]
    fn an_untargeted_override_registers_every_component_kind_it_declares() {
        let src = schema(
            r#"<xs:override>
                 <xs:notation name="pngNotation" public="image/png"/>
                 <xs:complexType name="FreshComplex"><xs:sequence/></xs:complexType>
                 <xs:simpleType name="FreshSimple"><xs:restriction base="xs:string"/></xs:simpleType>
                 <xs:attribute name="freshAttr" type="xs:string"/>
               </xs:override>
               <xs:element name="a" type="FreshComplex"/>
               <xs:element name="b" type="FreshSimple"/>"#,
        );

        let compiled = compile(&src, &no_resolve);
        assert!(
            compiled.is_ok(),
            "an overridden type resolves by local name too: {compiled:?}"
        );
        let compiled = compiled.unwrap();
        assert!(
            compiled.notations.iter().any(|n| n == "pngNotation"),
            "the notation is registered by local name"
        );
        assert!(
            compiled
                .notations_ns
                .contains(&expanded_key(None, "pngNotation")),
            "and by expanded name"
        );
        assert!(
            compiled
                .global_attributes
                .contains(&expanded_key(None, "freshAttr")),
            "an overridden global attribute is globally declared by expanded name"
        );
    }

    /// A redefinition is keyed by the *redefining* document's own effective namespace, not by
    /// whichever document happens to have been loaded after it.
    #[test]
    fn redefinitions_are_registered_under_their_own_documents_namespace() {
        let other =
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other">
              <xs:element name="unused" type="xs:string"/>
            </xs:schema>"#
                .to_string();
        let base =
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:m">
              <xs:complexType name="T"><xs:sequence/></xs:complexType>
            </xs:schema>"#
                .to_string();
        // The import is listed first, so the imported document is loaded *before* the redefined one.
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:m="urn:m" targetNamespace="urn:m">
              <xs:import namespace="urn:other" schemaLocation="other.xsd"/>
              <xs:redefine schemaLocation="base.xsd">
                <xs:complexType name="T">
                  <xs:complexContent>
                    <xs:extension base="m:T"><xs:sequence/><xs:attribute name="added" type="xs:string"/></xs:extension>
                  </xs:complexContent>
                </xs:complexType>
              </xs:redefine>
            </xs:schema>"#;

        let compiled = compile(main, &table(&[("other.xsd", other), ("base.xsd", base)])).unwrap();
        assert_eq!(
            compiled.type_namespaces.get("T"),
            Some(&Some("urn:m".to_string())),
            "T belongs to the redefining document's namespace"
        );
        assert_eq!(
            compiled
                .complex_types_ns
                .keys()
                .filter(|k| key_local(k) == "T")
                .count(),
            1,
            "the redefinition replaces the original under one key, it does not add a second"
        );
        let t = compiled.complex_type_by(Some("urn:m"), "T").unwrap();
        assert!(
            t.attributes.iter().any(|a| a.name == "added"),
            "urn:m's T is the redefined one"
        );
    }
}
