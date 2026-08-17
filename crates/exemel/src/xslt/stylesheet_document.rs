use crate::dom::{Document, Navigator, NodeAccessError, NodeHandle, NodeRef, NodeSource};
#[cfg(test)]
use crate::dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::xslt::helpers::{
    INTERNAL_NS, INTERNAL_PREFIX, PREC_ATTR, PREC_LOW_ATTR, SOURCE_ROOT_ATTR, XSL_NS,
};
use crate::xslt::{CompilationError, CompilationResource, StylesheetOptions};
use crate::{Atom, Error, ExpandedName, Interner, NodeKind, Position, QName};
use alloc::borrow::Cow;
#[cfg(test)]
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;
use core::iter;
use core::result;

type Result<T> = result::Result<T, CompilationError>;

pub(super) type OwnedNavigator = Arc<dyn Navigator + Send + Sync>;

struct Module {
    source: OwnedNavigator,
    ids: Positions,
    href: String,
    root: NodeHandle,
}

struct Positions {
    start: usize,
    len: usize,
    #[cfg(test)]
    reference: Option<BTreeMap<usize, usize>>,
}

impl Positions {
    fn new(start: usize, len: usize) -> Self {
        Self {
            start,
            len,
            #[cfg(test)]
            reference: None,
        }
    }

    #[cfg(test)]
    fn with_reference(mut self, setting: Option<&str>) -> Self {
        self.reference = reference_positions(setting == Some("1"), self.start, self.len);
        self
    }

    // #[gamma::skip(parameter.default_shadow, tag = "timeout", reason = "Replacing every module position with zero breaks traversal progress.")]
    fn get(&self, position: usize) -> Option<usize> {
        #[cfg(test)]
        if let Some(reference) = &self.reference {
            return reference.get(&position).copied();
        }
        (position < self.len).then(||
            // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Module positions must be translated injectively to avoid traversal cycles.")]
            self.start + position)
    }
}

/// The benchmark reference table that maps each source position to its entry, when `enabled`.
#[cfg(test)]
fn reference_positions(enabled: bool, start: usize, len: usize) -> Option<BTreeMap<usize, usize>> {
    enabled.then(|| {
        (0..len)
            .map(|position| (position, start + position))
            .collect()
    })
}

/// The text of a string value that borrows from its navigator, or `None` for a computed value.
fn borrowed_text<'a>(value: &Cow<'a, str>) -> Option<&'a str> {
    match *value {
        Cow::Borrowed(text) => Some(text),
        Cow::Owned(_) => None,
    }
}

struct Entry {
    module: usize,
    source: usize,
    parent: Option<NodeHandle>,
    first_child: Option<NodeHandle>,
    next: Option<NodeHandle>,
    previous: Option<NodeHandle>,
    owned_text: Option<String>,
    expanded: Option<ExpandedName>,
    qname: Option<QName>,
    binding: Option<(Option<Atom>, Atom)>,
    precedence: Option<(String, String)>,
}

/// A cursor/atom translation table over retained modules, not a copied stylesheet tree.
///
/// Module ancestry is preserved for namespace, version, extension and xml:space scope. The
/// separately ordered declaration list supplies include expansion and import precedence.
pub(super) struct StylesheetDocument {
    modules: Vec<Module>,
    entries: Vec<Entry>,
    interner: Interner,
    root: NodeHandle,
    declarations: Vec<NodeHandle>,
    bytes: usize,
    /// Whether some `version` attribute, without a namespace or in the XSLT namespace, says
    /// anything other than `1.0`. While this is clear no node is in forward-compatible mode.
    forward_versions: bool,
}

impl fmt::Debug for StylesheetDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StylesheetDocument")
            .field("modules", &self.modules.len())
            .field("nodes", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl StylesheetDocument {
    #[cfg(test)]
    fn check_handle(&self, node: NodeHandle) {
        assert!(
            node.same_provenance(self.root) && node.index() < self.entries.len(),
            "foreign stylesheet document handle"
        );
    }

    #[cfg(test)]
    pub(super) fn new(source: OwnedNavigator, options: &StylesheetOptions) -> Result<Self> {
        Self::with_base_uri(source, options, None)
    }

    fn map_dom<T>(result: result::Result<T, NodeAccessError>) -> Result<T> {
        result.map_err(|error| CompilationError::from(Error::from(error)))
    }

    fn empty() -> Result<Self> {
        let root = Self::map_dom(NodeHandle::fresh_owner())?;
        Ok(Self {
            modules: Vec::new(),
            entries: Vec::new(),
            interner: Interner::new(),
            root,
            declarations: Vec::new(),
            bytes: 0,
            forward_versions: false,
        })
    }

    pub(super) fn with_base_uri(
        source: OwnedNavigator,
        options: &StylesheetOptions,
        base_uri: Option<&str>,
    ) -> Result<Self> {
        let mut doc = Self::empty()?;
        let href = base_uri.map_or_else(String::new, |base| {
            crate::schema_loading::resolve_location(None, base)
        });
        doc.add_module(source, href, options, true)?;
        Ok(doc)
    }

    fn check_node_capacity(
        &self,
        source_nodes: usize,
        wrapper_nodes: usize,
        href: &str,
    ) -> Result<()> {
        self.entries
            .len()
            .checked_add(source_nodes)
            .and_then(|len| len.checked_add(wrapper_nodes))
            .filter(|&len| len < u32::MAX as usize)
            .ok_or_else(|| CompilationError::ResourceLimit {
                resource: CompilationResource::NavigatorNodes,
                limit: u32::MAX as usize,
                location: (!href.is_empty()).then(|| href.to_string()),
            })?;
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "module validation and cursor translation share one traversal"
    )]
    pub(super) fn add_module(
        &mut self,
        source: OwnedNavigator,
        href: String,
        options: &StylesheetOptions,
        validate: bool,
    ) -> Result<usize> {
        let tree_limit = || CompilationError::ResourceLimit {
            resource: CompilationResource::StylesheetTreeBytes,
            limit: options.max_stylesheet_tree_bytes,
            location: (!href.is_empty()).then(|| href.clone()),
        };
        let source_root =
            source.root().child_elements().next().ok_or_else(|| {
                CompilationError::stylesheet(Error::well_formedness(Position::START))
            })?;
        let ordinary = source_root.namespace_uri() == Some(XSL_NS)
            && matches!(source_root.local_name(), "stylesheet" | "transform");
        let version = if ordinary {
            source_root.attribute("version").map(Cow::into_owned)
        } else {
            source_root
                .attributes()
                .find(|attr| attr.namespace_uri() == Some(XSL_NS) && attr.local_name() == "version")
                .map(|attr| attr.value().into_owned())
        };
        let version = if validate {
            version.ok_or_else(|| {
                CompilationError::stylesheet(Error::well_formedness(Position::START).with_context(
                    if ordinary {
                        "xsl:stylesheet is missing the required version attribute"
                    } else {
                        "root is not xsl:stylesheet"
                    },
                ))
            })?
        } else {
            version.unwrap_or_else(|| {
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "With validation disabled, version is neither validated nor used to build a simplified wrapper; this fallback has no observable consumer.")]
                "1.0".to_string()
            })
        };
        if validate && !is_version(&version) {
            return Err(CompilationError::stylesheet(
                Error::well_formedness(Position::START)
                    .with_context("xsl:stylesheet version must be a number"),
            ));
        }
        if validate && ordinary {
            if version == "1.0" {
                for attribute in source_root.attributes() {
                    if attribute.namespace_uri().is_none()
                        && !matches!(
                            attribute.local_name(),
                            "version"
                                | "id"
                                | "extension-element-prefixes"
                                | "exclude-result-prefixes"
                        )
                    {
                        return Err(CompilationError::stylesheet(
                            Error::well_formedness(Position::START)
                                .with_context("unexpected attribute on xsl:stylesheet"),
                        ));
                    }
                }
            }
            for child in source_root.as_node().children() {
                if matches!(child.kind(), NodeKind::Text | NodeKind::CData)
                    && !child.string_value().trim_ascii().is_empty()
                {
                    return Err(CompilationError::stylesheet(
                        Error::well_formedness(Position::START)
                            .with_context("character data not allowed in xsl:stylesheet"),
                    ));
                }
            }
        }
        let wrapper = if validate && !ordinary {
            Some(Self::simplified_wrapper(&version)?)
        } else {
            None
        };
        let module = self.modules.len();
        let node_count = source.storage_len();
        let wrapper_node_count = wrapper.as_ref().map_or(0, |wrapper| wrapper.storage_len());
        self.check_node_capacity(node_count, wrapper_node_count, &href)?;
        // Every source position receives one consecutive entry, including detached nodes.
        let ids = Positions::new(self.entries.len(), node_count);
        let mut names = Vec::new();
        for node in
            (0..node_count).map(|position| NodeRef::from_position(source.as_ref(), position))
        {
            if let Some(name) = node.raw_expanded_name() {
                names.extend(name.namespace.map(|atom| source.interner().resolve(atom)));
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Every expanded local name is also the QName local name of that same named node; the following QName pass retains the identical atom in this set preflight.")]
                names.push(source.interner().resolve(name.local));
            }
            if let Some(name) = node.raw_qname() {
                names.extend(name.prefix.map(|atom| source.interner().resolve(atom)));
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "QName and expanded names share the same local atom; the preceding expanded-name pass already retains this name in the set preflight.")]
                names.push(source.interner().resolve(name.local));
            }
            if let Some((prefix, uri)) = node.raw_namespace_binding() {
                names.extend(prefix.map(|atom| source.interner().resolve(atom)));
                names.push(source.interner().resolve(uri));
            }
        }
        if let Some(wrapper) = &wrapper {
            #[expect(
                clippy::needless_parens_on_range_literals,
                reason = "Grouping isolates the nameless-wrapper literal mutation without suppressing neighboring preflight operations"
            )]
            for node in ((
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The fixed wrapper's storage position zero is its nameless document container, so it contributes no preflight atoms.")]
                0
            )..wrapper_node_count)
                .map(|position| NodeRef::from_position(wrapper.as_ref(), position))
            {
                if let Some(name) = node.raw_expanded_name() {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The fixed wrapper's XSLT namespace also occurs in its xsl namespace binding, preflighted below.")]
                    names.extend(name.namespace.map(|atom| wrapper.interner().resolve(atom)));
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Each fixed wrapper element/attribute local name also occurs in that node's QName pass.")]
                    names.push(wrapper.interner().resolve(name.local));
                }
                if let Some(name) = node.raw_qname() {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The fixed wrapper's only explicit prefix is xsl, also retained by its namespace-binding pass.")]
                    names.extend(name.prefix.map(|atom| wrapper.interner().resolve(atom)));
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Each fixed wrapper QName local name also occurs in that node's expanded-name pass.")]
                    names.push(wrapper.interner().resolve(name.local));
                }
                if let Some((prefix, uri)) = node.raw_namespace_binding() {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The fixed wrapper prefix xsl also occurs in its QNames; the implicit xml prefix was already preflighted from the source document.")]
                    names.extend(prefix.map(|atom| wrapper.interner().resolve(atom)));
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The fixed wrapper's XSLT URI also occurs in expanded names; the implicit XML URI was already preflighted from the source document.")]
                    names.push(wrapper.interner().resolve(uri));
                }
            }
        }
        self.interner.check_capacity_of(&names)?;
        for node in
            (0..node_count).map(|position| NodeRef::from_position(source.as_ref(), position))
        {
            self.bytes = self.bytes.checked_add(1).ok_or_else(tree_limit)?;
            let intern = |atom: Atom, interner: &mut Interner| {
                interner.try_intern(source.interner().resolve(atom))
            };
            let intern_optional = |atom: Option<Atom>, interner: &mut Interner| {
                atom.map(|atom| intern(atom, interner)).transpose()
            };
            let expanded = match node.raw_expanded_name() {
                Some(name) => Some(ExpandedName::new(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper namespace atoms were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    intern_optional(name.namespace, &mut self.interner)?,
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper local-name atoms were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    intern(name.local, &mut self.interner)?,
                )),
                None => None,
            };
            let qname = match node.raw_qname() {
                Some(name) => Some(QName {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper prefix atoms were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    prefix: intern_optional(name.prefix, &mut self.interner)?,
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper local-name atoms were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    local: intern(name.local, &mut self.interner)?,
                }),
                None => None,
            };
            let binding = match node.raw_namespace_binding() {
                Some((prefix, uri)) => Some((
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper namespace prefixes were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    intern_optional(prefix, &mut self.interner)?,
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All source and wrapper namespace URIs were capacity-preflighted together before insertion; the interner is exclusively borrowed and no new names enter between passes.")]
                    intern(uri, &mut self.interner)?,
                )),
                None => None,
            };
            if validate
                && binding.is_some_and(|(prefix, uri)| {
                    self.interner.resolve(uri) == INTERNAL_NS
                        || prefix
                            .is_some_and(|prefix| self.interner.resolve(prefix) == INTERNAL_PREFIX)
                })
            {
                return Err(CompilationError::stylesheet(
                    Error::well_formedness(Position::START).with_context(
                        "stylesheet may not declare the reserved internal namespace or prefix",
                    ),
                ));
            }
            let owned_text = match node.kind() {
                kind @ (NodeKind::Text
                | NodeKind::CData
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction
                | NodeKind::Attribute
                | NodeKind::Namespace) => {
                    let text = node.string_value();
                    self.bytes = self.bytes.checked_add(text.len()).ok_or_else(tree_limit)?;
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Among these leaf kinds only attributes have expanded names; every other leaf fails the following expanded-name version predicate.")]
                    if kind == NodeKind::Attribute
                        && text != "1.0"
                        && expanded.is_some_and(|name| self.is_version_name(name))
                    {
                        self.forward_versions = true;
                    }
                    match text {
                        Cow::Owned(text) => Some(text),
                        Cow::Borrowed(_) => None,
                    }
                }
                _ => None,
            };
            if let Some(name) = node.display_name() {
                self.bytes = self.bytes.checked_add(name.len()).ok_or_else(tree_limit)?;
            }
            if let Some(target) = node.pi_target() {
                self.bytes = self
                    .bytes
                    .checked_add(target.len())
                    .ok_or_else(tree_limit)?;
            }
            if self.bytes > options.max_stylesheet_tree_bytes {
                return Err(tree_limit());
            }
            self.entries.push(Entry {
                module,
                source: node.position(),
                parent: None,
                first_child: None,
                next: None,
                previous: None,
                owned_text,
                expanded,
                qname,
                binding,
                precedence: None,
            });
        }
        for position in 0..node_count {
            let id = ids.start + position;
            let node = NodeRef::from_position(source.as_ref(), position);
            let map = |node: Option<NodeRef<'_, dyn Navigator + Send + Sync>>| {
                node.and_then(|node| ids.get(node.position()))
                    .map(|index| self.root.with_index(index as u32))
            };
            let entry = &mut self.entries[id];
            entry.parent = map(node.parent());
            entry.first_child = map(node.first_child());
            entry.next = map(node.next_sibling());
            entry.previous = map(node.prev_sibling());
        }
        let root = self.root.with_index(
            ids.get(source_root.as_node().position())
                .expect("indexed source root") as u32,
        );
        let document_root = self.root.with_index(
            ids.get(source.storage_root())
                .expect("indexed document root") as u32,
        );
        if
        // #[gamma::skip(cond.always_false, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Module zero must initialize the document root before later modules are linked; linking it to itself creates a sibling cycle.")]
        module ==
            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Module zero must initialize the document root before later modules are linked; linking it to itself creates a sibling cycle.")]
            0
        {
            self.root = document_root;
        } else {
            // Attach module elements, not their document containers, to the compilation forest.
            let mut last = self.entries[self.root.index()]
                .first_child
                .expect("the main module's document node holds its document element");
            while let Some(next) = self.entries[last.index()].next {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sibling cursor must advance to find the last linked module.")]
                last = next;
            }
            self.entries[root.index()].parent = Some(self.root);
            self.entries[root.index()].previous = Some(last);
            self.entries[root.index()].next = None;
            self.entries[last.index()].next = Some(root);
        }
        self.modules.push(Module {
            source,
            ids,
            href,
            root,
        });
        if let Some(wrapper) = wrapper {
            self.wrap_simplified(
                // #[gamma::skip(expr.increment, tag = "timeout", reason = "The wrapper must use the current module; the next module index corrupts the flattened traversal links.")]
                module, wrapper,
            )?;
        }
        Ok(module)
    }

    fn build_simplified_wrapper(version: &str) -> result::Result<Document, NodeAccessError> {
        // Only the wrapper instructions are synthetic; the literal result subtree stays in its
        // original navigator.
        let mut wrapper = Document::new()?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The fresh default-limits wrapper contains only a document root. Its fixed expanded name and the first synthetic element cannot exhaust either node or atom admission; allocation failures panic before returning a Result.")]
        let stylesheet = wrapper.create_element_ns_handle(
            Some(XSL_NS),
            // #[gamma::skip(option.some_to_none, literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Synthetic wrapper instructions are matched only by XSL_NS and local name, never serialized or exported: document('') exposes original module.source instead. Their chosen lexical prefix does not enter original-source namespace resolution, which forwards to that source navigator.")]
            Some("xsl"),
            "stylesheet",
        )?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "Document::new() uses DocumentLimits::MAX (text_length = u32::MAX); failing set_attribute on a validated numeric version requires a >4 GiB version string and exhausts memory.")]
        wrapper.set_attribute(stylesheet, "version", version)?;
        wrapper.append_child(wrapper.root_handle().as_node(), stylesheet);
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The fresh default-limits wrapper contains only the root, stylesheet and version attribute. A fixed valid XSL_NS/template expanded name and one further node cannot fail atom or node admission.")]
        let template = wrapper.create_element_ns_handle(
            Some(XSL_NS),
            // #[gamma::skip(option.some_to_none, literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Only this synthetic template's XSL_NS/local expanded name is consumed. Its private wrapper is not serialized/exported, original namespace lookups forward to module.source, and document('') returns that original source rather than this wrapper.")]
            Some("xsl"),
            "template",
        )?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The fixed unqualified match attribute and literal / value are valid and add only one fixed atom/node to this fresh tiny default-limits wrapper, so no returned validation or capacity error is possible.")]
        wrapper.set_attribute(template, "match", "/")?;
        wrapper.append_child(stylesheet, template);
        Ok(wrapper)
    }

    fn simplified_wrapper(version: &str) -> Result<OwnedNavigator> {
        Self::map_dom(Self::build_simplified_wrapper(version)).map(|wrapper| Arc::new(wrapper) as _)
    }

    fn wrap_simplified(&mut self, module: usize, source: OwnedNavigator) -> Result<()> {
        let unlimited = StylesheetOptions::new().with_max_stylesheet_tree_bytes(usize::MAX);
        let source_bytes = self.bytes;
        let synthetic = self.add_module(
            source,
            String::new(),
            &unlimited,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The false replacement disables validation only for the internally constructed simplified wrapper. simplified_wrapper creates an ordinary XSLT stylesheet/template with fixed legal names, no reserved internal namespace or unexpected attributes/text, and the original source version already passed is_version. It cannot itself request simplified wrapping. Every skipped validation must succeed; node/name/byte capacity accounting, atom/entry insertion, forest links, and retained forward-version flags are outside those validation guards and unchanged. Only redundant successful checks are removed, adding no work or memory.")]
            true,
        )?;
        self.bytes = source_bytes;
        // #[gamma::skip(expr.increment, tag = "timeout", reason = "Using the next module as the literal root corrupts flattened traversal links.")]
        let literal = self.modules[module].root;
        let synthetic_root = self.modules[synthetic].root;
        let template = NodeRef::new(self, synthetic_root)
            .first_child()
            .map(NodeRef::handle)
            .expect("synthetic template");
        let parent = self.entries[literal.index()].parent;
        let previous = self.entries[literal.index()].previous;
        let next = self.entries[literal.index()].next;
        // Replace the literal root in the forest by its wrapper, and remove the appended wrapper.
        let last = self.entries[synthetic_root.index()]
            .previous
            .expect("add_module attaches the wrapper after an existing module root");
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The old tail must be detached before the synthetic wrapper is relinked.")]
        self.entries[last.index()].next = None;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "module zero retains its source document root, and every later add_module attaches its module root directly to that same compilation-forest root. add_module for the synthetic wrapper likewise attaches synthetic_root to self.root before wrap_simplified rewires it. Reassigning this already-identical parent therefore changes no handle, link, traversal, work, or allocation.")]
        self.entries[synthetic_root.index()].parent = parent;
        self.entries[synthetic_root.index()].previous = previous;
        self.entries[synthetic_root.index()].next = next.filter(|&node|
            // #[gamma::skip(relational.ne_to_eq, tag = "timeout", reason = "The wrapper must not become its own next sibling.")]
            node != synthetic_root);
        if let Some(previous) = previous {
            self.entries[previous.index()].next = Some(synthetic_root);
        } else {
            let parent = parent.expect("a module's document element always has a parent");
            self.entries[parent.index()].first_child = Some(synthetic_root);
        }
        if let Some(next) = self.entries[synthetic_root.index()].next {
            self.entries[next.index()].previous = Some(synthetic_root);
        }
        self.entries[template.index()].first_child = Some(literal);
        self.entries[literal.index()].parent = Some(template);
        self.entries[literal.index()].previous = None;
        self.entries[literal.index()].next = None;
        self.modules[module].root = synthetic_root;
        Ok(())
    }

    fn is_version_name(&self, name: ExpandedName) -> bool {
        self.interner.resolve(name.local) == "version"
            && name
                .namespace
                .is_none_or(|namespace| self.interner.resolve(namespace) == XSL_NS)
    }

    /// Whether any node can be in forward-compatible mode. When this is `false`, every
    /// `version` that could put a node in that mode says `1.0`.
    pub(super) fn has_forward_versions(&self) -> bool {
        self.forward_versions
    }

    pub(super) fn finish_level(&mut self, body: Vec<NodeHandle>, precedence: i32, low: i32) {
        for node in body {
            self.entries[node.index()].precedence = Some((precedence.to_string(), low.to_string()));
            self.declarations.push(node);
        }
    }

    pub(super) fn module_root(&self, module: usize) -> NodeHandle {
        self.modules[module].root
    }

    pub(super) fn root(&self) -> SheetRef<'_> {
        NodeRef::from_position(self, self.storage_root())
    }
    pub(super) fn declarations(&self) -> impl Iterator<Item = SheetRef<'_>> + '_ {
        self.declarations
            .iter()
            .map(|&node| NodeRef::new(self, node))
    }
    pub(super) fn arena_len(&self) -> usize {
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The sole production caller uses this private estimate to size the instruction, literal and extension slot caches. One extra empty cell in each cache cannot be reached by any actual stylesheet ordinal; storage_len and handle validation still use the unchanged exact entries.len().")]
        self.entries.len()
    }
    #[cfg(test)]
    pub(super) fn node_ordinal(&self, node: NodeHandle) -> usize {
        self.check_handle(node);
        node.index()
    }
    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }
    #[cfg(test)]
    pub(super) fn self_document_key(&self, node: NodeHandle) -> String {
        self.check_handle(node);
        let module = self.entries[node.index()].module;
        if module == 0 {
            String::new()
        } else {
            format!("\0xslt-module:{module}")
        }
    }
    pub(super) fn module_by_key(&self, key: &str) -> Option<OwnedNavigator> {
        key.strip_prefix("\0xslt-module:")
            .and_then(|module| module.parse::<usize>().ok())
            .and_then(|module| self.modules.get(module))
            .map(|module| Arc::clone(&module.source))
    }
    pub(super) fn module_location(&self, key: &str) -> Option<&str> {
        if key.is_empty() {
            return Some(&self.modules[0].href);
        }
        key.strip_prefix("\0xslt-module:")
            .and_then(|module| module.parse::<usize>().ok())
            .and_then(|module| self.modules.get(module))
            .map(|module| module.href.as_str())
    }
    #[cfg(test)]
    pub(super) fn node_text(&self, node: NodeHandle) -> Option<&str> {
        self.check_handle(node);
        if !matches!(
            self.kind(node),
            NodeKind::Text
                | NodeKind::CData
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction
                | NodeKind::Attribute
        ) {
            return None;
        }
        let entry = &self.entries[node.index()];
        if let Some(text) = &entry.owned_text {
            return Some(text);
        }
        Some(
            borrowed_text(
                &self.modules[entry.module]
                    .source
                    .storage_string_value(entry.source),
            )
            .expect("owned leaf values were retained while indexing"),
        )
    }
    #[cfg(test)]
    pub(super) fn attribute(&self, node: NodeHandle, name: &str) -> Option<&str> {
        self.check_handle(node);
        self.cursor_attributes(node)
            .find(|&attr| self.namespace_uri(attr).is_none() && self.local_name(attr) == Some(name))
            .and_then(|attr| self.node_text(attr))
    }
    fn translated(&self, module: usize, node: Option<usize>) -> Option<usize> {
        node.and_then(|node| self.modules[module].ids.get(node))
    }

    #[cfg(test)]
    pub(super) fn parse<'input>(
        reader: impl crate::stream::adapters::EventReader<'input>,
    ) -> Result<Self> {
        let source: OwnedNavigator = Arc::new(Document::parse(reader)?);
        let mut doc = Self::empty()?;
        doc.add_module(source, String::new(), &StylesheetOptions::new(), false)?;
        Ok(doc)
    }

    #[cfg(test)]
    pub(super) fn set_precedence(&mut self, node: NodeHandle, precedence: i32) {
        self.check_handle(node);
        self.entries[node.index()].precedence = Some((precedence.to_string(), "1".to_string()));
    }

    #[cfg(test)]
    #[expect(clippy::unwrap_used, reason = "test code")]
    pub(super) fn set_namespace(&mut self, node: NodeHandle, uri: &str) {
        self.check_handle(node);
        self.forward_versions = true;
        let uri = self.interner.intern(uri);
        self.entries[node.index()]
            .expanded
            .as_mut()
            .unwrap()
            .namespace = Some(uri);
    }

    #[cfg(test)]
    pub(super) fn set_attribute(&mut self, node: NodeHandle, name: &str, value: &str) {
        self.check_handle(node);
        let attribute = self
            .cursor_attributes(node)
            .find(|&attr| self.namespace_uri(attr).is_none() && self.local_name(attr) == Some(name))
            .or_else(|| self.cursor_first_attribute(node))
            .expect("test mutation requires an attribute slot");
        self.forward_versions = true;
        let name = self.interner.intern(name);
        self.entries[attribute.index()].expanded = Some(ExpandedName::no_namespace(name));
        self.entries[attribute.index()].qname = Some(QName::local(name));
        self.entries[attribute.index()].owned_text = Some(value.to_string());
    }
}

fn is_version(value: &str) -> bool {
    let value = value.trim();
    (
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The unchanged final conjunct requires at least one ASCII digit, which implies nonempty input. Removing only the initial nonempty guard therefore preserves the result. The only newly evaluated empty-string iterators have zero elements, so additional work is fixed, without allocation or observable error/charge effects.")]
        !value.is_empty() && value.chars().all(|c| c.is_ascii_digit() || c == '.')
    ) && value.chars().filter(|&c| c == '.').count() <= 1
        && value.bytes().any(|c| c.is_ascii_digit())
}

impl crate::dom::NodeStorage for StylesheetDocument {
    fn local_len(&self) -> usize {
        self.entries.len()
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        if handle.same_provenance(self.root) && handle.index() < self.entries.len() {
            Ok(handle.index())
        } else {
            Err(crate::dom::NodeAccessError::InvalidHandle)
        }
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.entries.len(),
            "stylesheet position outside source"
        );
        self.root
            .with_index(u32::try_from(position).expect("stylesheet source capacity"))
    }

    fn local_root(&self) -> usize {
        self.root.index()
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.modules
            .first()
            .and_then(|module| module.source.base_uri())
    }
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        let entry = &self.entries[node];
        self.modules[entry.module]
            .source
            .storage_entity_origin(entry.source)
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        let entry = &self.entries[c];
        self.modules[entry.module].source.storage_kind(entry.source)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.entries[
            // #[gamma::skip(expr.increment, expr.decrement, tag="timeout", reason="Recorded gamma timeout: navigating the wrong parent entry can form a traversal cycle.")]
            c]
            .parent
            .map(NodeHandle::index)
    }
    // #[gamma::skip(parameter.default_shadow, tag="timeout", reason="Recorded gamma timeout: repeatedly using the root child entry can form a traversal cycle.")]
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.entries[c].first_child.map(NodeHandle::index)
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.entries[c].next.map(NodeHandle::index)
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.entries[c].previous.map(NodeHandle::index)
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        let entry = &self.entries[c];
        self.translated(
            entry.module,
            self.modules[entry.module]
                .source
                .storage_first_attribute(entry.source),
        )
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        let entry = &self.entries[c];
        self.translated(
            entry.module,
            self.modules[entry.module]
                .source
                .storage_next_attribute(entry.source),
        )
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        let entry = &self.entries[c];
        self.translated(
            entry.module,
            self.modules[entry.module]
                .source
                .storage_first_namespace(entry.source),
        )
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        let entry = &self.entries[c];
        self.translated(
            entry.module,
            self.modules[entry.module]
                .source
                .storage_next_namespace(entry.source),
        )
    }
    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let chain = |mut node| {
            #[cfg(all(test, feature = "std"))]
            crate::xslt::helpers::campaign_probe::record("stylesheet-order-chain", node);
            let mut nodes = vec![node];
            while let Some(parent) = self.storage_parent(node) {
                nodes.push(parent);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The ancestor walk must advance to its parent.")]
                node = parent;
            }
            nodes.reverse();
            nodes
        };
        let a_chain = chain(a);
        let b_chain = chain(b);
        for (&left, &right) in a_chain.iter().zip(&b_chain) {
            if left != right {
                let rank = |node| {
                    self.storage_parent(node)
                        .and_then(|parent| {
                            iter::successors(self.storage_first_namespace(parent), |&node| {
                                self.storage_next_namespace(node)
                            })
                            .chain(iter::successors(
                                self.storage_first_attribute(parent),
                                |&node| self.storage_next_attribute(node),
                            ))
                            .chain(iter::successors(
                                self.storage_first_child(parent),
                                |&node| self.storage_next_sibling(node),
                            ))
                            .position(|candidate| candidate == node)
                        })
                        .unwrap_or(node)
                };
                return rank(left).cmp(&rank(right)).then_with(|| left.cmp(&right));
            }
        }
        a_chain.len().cmp(&b_chain.len())
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.entries[c].expanded
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.entries[c].qname
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        let entry = &self.entries[c];
        if let Some(text) = &entry.owned_text {
            return Cow::Borrowed(text);
        }
        self.modules[entry.module]
            .source
            .storage_string_value(entry.source)
    }
    fn local_interner(&self) -> &Interner {
        &self.interner
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        let entry = &self.entries[c];
        self.modules[entry.module]
            .source
            .storage_pi_target(entry.source)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        let entry = &self.entries[c];
        self.modules[entry.module]
            .source
            .storage_namespace_node_name(entry.source)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.entries[c].binding
    }
    fn local_resolve_prefix(&self, elem: usize, prefix: Option<&str>) -> Option<&str> {
        {
            let entry = &self.entries[elem];
            self.modules[entry.module]
                .source
                .storage_resolve_prefix(entry.source, prefix)
        }
    }
}

pub(super) type SheetRef<'a> = crate::dom::NodeRef<'a, StylesheetDocument>;

impl<'a> crate::dom::NodeRef<'a, StylesheetDocument> {
    pub(in crate::xslt) fn stylesheet_module_href(self) -> &'a str {
        let doc = self.document();
        &doc.modules[doc.entries[self.position()].module].href
    }

    pub(in crate::xslt) fn stylesheet_document_key(self) -> String {
        let module = self.document().entries[self.position()].module;
        if module == 0 {
            String::new()
        } else {
            format!("\0xslt-module:{module}")
        }
    }

    pub(in crate::xslt) fn stylesheet_internal_attribute(self, name: &str) -> Option<&'a str> {
        let doc = self.document();
        let entry = &doc.entries[self.position()];
        match name {
            PREC_ATTR => entry.precedence.as_ref().map(|value| value.0.as_str()),
            PREC_LOW_ATTR => entry.precedence.as_ref().map(|value| value.1.as_str()),
            SOURCE_ROOT_ATTR => {
                let module = &doc.modules[entry.module];
                (module.root.index() == self.position() && !module.href.is_empty())
                    .then_some(module.href.as_str())
            }
            _ => None,
        }
    }

    pub(in crate::xslt) fn stylesheet_text(self) -> Option<&'a str> {
        if !matches!(
            self.kind(),
            NodeKind::Text
                | NodeKind::CData
                | NodeKind::Comment
                | NodeKind::ProcessingInstruction
                | NodeKind::Attribute
        ) {
            return None;
        }
        Some(
            borrowed_text(&self.string_value())
                .expect("owned stylesheet leaf values were retained while indexing"),
        )
    }

    pub(in crate::xslt) fn stylesheet_attribute(self, name: &str) -> Option<&'a str> {
        self.as_element()?
            .attributes()
            .find(|attribute| {
                attribute.namespace_uri().is_none() && attribute.local_name() == name
            })?
            .as_node()
            .stylesheet_text()
    }
}

#[cfg(test)]
pub(super) mod capacity_tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::dom::NodeStorage;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use core::error;
    use std::panic;

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_stylesheet_and_wrapper_mints_propagate_exhaustion() {
        let source: OwnedNavigator = Arc::new(Document::new().unwrap());
        crate::dom::DocTag::with_identity_exhausted(|| {
            assert_eq!(
                StylesheetDocument::with_base_uri(source, &StylesheetOptions::new(), None,)
                    .err()
                    .unwrap()
                    .category(),
                crate::ErrorCategory::ResourceLimit,
            );
            assert_eq!(
                StylesheetDocument::simplified_wrapper("1.0")
                    .err()
                    .unwrap()
                    .category(),
                crate::ErrorCategory::ResourceLimit,
            );
        });
        let simplified: OwnedNavigator = Arc::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<r xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="1.0"/>"#,
            ))
            .unwrap(),
        );
        let mut sheet = StylesheetDocument::empty().unwrap();
        crate::dom::DocTag::with_identity_exhausted(|| {
            assert_eq!(
                sheet
                    .add_module(simplified, String::new(), &StylesheetOptions::new(), true)
                    .err()
                    .unwrap()
                    .category(),
                crate::ErrorCategory::ResourceLimit,
            );
        });
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_stylesheet_self_order_avoids_two_ancestry_allocations() {
        let doc = StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a><b/></a></r>",
        ))
        .unwrap();
        let position = doc.root().descendants().last().unwrap().position();
        let (order, chains) =
            crate::xslt::helpers::campaign_probe::measure("stylesheet-order-chain", || {
                doc.local_document_order(position, position)
            });
        assert_eq!(order, Ordering::Equal);
        assert_eq!(chains, [] as [usize; 0]);
    }

    #[test]
    fn interrupted_campaign_main_module_metadata_preserves_nonzero_roots_and_attribute_namespaces()
    {
        for element_first in [false, true] {
            let source: OwnedNavigator = Arc::new(ProbeNavigator {
                document: Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
                     xmlns:p='urn:p' p:version='foreign' version='1.0'/>",
                ))
                .unwrap(),
                storage_len: None,
                element_first,
                stop_before_names: false,
            });
            let document = StylesheetDocument::new(source, &StylesheetOptions::new()).unwrap();
            assert!(!document.has_forward_versions());
            assert_eq!(document.root().kind(), NodeKind::Document);
            assert_eq!(document.root().stylesheet_attribute("version"), None);
            let root = document.root().child_elements().next().unwrap().as_node();
            assert_eq!(root.stylesheet_attribute("version"), Some("1.0"));
            assert_eq!(root.stylesheet_document_key(), "");
            assert_eq!(root.stylesheet_internal_attribute(SOURCE_ROOT_ATTR), None);
        }
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn interrupted_campaign_reference_position_campaign_uses_the_requested_lookup_plan() {
        let positions = Positions::new(37, 3);
        assert!(positions.reference.is_none());
        if let Some(reference) = &positions.reference {
            assert_eq!(reference.len(), 3);
            assert_eq!(reference.get(&0), Some(&37));
            assert_eq!(reference.get(&2), Some(&39));
        }
        assert_eq!(positions.get(0), Some(37));
        assert_eq!(positions.get(2), Some(39));
        assert_eq!(positions.get(3), None);
    }

    #[test]
    fn interrupted_campaign_version_grammar_rejects_bad_characters_multiple_dots_and_digitless_values()
     {
        for value in ["1", "1.0", " .5 ", "5.", "0", "0002.03"] {
            assert!(is_version(value), "{value:?}");
        }
        for value in [
            "", " ", ".", "..", "1.2.3", "x1", "1x", "1e2", "+1", "-1", "١",
        ] {
            assert!(!is_version(value), "{value:?}");
        }
        let unrelated =
            StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:e='urn:extension' e:version='2.0'/>",
            ))
            .unwrap();
        assert!(!unrelated.has_forward_versions());
    }

    #[test]
    fn interrupted_campaign_stylesheet_handles_reject_the_first_out_of_range_ordinal() {
        let doc =
            StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .unwrap();
        let invalid = doc
            .root
            .with_index(u32::try_from(doc.entries.len()).unwrap());
        assert_eq!(
            doc.local_resolve(invalid),
            Err(crate::dom::NodeAccessError::InvalidHandle)
        );
    }

    fn interrupted_source_bytes(source: &dyn Navigator) -> usize {
        (0..source.storage_len())
            .map(|position| {
                let node = NodeRef::from_position(source, position);
                1 + if matches!(
                    node.kind(),
                    NodeKind::Text
                        | NodeKind::CData
                        | NodeKind::Comment
                        | NodeKind::ProcessingInstruction
                        | NodeKind::Attribute
                        | NodeKind::Namespace
                ) {
                    node.string_value().len()
                } else {
                    0
                } + node.display_name().map_or(0, |name| name.len())
                    + node.pi_target().map_or(0, str::len)
            })
            .sum()
    }

    #[test]
    fn interrupted_campaign_simplified_wrapper_retains_source_bytes_and_relinks_siblings_and_ancestors()
     {
        let source: OwnedNavigator = Arc::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<?before x?><literal xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
                 xsl:version='1.0'><child/></literal><!--after-->",
            ))
            .unwrap(),
        );
        let expected = interrupted_source_bytes(source.as_ref());
        let doc = StylesheetDocument::new(
            source,
            &StylesheetOptions::new().with_max_stylesheet_tree_bytes(expected),
        )
        .unwrap();
        assert_eq!(doc.bytes(), expected);
        let stylesheet = doc.root().child_elements().next().unwrap().as_node();
        let template = stylesheet.child_elements().next().unwrap().as_node();
        let literal = template.first_child().unwrap();
        assert_eq!(literal.local_name(), Some("literal"));
        assert_eq!(template.children().count(), 1);
        assert_eq!(literal.parent(), Some(template));
        assert_eq!(literal.prev_sibling(), None);
        assert_eq!(literal.next_sibling(), None);
        assert_eq!(stylesheet.parent(), Some(doc.root()));
        for parent in [stylesheet, template] {
            assert_eq!(
                doc.document_order(parent.handle(), literal.handle()),
                Ordering::Less
            );
            assert_eq!(
                doc.document_order(literal.handle(), parent.handle()),
                Ordering::Greater
            );
        }
    }

    #[test]
    fn interrupted_campaign_internal_wrapper_accepts_the_exact_maximum_temporary_byte_count() {
        let wrapper = StylesheetDocument::simplified_wrapper("1.0").unwrap();
        let bytes = interrupted_source_bytes(wrapper.as_ref());
        let mut doc =
            StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<literal xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:version='1.0'/>",
            ))
            .unwrap();
        doc.bytes = usize::MAX - bytes;
        doc.wrap_simplified(0, wrapper).unwrap();
        assert_eq!(doc.bytes, usize::MAX - bytes);
    }

    pub(in crate::xslt) struct ProbeNavigator {
        pub(in crate::xslt) document: Document,
        pub(in crate::xslt) storage_len: Option<usize>,
        pub(in crate::xslt) element_first: bool,
        pub(in crate::xslt) stop_before_names: bool,
    }

    impl ProbeNavigator {
        fn physical(&self, n: usize) -> usize {
            if self.element_first && n < 2 {
                1 - n
            } else {
                n
            }
        }
        fn link(&self, n: Option<usize>) -> Option<usize> {
            n.map(|n| self.physical(n))
        }
    }

    impl NodeStorage for ProbeNavigator {
        fn local_len(&self) -> usize {
            self.storage_len
                .unwrap_or_else(|| self.document.storage_len())
        }
        fn local_resolve(
            &self,
            handle: NodeHandle,
        ) -> result::Result<usize, crate::dom::NodeAccessError> {
            self.document
                .storage_resolve(handle)
                .map(|n| self.physical(n))
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.document.storage_handle(self.physical(position))
        }
        fn local_root(&self) -> usize {
            self.physical(self.document.storage_root())
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.document.storage_kind(self.physical(c))
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_parent(self.physical(c)))
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_first_child(self.physical(c)))
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_next_sibling(self.physical(c)))
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_prev_sibling(self.physical(c)))
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_first_attribute(self.physical(c)))
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_next_attribute(self.physical(c)))
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_first_namespace(self.physical(c)))
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.link(self.document.storage_next_namespace(self.physical(c)))
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            a == b
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.document
                .storage_document_order(self.physical(a), self.physical(b))
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            assert!(
                !(self.stop_before_names && c == 0),
                "capacity admission reached name traversal"
            );
            self.document.storage_expanded_name(self.physical(c))
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.document.storage_qname(self.physical(c))
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.document.storage_string_value(self.physical(c))
        }
        fn local_interner(&self) -> &Interner {
            self.document.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.document.storage_pi_target(self.physical(c))
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.document.storage_namespace_node_name(self.physical(c))
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.document.storage_namespace_binding(self.physical(c))
        }
    }

    #[test]
    fn stopped_campaign_module_capacity_is_rejected_before_storage_admission() {
        let mut doc = StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<seed/>"),
        )
        .unwrap();
        for length in [u32::MAX as usize, usize::MAX] {
            let source: OwnedNavigator = Arc::new(ProbeNavigator {
                document: Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    "<r/>",
                ))
                .unwrap(),
                storage_len: Some(length),
                element_first: false,
                stop_before_names: false,
            });
            let before = doc.entries.len();
            assert!(matches!(
                doc.add_module(source, "big.xsl".into(), &StylesheetOptions::new(), false)
                    .unwrap_err(),
                CompilationError::ResourceLimit {
                    resource: CompilationResource::NavigatorNodes,
                    ..
                }
            ));
            assert_eq!(doc.entries.len(), before);
        }
        let source: OwnedNavigator = Arc::new(ProbeNavigator {
            document: Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>"))
                .unwrap(),
            storage_len: Some(u32::MAX as usize - 1 - doc.entries.len()),
            element_first: false,
            stop_before_names: true,
        });
        let admitted = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            doc.add_module(source, String::new(), &StylesheetOptions::new(), false)
        }));
        let payload = admitted
            .expect_err("the exact no-wrapper capacity must reach the bounded traversal sentinel");
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied());
        assert_eq!(message, Some("capacity admission reached name traversal"));
    }

    #[test]
    fn stopped_campaign_first_source_position_and_wrapper_overflow_are_checked() {
        let source: OwnedNavigator = Arc::new(ProbeNavigator {
            document: Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<uniqueRoot/>",
            ))
            .unwrap(),
            storage_len: None,
            element_first: true,
            stop_before_names: false,
        });
        let mut doc = StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<seed/>"),
        )
        .unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
        let before = (doc.bytes, doc.entries.len());
        doc.add_module(source, String::new(), &StylesheetOptions::new(), false)
            .unwrap_err();
        assert_eq!((doc.bytes, doc.entries.len()), before);
        let source: OwnedNavigator = Arc::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:version='1.0'/>",
            ))
            .unwrap(),
        );
        let size: usize = (0..source.storage_len())
            .map(|i| {
                let n = NodeRef::from_position(source.as_ref(), i);
                1 + if matches!(
                    n.kind(),
                    NodeKind::Text
                        | NodeKind::CData
                        | NodeKind::Comment
                        | NodeKind::ProcessingInstruction
                        | NodeKind::Attribute
                        | NodeKind::Namespace
                ) {
                    n.string_value().len()
                } else {
                    0
                } + n.display_name().map_or(0, |n| n.len())
                    + n.pi_target().map_or(0, str::len)
            })
            .sum();
        let mut doc = StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<seed/>"),
        )
        .unwrap();
        doc.bytes = usize::MAX - size;
        let error = doc
            .add_module(
                source,
                String::new(),
                &StylesheetOptions::new().with_max_stylesheet_tree_bytes(usize::MAX),
                true,
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::StylesheetTreeBytes,
                ..
            }
        ));
    }

    #[test]
    fn stopped_campaign_module_accounting_is_exact_and_overflow_is_an_error() {
        let source = || {
            Arc::new(
                Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    "<r a='value'>text<!--note--><?p data?></r>",
                ))
                .unwrap(),
            ) as OwnedNavigator
        };
        let original = source();
        let expected: usize = (0..original.storage_len())
            .map(|i| {
                let node = NodeRef::from_position(original.as_ref(), i);
                1 + match node.kind() {
                    NodeKind::Text
                    | NodeKind::CData
                    | NodeKind::Comment
                    | NodeKind::ProcessingInstruction
                    | NodeKind::Attribute
                    | NodeKind::Namespace => node.string_value().len(),
                    _ => 0,
                } + node.display_name().map_or(0, |name| name.len())
                    + node.pi_target().map_or(0, str::len)
            })
            .sum();
        let mut raw = StylesheetDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<seed/>"),
        )
        .unwrap();
        raw.bytes = 0;
        raw.add_module(
            original,
            String::new(),
            &StylesheetOptions::new().with_max_stylesheet_tree_bytes(expected),
            false,
        )
        .unwrap();
        assert_eq!(raw.bytes, expected);
        let mut prefix = 0usize;
        for i in 0..source().storage_len() {
            let input = source();
            let n = NodeRef::from_position(input.as_ref(), i);
            let text = if matches!(
                n.kind(),
                NodeKind::Text
                    | NodeKind::CData
                    | NodeKind::Comment
                    | NodeKind::ProcessingInstruction
                    | NodeKind::Attribute
                    | NodeKind::Namespace
            ) {
                n.string_value().len()
            } else {
                0
            };
            for charge in [
                1,
                text,
                n.display_name().map_or(0, |name| name.len()),
                n.pi_target().map_or(0, str::len),
            ] {
                if charge > 0 {
                    let mut raw = StylesheetDocument::parse(
                        crate::stream::adapters::StringEventReader::from_str("<seed/>"),
                    )
                    .unwrap();
                    raw.bytes = usize::MAX - prefix;
                    raw.add_module(
                        source(),
                        String::new(),
                        &StylesheetOptions::new().with_max_stylesheet_tree_bytes(usize::MAX),
                        false,
                    )
                    .unwrap_err();
                }
                prefix += charge;
            }
        }
        for limit in [expected - 1, usize::MAX] {
            let mut raw = StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<seed/>"),
            )
            .unwrap();
            raw.bytes = if limit == usize::MAX { usize::MAX } else { 0 };
            let error = raw
                .add_module(
                    source(),
                    "module.xsl".into(),
                    &StylesheetOptions::new().with_max_stylesheet_tree_bytes(limit),
                    false,
                )
                .unwrap_err();
            assert!(matches!(
                error,
                CompilationError::ResourceLimit {
                    resource: CompilationResource::StylesheetTreeBytes,
                    ..
                }
            ));
        }
    }

    #[test]
    fn stopped_campaign_unvalidated_roots_and_import_links_keep_their_original_shape() {
        let raw = StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0' future='yes'>raw</xsl:stylesheet>"
        )).unwrap();
        assert_eq!(
            raw.root().child_elements().next().unwrap().local_name(),
            "stylesheet"
        );
        for (version, text, valid) in [
            ("2.0", "", true),
            ("1.0", "bad", false),
            ("2.0", "bad", false),
        ] {
            let xml = format!(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='{version}' future='yes'>{text}</xsl:stylesheet>"
            );
            let result = StylesheetDocument::new(
                Arc::new(
                    Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                        .unwrap(),
                ),
                &StylesheetOptions::new(),
            );
            assert_eq!(result.is_ok(), valid);
        }
        let mut doc = raw;
        let source = Arc::new(
            Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<second/><?after tail?>",
            ))
            .unwrap(),
        );
        let module = doc
            .add_module(
                source,
                "second.xsl".into(),
                &StylesheetOptions::new(),
                false,
            )
            .unwrap();
        let children: Vec<_> = doc.root().children().collect();
        assert_eq!(children.len(), 2);
        assert_eq!(children[1].local_name(), Some("second"));
        assert_eq!(children[1].parent(), Some(doc.root()));
        assert_eq!(children[1].next_sibling(), None);
        assert_eq!(children[1].prev_sibling(), Some(children[0]));
        assert_eq!(doc.modules[module].root, children[1].handle());
        assert!(doc.entries.iter().all(|e| e.owned_text.is_none()));
        assert_eq!(children[1].stylesheet_internal_attribute(PREC_ATTR), None);
    }

    #[test]
    fn stopped_campaign_source_names_fail_preflight_without_partial_insertion() {
        for missing in ["urn:detached", "p", "unused", "urn:unused"] {
            let mut source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:unused='urn:unused'/>",
            ))
            .unwrap();
            source
                .create_element_ns_handle(Some("urn:detached"), Some("p"), "detached")
                .unwrap();
            let source: OwnedNavigator = Arc::new(source);
            let mut doc = StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<seed/>"),
            )
            .unwrap();
            for i in 0..source.storage_len() {
                let n = NodeRef::from_position(source.as_ref(), i);
                let mut atoms = Vec::new();
                if let Some(e) = n.raw_expanded_name() {
                    atoms.extend(e.namespace);
                    atoms.push(e.local);
                }
                if let Some(q) = n.raw_qname() {
                    atoms.extend(q.prefix);
                    atoms.push(q.local);
                }
                if let Some((p, u)) = n.raw_namespace_binding() {
                    atoms.extend(p);
                    atoms.push(u);
                }
                for atom in atoms {
                    let name = source.interner().resolve(atom);
                    if name != missing {
                        doc.interner.try_intern(name).unwrap();
                    }
                }
            }
            doc.interner
                .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
            let before = (doc.bytes, doc.entries.len(), doc.modules.len());
            assert!(
                doc.add_module(source, String::new(), &StylesheetOptions::new(), false)
                    .is_err(),
                "{missing}"
            );
            assert_eq!(
                (doc.bytes, doc.entries.len(), doc.modules.len()),
                before,
                "{missing}"
            );
        }
    }

    #[test]
    fn simplified_version_is_selected_by_both_namespace_and_local_name() {
        for (xml, valid) in [
            (
                "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:exclude-result-prefixes='#all' xsl:version='1.0'/>",
                true,
            ),
            (
                "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:other='1.0'/>",
                false,
            ),
            (
                "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:p' p:version='1.0'/>",
                false,
            ),
        ] {
            let source = Arc::new(
                Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap(),
            );
            let result = StylesheetDocument::new(source, &StylesheetOptions::new());
            if valid {
                let document = result.unwrap();
                assert_eq!(
                    document
                        .root()
                        .child_elements()
                        .next()
                        .unwrap()
                        .local_name(),
                    "stylesheet"
                );
            } else {
                let error = result.unwrap_err();
                assert!(matches!(&error, CompilationError::Stylesheet { .. }));
                if let CompilationError::Stylesheet { error, .. } = error {
                    assert_eq!(error.context(), Some("root is not xsl:stylesheet"));
                }
            }
        }
    }

    #[test]
    fn raw_modules_accept_unvalidated_version_metadata() {
        for xml in [
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='not-a-number'/>",
            "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:version='not-a-number'/>",
            "<out/>",
        ] {
            let raw = StylesheetDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(xml),
            )
            .unwrap();
            assert_eq!(raw.root().child_elements().count(), 1);
            assert_eq!(raw.modules.len(), 1);
            if xml.contains("not-a-number") {
                let source = Arc::new(
                    Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                        .unwrap(),
                );
                let error = StylesheetDocument::new(source, &StylesheetOptions::new()).unwrap_err();
                assert!(matches!(&error, CompilationError::Stylesheet { .. }));
                if let CompilationError::Stylesheet { error, .. } = error {
                    assert_eq!(
                        error.context(),
                        Some("xsl:stylesheet version must be a number")
                    );
                }
            }
        }
    }

    #[test]
    fn ordinary_stylesheets_require_both_the_xslt_namespace_and_a_stylesheet_name() {
        for xml in [
            "<stylesheet version='1.0'/>",
            "<stylesheet xmlns='urn:not-xslt' version='1.0'/>",
            "<xsl:literal xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/>",
        ] {
            let source =
                Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap();
            let error =
                StylesheetDocument::new(Arc::new(source), &StylesheetOptions::new()).unwrap_err();
            assert!(
                matches!(&error, CompilationError::Stylesheet { .. }),
                "{xml}"
            );
            if let CompilationError::Stylesheet { error, .. } = error {
                assert_eq!(error.context(), Some("root is not xsl:stylesheet"), "{xml}");
            }
        }
    }

    #[test]
    fn tree_byte_limit_reports_an_import_location_but_not_an_empty_principal_location() {
        let parse = || {
            Arc::new(
                Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
                ))
                .unwrap(),
            ) as OwnedNavigator
        };
        let budget = StylesheetOptions::new().with_max_stylesheet_tree_bytes(0);
        for href in ["", "imported.xsl"] {
            let mut document = StylesheetDocument::new(parse(), &StylesheetOptions::new()).unwrap();
            let error = document
                .add_module(parse(), href.into(), &budget, false)
                .unwrap_err();
            let CompilationError::ResourceLimit {
                resource,
                limit,
                location,
            } = error
            else {
                unreachable!("expected a stylesheet tree budget error");
            };
            assert_eq!(resource, CompilationResource::StylesheetTreeBytes);
            assert_eq!(limit, 0);
            assert_eq!(location.as_deref(), (!href.is_empty()).then_some(href));
        }
    }

    #[test]
    fn source_and_wrapper_node_limits_reject_exact_exhaustion_and_overflow() {
        let doc = StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<literal/>",
        ))
        .unwrap();
        let available = u32::MAX as usize - 1 - doc.entries.len();
        doc.check_node_capacity(available, 0, "").unwrap();
        doc.check_node_capacity(available - 1, 1, "").unwrap();
        for href in ["", "module.xsl"] {
            for (source, wrapper) in [
                (available + 1, 0),
                (available, 1),
                (usize::MAX, 0),
                (usize::MAX - doc.entries.len(), 1),
            ] {
                let error = doc.check_node_capacity(source, wrapper, href).unwrap_err();
                let CompilationError::ResourceLimit {
                    resource,
                    limit,
                    location,
                } = error
                else {
                    unreachable!("capacity failure must retain the resource budget")
                };
                assert_eq!(resource, CompilationResource::NavigatorNodes);
                assert_eq!(limit, u32::MAX as usize);
                assert_eq!(location.as_deref(), (!href.is_empty()).then_some(href));
            }
        }
    }

    #[test]
    fn simplified_modules_preserve_markup_order_identity_and_source_metadata() {
        let source = Document::parse_with_options(
            crate::stream::adapters::StringEventReader::from_str(concat!(
                "<?before source?>",
                "<out xmlns:xsl='http://www.w3.org/1999/XSL/Transform'",
                " xmlns:p='urn:p' xmlns:q='urn:q'",
                " xsl:version='1.0' a='one' b='two'>value</out>",
                "<?after source?>",
            )),
            &crate::dom::DocumentLoadOptions::default()
                .with_base_uri("https://source.test/main.xsl"),
            None,
        )
        .unwrap();
        let original_root = source.root_handle().as_node();
        let view = StylesheetDocument::with_base_uri(
            Arc::new(source),
            &StylesheetOptions::new(),
            Some("https://context.test/main.xsl"),
        )
        .unwrap();
        assert_eq!(view.base_uri(), Some("https://source.test/main.xsl"));
        assert_eq!(
            view.module_location(""),
            Some("https://context.test/main.xsl")
        );
        assert_eq!(
            format!("{view:?}"),
            format!(
                "StylesheetDocument {{ modules: 2, nodes: {}, .. }}",
                view.entries.len()
            )
        );
        let children: Vec<_> = view.root().children().collect();
        assert_eq!(children.len(), 3);
        assert_eq!(children[0].pi_target(), Some("before"));
        assert_eq!(children[2].pi_target(), Some("after"));
        assert_eq!(children[1].local_name(), Some("stylesheet"));
        assert_eq!(children[1].prev_sibling(), Some(children[0]));
        assert_eq!(children[2].prev_sibling(), Some(children[1]));
        let literal = view
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("out"))
            .unwrap();
        assert_eq!(literal.stylesheet_text(), None);
        assert_eq!(literal.stylesheet_internal_attribute("unknown"), None);
        let namespaces: Vec<_> = literal.namespace_nodes().collect();
        let attributes: Vec<_> = literal.attribute_nodes().collect();
        for adjacent in namespaces.windows(2).chain(attributes.windows(2)) {
            assert_eq!(
                view.storage_document_order(adjacent[0].position(), adjacent[1].position()),
                Ordering::Less
            );
        }
        assert_eq!(
            view.storage_document_order(literal.position(), literal.position()),
            Ordering::Equal
        );
        assert_eq!(
            view.resolve(original_root).unwrap_err(),
            crate::dom::NodeAccessError::InvalidHandle
        );
        let outside = view
            .root
            .with_index(u32::try_from(view.entries.len()).unwrap());
        assert_eq!(
            view.resolve(outside).unwrap_err(),
            crate::dom::NodeAccessError::InvalidHandle
        );
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn reference_positions_agree_with_the_computed_extent() {
        assert_eq!(reference_positions(false, 37, 3), None);
        let reference = Positions {
            start: 37,
            len: 3,
            reference: reference_positions(true, 37, 3),
        };
        assert_eq!(reference.reference.as_ref().map(BTreeMap::len), Some(3));
        let computed = Positions::new(37, 3);
        for position in [0, 2, 3, usize::MAX] {
            assert_eq!(
                reference.get(position),
                computed.get(position),
                "{position}"
            );
        }
    }

    #[test]
    fn borrowed_text_rejects_computed_string_values() {
        assert_eq!(borrowed_text(&Cow::Borrowed("leaf")), Some("leaf"));
        assert_eq!(borrowed_text(&Cow::Owned("computed".to_string())), None);
    }

    #[test]
    fn default_tree_byte_policy_admits_exactly_the_documented_real_payload() {
        let source = |payload: usize| {
            let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/>",
            ))
            .unwrap();
            doc.create_text_handle("x".repeat(payload)).unwrap();
            Arc::new(doc) as OwnedNavigator
        };
        let unlimited = StylesheetOptions::new().with_max_stylesheet_tree_bytes(usize::MAX);
        let overhead = StylesheetDocument::new(source(0), &unlimited)
            .unwrap()
            .bytes;
        let documented = 32 * 1024 * 1024;
        let options = StylesheetOptions::new();
        let exact = StylesheetDocument::new(source(documented - overhead), &options).unwrap();
        assert_eq!(exact.bytes, documented);
        drop(exact);
        let error =
            StylesheetDocument::new(source(documented - overhead + 1), &options).unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit {
            resource: CompilationResource::StylesheetTreeBytes,
            limit, ..
        } if limit == documented));
    }

    #[test]
    fn positions_cover_exactly_the_source_extent() {
        let positions = Positions::new(37, 3);
        assert_eq!(positions.get(0), Some(37));
        assert_eq!(positions.get(2), Some(39));
        assert_eq!(positions.get(3), None);
        assert_eq!(positions.get(usize::MAX), None);
        assert_eq!(Positions::new(37, 0).get(0), None);
    }

    #[test]
    fn position_configuration_builds_and_uses_the_requested_real_lookup_table() {
        for setting in [None, Some(""), Some("xyzzy"), Some("1")] {
            let positions = Positions::new(37, 3).with_reference(setting);
            assert_eq!(
                positions.reference.as_ref().map(BTreeMap::len),
                (setting == Some("1")).then_some(3)
            );
            assert_eq!(positions.get(0), Some(37));
            assert_eq!(positions.get(2), Some(39));
            assert_eq!(positions.get(3), None);
            if let Some(reference) = positions.reference {
                assert_eq!(
                    reference.into_iter().collect::<Vec<_>>(),
                    [(0, 37), (1, 38), (2, 39)]
                );
            }
        }
    }

    #[test]
    fn detached_source_positions_keep_names_and_attributes() {
        let mut source = Document::parse(StringEventReader::from_str(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/>",
        ))
        .expect("stylesheet");
        let detached = source
            .create_element_ns_handle(Some("urn:detached"), Some("p"), "outside")
            .expect("detached element");
        source
            .set_attribute(detached, "value", "kept")
            .expect("attribute");
        let position = source.storage_resolve(detached).expect("source position");
        let extent = source.storage_len();
        let view = StylesheetDocument::new(Arc::new(source), &StylesheetOptions::new())
            .expect("stylesheet view");
        assert_eq!(view.storage_len(), extent);
        let detached = NodeRef::from_position(&view, view.modules[0].ids.get(position).unwrap());
        assert!(detached.parent().is_none());
        assert_eq!(detached.local_name(), Some("outside"));
        assert_eq!(detached.namespace_uri(), Some("urn:detached"));
        assert_eq!(detached.stylesheet_attribute("value"), Some("kept"));
    }

    #[test]
    fn simplified_wrapper_names_are_preflighted_before_module_insertion() {
        let mut doc = StylesheetDocument::parse(StringEventReader::from_str("<literal/>"))
            .expect("initial module");
        let source: OwnedNavigator = Arc::new(
            Document::parse(StringEventReader::from_str(
                "<literal xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xsl:version='1.0'/>",
            ))
            .expect("simplified stylesheet"),
        );
        doc.interner
            .merge_atoms(source.interner())
            .expect("source names");
        doc.interner
            .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
        let before = (
            doc.modules.len(),
            doc.entries.len(),
            doc.bytes,
            doc.interner.len(),
        );
        let error = doc
            .add_module(source, String::new(), &StylesheetOptions::new(), true)
            .expect_err("synthetic wrapper names exceed capacity");
        let cause = error::Error::source(&error).unwrap().to_string();
        assert!(cause.contains("capacity"), "{cause}");
        assert_eq!(
            (
                doc.modules.len(),
                doc.entries.len(),
                doc.bytes,
                doc.interner.len()
            ),
            before
        );
        assert_eq!(
            doc.local_name(doc.document_element_handle().expect("root")),
            Some("literal")
        );
    }

    #[test]
    fn local_resolve_prefix_uses_exact_element_entry() {
        let doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:a="urn:root"><child xmlns:a="urn:child"/></r>"#,
        ))
        .unwrap();
        let root_elem = doc.root().child_elements().next().unwrap().as_node();
        let child_elem = root_elem.child_elements().next().unwrap().as_node();
        assert_eq!(
            doc.local_resolve_prefix(root_elem.position(), Some("a")),
            Some("urn:root")
        );
        assert_eq!(
            doc.local_resolve_prefix(child_elem.position(), Some("a")),
            Some("urn:child")
        );
    }
}
