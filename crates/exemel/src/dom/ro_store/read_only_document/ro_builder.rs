use core::iter;

use alloc::string::String;
use alloc::vec::Vec;

use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{
    Atom, Attribute, Declaration, Error, Interner, NamespaceBinding, NodeKind, QName, Result,
    XmlEvent,
};

use crate::dom::NodeHandle;
use crate::dom::atom_imports::AtomImports;
#[cfg(all(test, feature = "std"))]
use crate::dom::campaign_work::{self, Work};
#[cfg(feature = "readwrite-dom")]
use crate::dom::document_sink::{NamespacedRawSink, ResolvedRawAttr, SimpleRawSink};
use crate::dom::document_sink::{ResolvedNs, resolve_ns_uri_iter};
use crate::dom::dtd_metadata::{DtdMetadata, IdDeclarations};
use crate::dom::id_attribute::IdAttribute;
use crate::dom::namespace_scope::NamespaceScope;
use crate::dom::node_data::DoctypeData;
use crate::dom::node_index::NodeIndex;

use super::ReadOnlyDocument;
use core::result;

/// An open element in the [`RoBuilder`]: its node and the last child appended (for sibling wiring).
#[derive(Debug)]
struct Frame {
    node: NodeIndex,
    last_child: Option<NodeIndex>,
    ns_mark: usize,
}

/// A [`Sink`] that appends the reader's event stream straight into a [`ReadOnlyDocument`]'s packed
/// columns — the direct-construction path that skips the mutable `Document`.
#[derive(Debug)]
pub(crate) struct RoBuilder<const SIMPLE: bool = false> {
    ro: ReadOnlyDocument,
    child_count: usize,
    /// Open-element frames, innermost last.
    stack: Vec<Frame>,
    /// In-scope namespace bindings of the open ancestors.
    ns_scope: NamespaceScope<Atom, Atom>,
    name_imports: AtomImports,
    max_imported: Option<u32>,
}

impl crate::dom::tree_builder::TreeBuilder for RoBuilder {
    type Document = ReadOnlyDocument;
    const DIRECT_EVENTS: bool = true;

    fn reserve_hints(&mut self, hints: crate::dom::document_sink::SimpleRawCapacityHints) {
        self.ro
            .rows
            .reserve(hints.nodes.saturating_sub(self.ro.rows.len()));
        self.ro.text_buf.reserve(hints.text_bytes);
        self.stack.reserve(
            hints
                .max_depth
                .saturating_add(1)
                .saturating_sub(self.stack.len()),
        );
    }

    fn set_base_uri(&mut self, uri: Option<String>) {
        self.ro.base_uri = uri;
    }

    fn new() -> Result<Self> {
        Self::with_capacities_and_interner(
            256,
            // #[gamma::skip(literal.int_increment, literal.int_decrement, tag="equivalent", reason="Only the initial growable text-buffer reservation changes by one byte; text bounds are checked separately.")]
            4096,
            Interner::for_atom_imports(),
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "specialize document loading without copying decoded events between adapters"
    )]
    #[inline(always)]
    fn push_event(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        if let XmlEvent::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } = event
        {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The generic start path imports and stores exactly the same unprefixed tag and empty namespace scope.")]
            name.prefix.is_none()
                && namespaces.is_empty()
                && self.ns_scope.len() == 0
                && attributes
                    .iter()
                    .all(|attribute| attribute.name.prefix.is_none())
            {
                return self.start_simple_event(name.local, attributes, names);
            }
            return self.start_general_event(*name, attributes, namespaces, names);
        }
        // #[gamma::skip(match_arm.never_matches, tag = "timeout", reason = "Skipping EndElement fast-path matching timed out during mutation testing; the Text and CData arms fall through to equivalent forward_event handling.")]
        match event {
            XmlEvent::EndElement { .. } => {
                if let Some(frame) = self.stack.pop()
                    && frame.ns_mark != self.ns_scope.len()
                {
                    self.ns_scope.truncate(frame.ns_mark);
                }
                Ok(())
            }
            XmlEvent::Text(text) => self.leaf(NodeKind::Text, text.as_str()),
            XmlEvent::CData(text) => self.leaf(NodeKind::CData, text.as_str()),
            _ => crate::sink::forward_event(event, names, self),
        }
    }

    fn absorb_metadata(&mut self, metadata: DtdMetadata<'_>) -> Result<()> {
        match metadata.declared_ids {
            IdDeclarations::Native(declarations, names) => {
                self.absorb_declared_ids(&declarations, names)?;
            }
            IdDeclarations::Borrowed(declarations) => {
                self.absorb_declared_id_names(&declarations)?;
            }
        }
        self.absorb_unparsed_entity_pairs(metadata.unparsed_entities);
        Ok(())
    }

    fn finish_tree(self, parser_checked: bool) -> ReadOnlyDocument {
        let document = self.finish();
        #[cfg(not(feature = "readonly-dom"))]
        let _ = parser_checked;
        #[cfg(feature = "readonly-dom")]
        let document = ReadOnlyDocument {
            parsed_validated: parser_checked,
            ..document
        };
        document
    }
}

impl RoBuilder {
    #[cfg(feature = "readonly-dom")]
    pub(in crate::dom::ro_store) fn parse_str(input: &str) -> Result<ReadOnlyDocument> {
        use crate::dom::tree_builder::TreeBuilder;

        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        #[cfg(feature = "readwrite-dom")]
        {
            use crate::dom::document_sink::{
                drive_namespaced_raw_events, drive_simple_raw_events_with_capacities,
                is_namespaced_raw_candidate, is_simple_raw_candidate, simple_raw_capacity_hints,
            };
            let hints = simple_raw_capacity_hints(input);
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Falling through to the namespaced raw or generic StringEventReader path builds an identical ReadOnlyDocument.")]
            if is_simple_raw_candidate(input) {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "with_capacity_hints uses Limits::MAX and a u64 DocumentIdentity which cannot exhaust.")]
                let mut builder = RoBuilder::<true>::with_capacity_hints(
                    hints.nodes,
                    hints.text_bytes,
                    hints.max_depth,
                    Interner::new(),
                )?;
                if let Some(result) =
                    drive_simple_raw_events_with_capacities(input, &mut builder, hints.max_depth)
                {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder in parse_str uses Limits::MAX (u32::MAX rows/text); malformed input returns None and falls back to StringEventReader.")]
                    result?;
                    let mut document = builder.finish();
                    document.parsed_validated = true;
                    return Ok(document);
                }
            } else if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Falling through to the generic StringEventReader path builds an identical ReadOnlyDocument.")]
            is_namespaced_raw_candidate(input) {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "with_capacity_hints uses Limits::MAX and a u64 DocumentIdentity which cannot exhaust.")]
                let mut builder = Self::with_capacity_hints(
                    hints.nodes,
                    hints.text_bytes,
                    hints.max_depth,
                    Interner::new(),
                )?;
                if let Some(result) = drive_namespaced_raw_events(input, &mut builder) {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder in parse_str uses Limits::MAX (u32::MAX rows/text); malformed input returns None and falls back to StringEventReader.")]
                    result?;
                    let mut document = builder.finish();
                    document.parsed_validated = true;
                    return Ok(document);
                }
            }
        }
        let mut reader = crate::stream::adapters::StringEventReader::from_str(input);
        let hints = crate::dom::document_sink::loading_capacity_hints(input);
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "with_capacity_hints uses Limits::MAX and a u64 DocumentIdentity which cannot exhaust.")]
        let mut builder = Self::with_capacity_hints(
            hints.nodes,
            hints.text_bytes,
            hints.max_depth,
            Interner::for_atom_imports(),
        )?;
        while let Some(event) = reader.next_raw_event() {
            let event = event?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder in parse_str uses Limits::MAX (u32::MAX rows/text), so valid StringEventReader events cannot fail admission.")]
            builder.push_event(&event, reader.interner())?;
        }
        let declarations: Vec<_> = reader.raw_declared_id_attributes().collect();
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "RoBuilder in parse_str uses Limits::MAX interner capacity, so DTD ID declarations cannot fail admission.")]
        builder.absorb_declared_ids(&declarations, reader.interner())?;
        let mut unparsed = Vec::new();
        reader.for_each_unparsed_entity(&mut |name, system_id| {
            unparsed.push((String::from(name), String::from(system_id)));
        });
        builder.absorb_unparsed_entity_pairs(
            unparsed
                .iter()
                .map(|(name, uri)| (name.as_str(), uri.as_str())),
        );
        let mut document = builder.finish();
        document.parsed_validated = reader.emits_writer_safe_events();
        Ok(document)
    }

    #[cfg(all(test, feature = "xinclude"))]
    pub(in crate::dom) fn limit_campaign_names(&mut self, names: usize, bytes: usize) {
        self.ro.interner.set_capacity_limits(names, bytes);
    }

    #[cfg(any(feature = "schematron", all(test, feature = "xsd")))]
    pub(crate) fn new_fragment() -> Result<Self> {
        Self::fragment_with_node_limit(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec13 3e14343c6f37: fragment_with_node_limit immediately clamps this request to u32::MAX.")]
            u32::MAX as usize,
        )
    }

    #[cfg(any(feature = "schematron", all(test, feature = "xsd")))]
    pub(crate) fn fragment_with_node_limit(node_limit: usize) -> Result<Self> {
        let mut builder = <Self as crate::dom::tree_builder::TreeBuilder>::new()?;
        builder.ro.limits.nodes = node_limit.min(u32::MAX as usize);
        builder.ro.check_insert_capacity(0, iter::empty())?;
        Ok(builder)
    }
}

impl<const SIMPLE: bool> RoBuilder<SIMPLE> {
    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(in crate::dom::ro_store) fn with_capacity(n: usize) -> Result<Self> {
        Self::with_capacities(n, 0)
    }

    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(in crate::dom::ro_store) fn with_capacities(n: usize, text: usize) -> Result<Self> {
        Self::with_capacities_and_interner(n, text, Interner::new())
    }

    pub(in crate::dom::ro_store) fn with_capacities_and_interner(
        n: usize,
        text: usize,
        interner: Interner,
    ) -> Result<Self> {
        Self::with_capacity_hints(
            n, text,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Depth hints 0 and 1 are both raised to the same minimum of 32.")]
            0, interner,
        )
    }

    fn with_capacity_hints(
        n: usize,
        text: usize,
        depth: usize,
        interner: Interner,
    ) -> Result<Self> {
        let mut ro = ReadOnlyDocument::with_capacity_and_interner(n.saturating_add(2), interner)?;
        ro.text_buf.reserve(text);
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "with_capacity_and_interner just created empty rows with Limits::MAX; index zero is below the u32 node limit and push_node has no other error path")]
        let root = ro.push_node(NodeKind::Document, None)?;
        // The implicit `xml` binding lives on the document node, matching `Document::new` (and what
        // `from_document` also creates), so the namespace axis agrees across both backends and both
        // construction paths. It is not in any element's declared chain.
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "the only row is the newly created document and limits remain MAX; index one fits u32 and is below the node limit, so push_node returns Ok")]
        let xml_ns = ro.push_node(NodeKind::Namespace, Some(root))?;
        let prefix = Atom::XML;
        ro.rows[xml_ns.index()].qname = Some(QName {
            prefix: None,
            local: prefix,
        });
        let uri = Atom::XML_NS_URI;
        ro.rows[xml_ns.index()].expanded_ns = Some(uri);
        ro.rows[root.index()].links.first_namespace = Some(NodeHandle::storage_index(xml_ns));
        let mut stack = Vec::with_capacity(
            depth
                .max(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only one additional temporary Frame reservation slot is requested; admitted depth and logical work do not change.")]
                    32,
                )
                .saturating_add(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only one additional temporary Frame reservation slot is requested; admitted depth and logical work do not change.")]
                    1,
                ),
        );
        stack.push(Frame {
            node: root.storage_index(),
            last_child: None,
            ns_mark: 0,
        });
        let max_imported = (ro.interner.len() == 5).then_some(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Raising the direct-import threshold from four to five merely deduplicates the first nonbuiltin atom through try_intern before admitting later unique imports.")]
            // #[gamma::skip(literal.int_decrement, tag="equivalent", reason="Builtin atom four is the reserved xmlns namespace URI. It cannot be an admitted QName local/prefix (not an NCName) or an element/attribute namespace URI (namespace binding validation forbids it), so lowering this maximum from four to three changes no atom the event builder imports.")]
            4,
        );
        Ok(Self {
            ro,
            child_count: 1,
            stack,
            ns_scope: NamespaceScope::new(),
            name_imports: AtomImports::new(),
            max_imported,
        })
    }

    pub(crate) fn finish(mut self) -> ReadOnlyDocument {
        self.ro.build_child_order_with_capacity(self.child_count);
        if self.ro.id_attributes.is_empty() {
            self.ro.finish_id_index();
        } else {
            self.ro.build_id_index();
        }
        self.ro.shrink_to_fit();
        self.ro
    }

    /// Absorb the DTD's `ATTLIST ... ID` declarations before the ID index is built. Without this
    /// the direct-parse paths would index only `xml:id`, so `element_by_id` would silently miss
    /// DTD-declared IDs that [`ReadOnlyDocument::from_document`] finds.
    pub(in crate::dom::ro_store) fn absorb_declared_ids(
        &mut self,
        decls: &[crate::reader::DeclaredIdAttribute],
        interner: &Interner,
    ) -> Result<()> {
        self.absorb_declared_id_qnames(decls.iter().map(|decl| {
            (
                interner.resolve(decl.element_qname()),
                interner.resolve(decl.attribute_qname()),
            )
        }))
    }

    fn absorb_declared_id_names(
        &mut self,
        declarations: &[crate::model::DeclaredIdAttribute<'_>],
    ) -> Result<()> {
        self.absorb_declared_id_qnames(
            declarations
                .iter()
                .map(|decl| (decl.element_qname(), decl.attribute_qname())),
        )
    }

    fn absorb_declared_id_qnames<'n>(
        &mut self,
        names: impl Iterator<Item = (&'n str, &'n str)> + Clone,
    ) -> Result<()> {
        if names.clone().next().is_some() {
            self.max_imported = None;
        }
        self.ro
            .interner
            .check_capacity(names.clone().flat_map(<[&str; 2]>::from))?;
        for (element, attribute) in names {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding check_capacity admitted every distinct element and attribute string in this unchanged batch.")]
            let element = self.ro.interner.try_intern(element)?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding check_capacity admitted this same whole batch before either name was inserted.")]
            let attribute = self.ro.interner.try_intern(attribute)?;
            let name = IdAttribute::Scoped { element, attribute };
            if !self.ro.id_attributes.contains(&name) {
                self.ro.id_attributes.push(name);
            }
        }
        Ok(())
    }

    /// Absorb the DTD's unparsed (`NDATA`) entity declarations. The direct-parse paths would
    /// otherwise produce a store that reports every `xs:ENTITY` value undeclared and every
    /// `unparsed-entity-uri()` empty, unlike the copy [`ReadOnlyDocument::from_document`] makes.
    pub(in crate::dom::ro_store) fn absorb_unparsed_entity_pairs<'a>(
        &mut self,
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) {
        self.ro.unparsed_entities = pairs
            .into_iter()
            .map(|(name, system_id)| (name.into(), system_id.into()))
            .collect();
    }

    fn top(&self) -> NodeHandle {
        self.ro.handle_from_index(
            self.stack
                .last()
                .expect("root frame is always present")
                .node,
        )
    }

    /// Wire `node` (already pushed with the correct parent) as the next child of the open element.
    #[expect(
        clippy::inline_always,
        reason = "reuse packed row bounds in the concrete builder loop"
    )]
    #[inline(always)]
    fn append_child(&mut self, node: NodeHandle) {
        let frame = self.stack.last_mut().expect("root frame");
        let index = node.storage_index();
        match frame.last_child {
            None => {
                self.ro.rows[frame.node.get() as usize]
                    .links
                    .first_child_or_next = Some(index);
            }
            Some(prev) => {
                self.ro.rows[prev.get() as usize].links.next_sibling = Some(index);
                self.ro.rows[index.get() as usize].links.prev_sibling = Some(prev);
            }
        }
        frame.last_child = Some(index);
        self.child_count += 1;
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse imported atom checks in concrete start-tag writes"
    )]
    #[inline(always)]
    fn import_atom(&mut self, atom: Atom, names: &Interner) -> Atom {
        if let Some(imported) = self.name_imports.get(atom) {
            return imported;
        }
        self.import_uncached_atom(atom, names)
    }

    /// Import a name of a start tag that [`Self::start_simple_event`] or
    /// [`Self::start_general_event`] admitted against the interner capacity.
    #[inline(never)]
    fn import_uncached_atom(&mut self, atom: Atom, names: &Interner) -> Atom {
        if self.name_imports.source().is_none() {
            self.max_imported = None;
        }
        let imported = if self.max_imported.is_some_and(|max| atom.index() > max) {
            // Atom indices grow without reusing a name in this source interner.
            self.max_imported = Some(atom.index());
            self.ro.interner.try_import_unique(names.resolve(atom))
        } else {
            self.ro.interner.try_intern(names.resolve(atom))
        }
        .expect("start tags admit every event name before importing it");
        self.name_imports.insert(atom, imported);
        imported
    }

    /// Intern a name of a start tag that the caller admitted against the interner capacity.
    fn intern_admitted(&mut self, name: &str) -> Atom {
        self.ro
            .interner
            .try_intern(name)
            .expect("start tags admit every name before interning it")
    }

    fn prepare_name_imports(&mut self, names: &Interner) {
        let source = names.identity();
        if self.name_imports.source() != source {
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "If the destination still contains only its five fixed builtins, no nonbuiltin source atom has been imported: the retained monotone ceiling is at most four, and all sources share builtin atoms zero through four. Switching such a source needs no reset; any real imported name makes the right operand true.")]
            if self.name_imports.source().is_some() || self.ro.interner.len() != 5 {
                self.max_imported = None;
            }
            self.name_imports.prepare(source);
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse imported atoms in the direct no-namespace event loop"
    )]
    #[inline(always)]
    fn start_simple_event(
        &mut self,
        local: Atom,
        attributes: &[Attribute<'_>],
        names: &Interner,
    ) -> Result<()> {
        self.check_tag_capacity(
            attributes.len(),
            0,
            attributes.iter().map(|attribute| attribute.value.as_str()),
        )?;
        if !self.ro.interner.can_merge_without_lookup(names) {
            #[cfg(all(test, feature = "std"))]
            campaign_work::record(Work::ReadOnlyNameAdmission);
            self.ro.interner.check_capacity(
                iter::once(names.resolve(local)).chain(
                    attributes
                        .iter()
                        .map(|attribute| names.resolve(attribute.name.local)),
                ),
            )?;
        }
        self.prepare_name_imports(names);
        let local = self.import_atom(local, names);
        self.append_simple_element(
            local,
            attributes.iter(),
            #[inline(always)]
            |builder, attribute| {
                (
                    builder.import_atom(attribute.name.local, names),
                    attribute.value.as_str(),
                )
            },
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "measured raw parse path; keeps the const-specialized element loop branch-free"
    )]
    #[inline(always)]
    fn start_simple_element<'a>(
        &mut self,
        local: &str,
        attributes: impl ExactSizeIterator<Item = SinkAttr<'a>> + Clone,
    ) -> Result<()> {
        self.max_imported = None;
        let attribute_count = attributes.len();
        self.check_tag_capacity(attribute_count, 0, attributes.clone().map(|a| a.value))?;
        self.ro
            .interner
            .check_capacity(iter::once(local).chain(attributes.clone().map(|a| a.local)))?;
        let local = self.intern_admitted(local);
        self.append_simple_element(local, attributes, |builder, attribute| {
            (builder.intern_admitted(attribute.local), attribute.value)
        })
    }

    #[expect(
        clippy::inline_always,
        reason = "share packed writes without adding attribute buffers or dispatch"
    )]
    #[inline(always)]
    fn append_simple_element<'a, A>(
        &mut self,
        local: Atom,
        attributes: impl ExactSizeIterator<Item = A>,
        mut import: impl FnMut(&mut Self, A) -> (Atom, &'a str),
    ) -> Result<()> {
        let attribute_count = attributes.len();
        let parent = self.top();
        let elem =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Whole-tag admission proves the row and text bounds for this ADMITTED=true insertion.")]
        self.ro.push_builder_node_with_data::<true>(
            NodeKind::Element,
            Some(parent),
            Some(QName::local(local)),
            None,
            None,
        )?;
        self.append_child(elem);

        let mut last_attr: Option<NodeHandle> = None;
        for attribute in attributes {
            let (local, value) = import(self, attribute);
            let node =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Whole-tag admission proves the row and ordered text bounds for this ADMITTED=true insertion.")]
            self.ro.push_builder_node_with_data::<true>(
                NodeKind::Attribute,
                Some(elem),
                Some(QName::local(local)),
                None,
                Some(value),
            )?;
            match last_attr {
                None => {
                    self.ro.rows[elem.index()].links.first_attribute =
                        Some(NodeHandle::storage_index(node));
                }
                Some(previous) => {
                    self.ro.rows[previous.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(node));
                }
            }
            last_attr = Some(node);
        }
        self.ro.rows[elem.index()].links.attribute_count =
            u32::try_from(attribute_count).expect("node overflow");
        self.stack.push(Frame {
            node: elem.storage_index(),
            last_child: None,
            ns_mark: 0,
        });
        Ok(())
    }

    /// Append a leaf node (text/CDATA/comment) with the given text value.
    ///
    /// `XPath` 1.0 §5.7 / XML data model: adjacent character data — including across a CDATA
    /// boundary — forms a single text node, so a text/CDATA chunk following a text/CDATA sibling is
    /// merged into it (the run keeps that sibling's node kind), exactly as the mutable
    /// [`crate::dom::DocumentSink`] does. Without this the two [`Navigator`](crate::dom::Navigator) backends
    /// reported different `text()` node-sets for identical input.
    #[expect(
        clippy::inline_always,
        reason = "measured hot parse loop; leaf construction is paid for every text-like event"
    )]
    #[inline(always)]
    fn leaf(&mut self, kind: NodeKind, value: &str) -> Result<()> {
        if matches!(kind, NodeKind::Text | NodeKind::CData)
            && let Some(last) = self.stack.last().expect("root frame").last_child
            && matches!(
                self.ro.rows[last.get() as usize].kind,
                NodeKind::Text | NodeKind::CData
            )
        {
            return self.ro.extend_text(self.ro.handle_from_index(last), value);
        }
        let parent = self.top();
        let node = self.ro.push_builder_node_with_data::<false>(
            kind,
            Some(parent),
            None,
            None,
            Some(value),
        )?;
        self.append_child(node);
        Ok(())
    }

    fn append_doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<()> {
        let node = self
            .ro
            .push_node(NodeKind::DocumentType, Some(self.top()))?;
        self.ro.doctypes.push((
            node,
            DoctypeData {
                name: name.into(),
                public_id: public_id.map(Into::into),
                system_id: system_id.map(Into::into),
            },
        ));
        self.append_child(node);
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "specialize capacity preflight for the concrete attribute iterator"
    )]
    #[inline(always)]
    fn check_tag_capacity<'a>(
        &self,
        attributes: usize,
        namespaces: usize,
        values: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        let nodes = attributes.saturating_add(namespaces).saturating_add(1);
        self.ro.check_insert_capacity(nodes, values)
    }
    fn resolve_event_namespace(
        &mut self,
        prefix: Option<Atom>,
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) -> Option<Atom> {
        if let Some(namespace) = namespaces
            .iter()
            .find(|namespace| namespace.prefix == prefix)
        {
            return (namespace.uri != Atom::EMPTY).then(|| self.import_atom(namespace.uri, names));
        }
        if prefix == Some(Atom::XML) {
            return Some(Atom::XML_NS_URI);
        }
        let prefix = prefix.map(|prefix| self.import_atom(prefix, names));
        self.ns_scope
            .nearest(prefix)
            .copied()
            .filter(|&uri| uri != Atom::EMPTY)
    }

    #[expect(
        clippy::inline_always,
        reason = "import namespaced event atoms without temporary string adapters"
    )]
    #[inline(always)]
    fn start_general_event(
        &mut self,
        name: QName,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) -> Result<()> {
        self.check_tag_capacity(
            attributes.len(),
            namespaces.len(),
            attributes.iter().map(|attribute| attribute.value.as_str()),
        )?;
        if !self.ro.interner.can_merge_without_lookup(names) {
            #[cfg(all(test, feature = "std"))]
            campaign_work::record(Work::ReadOnlyNameAdmission);
            self.ro.interner.check_capacity(
                iter::once(names.resolve(name.local))
                    .chain(name.prefix.map(|prefix| names.resolve(prefix)))
                    .chain(attributes.iter().flat_map(|attribute| {
                        iter::once(names.resolve(attribute.name.local))
                            .chain(attribute.name.prefix.map(|prefix| names.resolve(prefix)))
                    }))
                    .chain(namespaces.iter().flat_map(|namespace| {
                        iter::once(names.resolve(namespace.uri))
                            .chain(namespace.prefix.map(|prefix| names.resolve(prefix)))
                    })),
            )?;
        }
        self.prepare_name_imports(names);
        let namespace = self.resolve_event_namespace(name.prefix, namespaces, names);
        let local = self.import_atom(name.local, names);
        let prefix = name.prefix.map(|prefix| self.import_atom(prefix, names));
        self.append_general_element(
            (QName { prefix, local }, namespace),
            attributes.iter(),
            namespaces.iter(),
            |builder, namespace| {
                let prefix = namespace
                    .prefix
                    .map(|prefix| builder.import_atom(prefix, names));
                (prefix, builder.import_atom(namespace.uri, names))
            },
            |builder, attribute| {
                let local = builder.import_atom(attribute.name.local, names);
                let prefix = attribute
                    .name
                    .prefix
                    .map(|prefix| builder.import_atom(prefix, names));
                let namespace = if attribute.name.prefix.is_some() {
                    builder.resolve_event_namespace(attribute.name.prefix, namespaces, names)
                } else {
                    None
                };
                (QName { prefix, local }, namespace, attribute.value.as_str())
            },
        )
    }

    fn resolve_namespace<'a>(
        &mut self,
        prefix: Option<&str>,
        namespaces: impl IntoIterator<Item = SinkNs<'a>>,
    ) -> Option<Atom> {
        match resolve_ns_uri_iter(prefix, namespaces, &self.ns_scope, &self.ro.interner) {
            ResolvedNs::Fresh(uri) => Some(self.intern_admitted(uri)),
            ResolvedNs::Interned(atom) => Some(atom),
            ResolvedNs::None => None,
        }
    }

    fn start_general_element<'a>(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: impl ExactSizeIterator<Item = SinkAttr<'a>> + Clone,
        namespaces: &(impl ExactSizeIterator<Item = SinkNs<'a>> + Clone),
    ) -> Result<()> {
        self.max_imported = None;
        let attribute_count = attributes.len();
        self.check_tag_capacity(
            attribute_count,
            namespaces.len(),
            attributes.clone().map(|a| a.value),
        )?;
        self.ro.interner.check_capacity(
            iter::once(local)
                .chain(prefix)
                .chain(
                    attributes
                        .clone()
                        .flat_map(|a| iter::once(a.local).chain(a.prefix)),
                )
                .chain(
                    namespaces
                        .clone()
                        .flat_map(|ns| iter::once(ns.uri).chain(ns.prefix)),
                )
                .chain(iter::once(crate::XML_NS_URI)),
        )?;
        let el_ns = self.resolve_namespace(prefix, namespaces.clone());
        let local_atom = self.intern_admitted(local);
        let prefix_atom = prefix.map(|p| self.intern_admitted(p));
        self.append_general_element(
            (
                QName {
                    prefix: prefix_atom,
                    local: local_atom,
                },
                el_ns,
            ),
            attributes,
            namespaces.clone(),
            |builder, namespace| {
                let prefix = namespace
                    .prefix
                    .map(|prefix| builder.intern_admitted(prefix));
                (prefix, builder.intern_admitted(namespace.uri))
            },
            |builder, attribute| {
                let local = builder.intern_admitted(attribute.local);
                let prefix = attribute
                    .prefix
                    .map(|prefix| builder.intern_admitted(prefix));
                let namespace = if attribute.prefix.is_some() {
                    builder.resolve_namespace(attribute.prefix, namespaces.clone())
                } else {
                    None
                };
                (QName { prefix, local }, namespace, attribute.value)
            },
        )
    }

    #[expect(
        clippy::inline_always,
        reason = "share namespace and attribute writes without event buffer copies"
    )]
    #[inline(always)]
    fn append_general_element<'a, A, N>(
        &mut self,
        (name, el_ns): (QName, Option<Atom>),
        attributes: impl ExactSizeIterator<Item = A>,
        namespaces: impl Iterator<Item = N>,
        mut import_namespace: impl FnMut(&mut Self, N) -> (Option<Atom>, Atom),
        mut import_attribute: impl FnMut(&mut Self, A) -> (QName, Option<Atom>, &'a str),
    ) -> Result<()> {
        let attribute_count = attributes.len();
        let parent = self.top();
        let elem = {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "push_builder_node_with_data::<true> has no fallible branch: admitted indices and text spans are used directly, and the function returns Ok.")]
            self.ro.push_builder_node_with_data::<true>(
                NodeKind::Element,
                Some(parent),
                Some(name),
                el_ns,
                None,
            )?
        };
        self.append_child(elem);

        // Namespace nodes for the declarations on this element (the namespace axis).
        let ns_mark = self.ns_scope.len();
        let mut last_ns: Option<NodeHandle> = None;
        for namespace in namespaces {
            let (prefix, uri_atom) = import_namespace(self, namespace);
            let node = {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The ADMITTED=true specialization of this function cannot return Err; the enclosing start-tag admission already checked storage.")]
                self.ro.push_builder_node_with_data::<true>(
                    NodeKind::Namespace,
                    Some(elem),
                    Some(QName::local(prefix.unwrap_or(Atom::EMPTY))),
                    Some(uri_atom),
                    None,
                )?
            };
            self.ns_scope.extend(iter::once((prefix, uri_atom)));
            match last_ns {
                None => {
                    self.ro.rows[elem.index()].links.first_namespace =
                        Some(NodeHandle::storage_index(node));
                }
                Some(prev) => {
                    self.ro.rows[prev.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(node));
                }
            }
            last_ns = Some(node);
        }

        // Attribute nodes.
        let mut last_attr: Option<NodeHandle> = None;
        for attribute in attributes {
            let (name, namespace, value) = import_attribute(self, attribute);
            let node = {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ADMITTED=true bypasses all Result-producing checks and returns Ok after storing the already-admitted attribute.")]
                self.ro.push_builder_node_with_data::<true>(
                    NodeKind::Attribute,
                    Some(elem),
                    Some(name),
                    namespace,
                    Some(value),
                )?
            };
            if name.prefix == Some(Atom::XML) && self.ro.interner.resolve(name.local) == "id" {
                self.ro
                    .id_index
                    .push((self.ro.rows[node.index()].text_span, elem.storage_index()));
            }
            match last_attr {
                None => {
                    self.ro.rows[elem.index()].links.first_attribute =
                        Some(NodeHandle::storage_index(node));
                }
                Some(prev) => {
                    self.ro.rows[prev.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(node));
                }
            }
            last_attr = Some(node);
        }
        self.ro.rows[elem.index()].links.attribute_count =
            u32::try_from(attribute_count).expect("node overflow");

        self.stack.push(Frame {
            node: elem.storage_index(),
            last_child: None,
            ns_mark,
        });
        Ok(())
    }
}

impl<const SIMPLE: bool> Sink for RoBuilder<SIMPLE> {
    fn event_origin(&mut self, origin: crate::model::EventOrigin<'_>, kind: NodeKind) {
        let node = if kind == NodeKind::Element {
            self.stack.last().map(|frame| frame.node)
        } else {
            self.stack.last().and_then(|frame| frame.last_child)
        };
        if let Some(node) = node {
            self.ro
                .entity_origins
                .insert(node.get() as usize, origin.base_uri());
        }
    }

    type Error = Error;

    fn start_document(
        &mut self,
        declaration: Option<&Declaration>,
    ) -> result::Result<(), Self::Error> {
        self.ro.declaration = declaration.cloned();
        Ok(())
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> result::Result<(), Self::Error> {
        self.append_doctype(name, public_id, system_id)
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> result::Result<(), Self::Error> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "All SIMPLE=true callers have no prefixes or declarations; generic insertion creates the same rows, names, scopes and text spans.")]
        SIMPLE {
            debug_assert!(prefix.is_none(), "simple elements have no prefix");
            debug_assert!(
                namespaces.is_empty(),
                "simple elements declare no namespaces"
            );
            debug_assert!(
                attributes
                    .iter()
                    .all(|attribute| attribute.prefix.is_none()),
                "simple elements have no prefixed attributes"
            );
            return self.start_simple_element(local, attributes.iter().copied());
        }
        self.start_general_element(
            prefix,
            local,
            attributes.iter().copied(),
            &namespaces.iter().copied(),
        )
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Closing an admitted event ignores both redundant closing-name arguments.")]
    fn end_element(
        &mut self,
        _prefix: Option<&str>,
        _local: &str,
    ) -> result::Result<(), Self::Error> {
        if let Some(frame) = self.stack.pop()
            && !SIMPLE
        {
            self.ns_scope.truncate(frame.ns_mark);
        }
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "keep leaf capacity checks and packed writes in the consuming event loop"
    )]
    #[inline(always)]
    fn text(&mut self, text: &str) -> result::Result<(), Self::Error> {
        self.leaf(NodeKind::Text, text)
    }

    fn cdata(&mut self, text: &str) -> result::Result<(), Self::Error> {
        self.leaf(NodeKind::CData, text)
    }

    fn comment(&mut self, text: &str) -> result::Result<(), Self::Error> {
        self.leaf(NodeKind::Comment, text)
    }

    fn processing_instruction(
        &mut self,
        target: &str,
        data: &str,
    ) -> result::Result<(), Self::Error> {
        self.max_imported = None;
        self.ro.check_insert_capacity(1, iter::once(data))?;
        self.ro.interner.check_capacity(iter::once(target))?;
        let parent = self.top();
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_insert_capacity(1, once(data)) immediately above admitted this exact row; no row is added before push_node")]
        let node = self
            .ro
            .push_node(NodeKind::ProcessingInstruction, Some(parent))?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_capacity(once(target)) admitted the exact target and the intervening row insertion does not change the interner")]
        let target_atom = self.ro.interner.try_intern(target)?;
        // The PI target is stashed in `qnames` (mirroring `from_document`), so `pi_target()` finds it.
        self.ro.rows[node.index()].qname = Some(QName {
            prefix: None,
            local: target_atom,
        });
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_insert_capacity already checked the unchanged arena offset and this data length; only a row and name were added afterward, so append_text cannot fail")]
        self.ro.set_text(node, data)?;
        self.append_child(node);
        Ok(())
    }

    fn end_document(&mut self) -> result::Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(feature = "readwrite-dom")]
impl SimpleRawSink for RoBuilder<true> {
    #[expect(
        clippy::use_self,
        reason = "Self resolves to the trait method here; qualify the inherent method to avoid recursion"
    )]
    fn start_simple_element(&mut self, local: &str, attributes: &[SinkAttr<'_>]) -> Result<()> {
        RoBuilder::<true>::start_simple_element(self, local, attributes.iter().copied())
    }

    fn end_simple_element(&mut self, _local: &str) -> Result<()> {
        self.stack.pop();
        Ok(())
    }

    fn simple_text(&mut self, text: &str) -> Result<()> {
        self.leaf(NodeKind::Text, text)
    }
}

#[cfg(feature = "readwrite-dom")]
impl NamespacedRawSink for RoBuilder<false> {
    fn start_resolved_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        namespace: Option<&str>,
        attributes: &[ResolvedRawAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<()> {
        self.max_imported = None;
        self.check_tag_capacity(
            attributes.len(),
            namespaces.len(),
            attributes.iter().map(|a| a.value),
        )?;
        self.ro.interner.check_capacity(
            iter::once(local)
                .chain(prefix)
                .chain(namespace)
                .chain(
                    attributes
                        .iter()
                        .flat_map(|a| iter::once(a.local).chain(a.prefix).chain(a.namespace)),
                )
                .chain(
                    namespaces
                        .iter()
                        .flat_map(|ns| iter::once(ns.uri).chain(ns.prefix)),
                ),
        )?;
        let parent = self.top();
        let elem = {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 7b759fc4e1c6: The complete tag-storage preflight already admitted these element, namespace, attribute, and text rows.")]
            self.ro.push_node(NodeKind::Element, Some(parent))?
        };
        let local = self.intern_admitted(local);
        self.ro.rows[elem.index()].expanded_ns = namespace.map(|uri| self.intern_admitted(uri));
        self.ro.rows[elem.index()].qname = Some(QName {
            prefix: prefix.map(|value| self.intern_admitted(value)),
            local,
        });
        self.append_child(elem);

        let mut last_ns: Option<NodeHandle> = None;
        for namespace in namespaces {
            let node =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 d276d9e585c7: The complete tag-storage preflight already admitted these element, namespace, attribute, and text rows.")]
                self.ro.push_node(NodeKind::Namespace, Some(elem))?;
            let prefix = self.intern_admitted(namespace.prefix.unwrap_or(""));
            self.ro.rows[node.index()].qname = Some(QName::local(prefix));
            self.ro.rows[node.index()].expanded_ns = Some(self.intern_admitted(namespace.uri));
            match last_ns {
                None => {
                    self.ro.rows[elem.index()].links.first_namespace =
                        Some(NodeHandle::storage_index(node));
                }
                Some(previous) => {
                    self.ro.rows[previous.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(node));
                }
            }
            last_ns = Some(node);
        }

        let mut last_attr: Option<NodeHandle> = None;
        for attribute in attributes {
            let node =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 1ec4d7ca4b41: The complete tag-storage preflight already admitted these element, namespace, attribute, and text rows.")]
                self.ro.push_node(NodeKind::Attribute, Some(elem))?;
            let local = self.intern_admitted(attribute.local);
            self.ro.rows[node.index()].expanded_ns =
                attribute.namespace.map(|uri| self.intern_admitted(uri));
            self.ro.rows[node.index()].qname = Some(QName {
                prefix: attribute.prefix.map(|value| self.intern_admitted(value)),
                local,
            });
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 5b2f1eaef036: The complete tag-storage preflight already admitted these element, namespace, attribute, and text rows.")]
            self.ro.set_text(node, attribute.value)?;
            if attribute.prefix == Some("xml") && attribute.local == "id" {
                self.ro
                    .id_index
                    .push((self.ro.rows[node.index()].text_span, elem.storage_index()));
            }
            match last_attr {
                None => {
                    self.ro.rows[elem.index()].links.first_attribute =
                        Some(NodeHandle::storage_index(node));
                }
                Some(previous) => {
                    self.ro.rows[previous.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(node));
                }
            }
            last_attr = Some(node);
        }
        self.ro.rows[elem.index()].links.attribute_count =
            u32::try_from(attributes.len()).expect("node overflow");
        self.stack.push(Frame {
            node: elem.storage_index(),
            last_child: None,
            ns_mark:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 738db79ca94c: Raw namespaced frames use a separate driver scope and are popped without consulting ns_mark.")]
            0,
        });
        Ok(())
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec13 9dfd3a4aa4cc: This end-tag prefix is unused; the raw driver has already checked lexical opening/closing equality.")]
    fn end_resolved_element(&mut self, _prefix: Option<&str>, _local: &str) -> Result<()> {
        self.stack.pop();
        Ok(())
    }
}

#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use alloc::format;
    use alloc::vec;
    use core::slice;

    #[cfg(any(feature = "schematron", feature = "xsd"))]
    #[test]
    fn fragment_admission_preserves_the_complete_representable_node_budget() {
        let maximum = u32::MAX as usize;
        for builder in [
            RoBuilder::new_fragment().expect("fragment"),
            RoBuilder::fragment_with_node_limit(maximum).expect("exact maximum"),
            RoBuilder::fragment_with_node_limit(usize::MAX).expect("clamped maximum"),
        ] {
            let remaining = maximum - builder.ro.rows.len();
            builder
                .ro
                .check_insert_capacity(remaining, iter::empty())
                .expect("the last representable batch is admitted without allocating it");
            assert!(
                builder
                    .ro
                    .check_insert_capacity(remaining + 1, iter::empty())
                    .expect_err("one row beyond the packed budget")
                    .is_capacity_exceeded()
            );
        }
        for limit in 0..2 {
            assert!(
                RoBuilder::fragment_with_node_limit(limit)
                    .expect_err("the two fixed rows do not fit")
                    .is_capacity_exceeded()
            );
        }
    }
    use crate::dom::ElementRef;
    use crate::dom::tree_builder::TreeBuilder;
    use crate::stream::adapters::StringEventReader;
    use core::fmt::Write as _;

    #[test]
    fn explicit_simple_end_tags_keep_later_elements_outside_the_preceding_sibling() {
        let mut builder = RoBuilder::<true>::with_capacity(2).unwrap();
        SimpleRawSink::start_simple_element(&mut builder, "r", &[]).unwrap();
        for local in ["a", "b"] {
            SimpleRawSink::start_simple_element(&mut builder, local, &[]).unwrap();
            SimpleRawSink::end_simple_element(&mut builder, local).unwrap();
        }
        SimpleRawSink::end_simple_element(&mut builder, "r").unwrap();
        let document = builder.finish();
        let root = document.document_element().unwrap();
        let children: Vec<_> = root
            .as_node()
            .child_elements()
            .map(ElementRef::local_name)
            .collect();
        assert_eq!(children, ["a", "b"]);
        assert!(
            root.as_node().child_elements().all(|child| child
                .as_node()
                .children()
                .next()
                .is_none())
        );
    }

    fn start_event(local: Atom) -> XmlEvent<'static> {
        XmlEvent::StartElement {
            name: QName::local(local),
            expanded: crate::ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        }
    }

    #[test]
    fn event_imports_track_source_domains_and_cache_new_unique_names() {
        for prefixed in [false, true] {
            let mut first = Interner::new();
            let root = first.intern("root");
            let one = first.intern("one");
            let mut second = Interner::new();
            second.intern("padding");
            let two = second.intern("two");
            assert_eq!(one.index(), two.index());
            let prefix = second.intern("p");
            let uri = second.intern("urn:two");
            let mut builder = RoBuilder::new().expect("builder");
            builder
                .push_event(&start_event(root), &first)
                .expect("root");
            builder
                .push_event(&start_event(one), &first)
                .expect("first child");
            assert_eq!(builder.max_imported, Some(one.index()));
            let imported = builder
                .ro
                .rows
                .last()
                .expect("child")
                .qname
                .expect("name")
                .local;
            assert_eq!(builder.name_imports.get(one), Some(imported));
            assert_eq!(builder.name_imports.source(), first.identity());
            builder.end_element(None, "one").expect("close child");
            let mut event = start_event(two);
            if prefixed {
                let XmlEvent::StartElement {
                    name,
                    expanded,
                    namespaces,
                    ..
                } = &mut event
                else {
                    unreachable!();
                };
                name.prefix = Some(prefix);
                expanded.namespace = Some(uri);
                namespaces.push(NamespaceBinding {
                    prefix: Some(prefix),
                    uri,
                });
            }
            builder.push_event(&event, &second).expect("second child");
            assert_eq!(builder.name_imports.source(), second.identity());
            let child = builder.ro.rows.last().expect("row");
            let child = if child.kind == NodeKind::Namespace {
                builder.stack.last().expect("element frame").node.get() as usize
            } else {
                builder.ro.rows.len() - 1
            };
            assert_eq!(
                builder
                    .ro
                    .interner
                    .resolve(builder.ro.rows[child].qname.expect("name").local),
                "two"
            );
            builder.end_element(None, "two").expect("close child");
            builder.end_element(None, "root").expect("close root");
            let document = builder.finish();
            assert_eq!(
                document
                    .document_element()
                    .expect("root")
                    .as_node()
                    .child_elements()
                    .map(crate::dom::ElementRef::local_name)
                    .collect::<Vec<_>>(),
                ["one", "two"]
            );
        }
        let mut reader = StringEventReader::from_str("<xml:r/>");
        let mut builder = RoBuilder::new().expect("builder");
        while let Some(event) = reader.next_raw_event() {
            builder
                .push_event(&event.expect("event"), reader.interner())
                .expect("event");
        }
        assert_eq!(
            builder.finish().to_xml_string().expect("XML"),
            "<xml:r></xml:r>"
        );
    }

    #[test]
    fn string_names_and_id_declarations_invalidate_unique_import_assumptions() {
        for kind in 0..3 {
            let mut names = Interner::new();
            let root = names.intern("root");
            let repeated = names.intern("repeated");
            let mut builder = RoBuilder::new().expect("builder");
            builder
                .push_event(&start_event(root), &names)
                .expect("root");
            let before = builder.max_imported;
            builder
                .absorb_declared_id_qnames(iter::empty())
                .expect("empty declarations");
            assert_eq!(builder.max_imported, before);
            match kind {
                0 => {
                    builder
                        .start_simple_element("repeated", iter::empty())
                        .expect("string element");
                    builder.end_element(None, "repeated").expect("close");
                }
                1 => {
                    builder
                        .start_general_element(None, "repeated", iter::empty(), &iter::empty())
                        .expect("string element");
                    builder.end_element(None, "repeated").expect("close");
                }
                _ => builder
                    .absorb_declared_id_qnames(iter::once(("root", "repeated")))
                    .expect("ID declaration"),
            }
            assert_eq!(builder.max_imported, None);
            let canonical = builder.ro.interner.get("repeated").expect("interned name");
            builder
                .push_event(&start_event(repeated), &names)
                .expect("event after strings");
            assert_eq!(
                builder
                    .ro
                    .rows
                    .last()
                    .expect("element")
                    .qname
                    .expect("name")
                    .local,
                canonical
            );
        }
    }

    #[test]
    fn packed_child_work_counts_and_scope_marks_match_the_constructed_tree() {
        let mut reader =
            StringEventReader::from_str("<r a='v'><a/>text<!--comment--><?go data?></r>");
        let mut builder = RoBuilder::new().expect("builder");
        while let Some(event) = reader.next_raw_event() {
            let event = event.expect("event");
            let mark = builder.ns_scope.len();
            builder
                .push_event(&event, reader.interner())
                .expect("event");
            if matches!(event, XmlEvent::StartElement { .. }) {
                assert_eq!(builder.stack.last().expect("open element").ns_mark, mark);
            }
            let expected = builder
                .ro
                .rows
                .iter()
                .filter(|row| !matches!(row.kind, NodeKind::Attribute | NodeKind::Namespace))
                .count();
            assert_eq!(builder.child_count, expected);
        }
    }

    #[test]
    fn exact_tag_capacity_is_accepted_and_short_admission_is_atomic() {
        let mut names = Interner::new();
        let local = names.intern("r");
        let attribute = names.intern("a");
        let prefix = names.intern("p");
        let uri = names.intern("urn:p");
        let attributes = [Attribute {
            name: QName::local(attribute),
            expanded: crate::ExpandedName::no_namespace(attribute),
            value: crate::XmlText::from("value"),
        }];
        let namespaces = [NamespaceBinding {
            prefix: Some(prefix),
            uri,
        }];
        for kind in 0..3 {
            let mut builder = RoBuilder::new().expect("builder");
            let rows = builder.ro.rows.len();
            builder.ro.limits.nodes = rows + if kind == 1 { 3 } else { 2 };
            match kind {
                0 => builder.start_simple_event(local, &attributes, &names),
                1 => builder.start_general_event(
                    QName {
                        prefix: Some(prefix),
                        local,
                    },
                    &attributes,
                    &namespaces,
                    &names,
                ),
                _ => builder.start_simple_element(
                    "r",
                    iter::once(SinkAttr {
                        prefix: None,
                        local: "a",
                        value: "value",
                    }),
                ),
            }
            .expect("exact tag capacity");
            assert_eq!(builder.ro.rows.len(), builder.ro.limits.nodes);
        }
        let mut builder = RoBuilder::new().expect("builder");
        builder.ro.limits.nodes = builder.ro.rows.len() + 1;
        assert!(builder.check_tag_capacity(0, 1, iter::empty()).is_err());
        builder.ro.limits.nodes = builder.ro.rows.len();
        assert!(
            builder
                .start_simple_element("r", iter::empty())
                .expect_err("node capacity")
                .is_capacity_exceeded()
        );
        let mut builder = RoBuilder::new().expect("builder");
        builder
            .ro
            .interner
            .set_capacity_limits(builder.ro.interner.len(), usize::MAX);
        assert!(
            builder
                .start_simple_element("new", iter::empty())
                .expect_err("name capacity")
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn metadata_absorption_propagates_native_and_borrowed_name_capacity_errors() {
        let mut reader =
            crate::reader::PushReader::with_options(&crate::stream::ReaderOptions::default());
        let xml = "<!DOCTYPE item [<!ATTLIST item key ID #IMPLIED>]><item/>";
        while reader
            .next_event_without_resources(xml, true)
            .expect("event")
            .is_some()
        {}
        for native in [false, true] {
            let mut builder = RoBuilder::new().expect("builder");
            builder
                .ro
                .interner
                .set_capacity_limits(builder.ro.interner.len(), usize::MAX);
            let metadata = if native {
                DtdMetadata::from_parser(&reader)
            } else {
                DtdMetadata {
                    declared_ids: IdDeclarations::Borrowed(vec![
                        crate::model::DeclaredIdAttribute::new("item", "key"),
                    ]),
                    unparsed_entities: Vec::new(),
                }
            };
            assert!(
                builder
                    .absorb_metadata(metadata)
                    .expect_err("declaration names exceed budget")
                    .is_capacity_exceeded()
            );
            assert_eq!(builder.ro.id_attributes, []);
        }
    }

    #[test]
    fn reserve_hints_finish_tree_and_parse_str_validation_flags_are_exact() {
        use crate::dom::document_sink::SimpleRawCapacityHints;
        use crate::dom::tree_builder::TreeBuilder;

        // L54-L62: exact rows, text_buf, and stack capacity reservations (initial stack cap = 33, len = 1).
        let mut b32 = RoBuilder::with_capacities(2, 0).expect("builder");
        let stack_before = b32.stack.capacity();
        assert_eq!(stack_before, 33);
        b32.reserve_hints(SimpleRawCapacityHints {
            nodes: 100,
            text_values: 0,
            text_bytes: 200,
            max_depth: 32,
        });
        assert!(b32.ro.rows.capacity() >= 100);
        assert!(b32.ro.text_buf.capacity() >= 200);
        assert_eq!(b32.stack.capacity(), stack_before);

        let mut b33 = RoBuilder::with_capacities(2, 0).expect("builder");
        b33.reserve_hints(SimpleRawCapacityHints {
            nodes: 2,
            text_values: 0,
            text_bytes: 0,
            max_depth: 33,
        });
        assert!(b33.stack.capacity() > stack_before);

        // L137 + L142: finish_tree forwards parser_checked into parsed_validated.
        let validated = RoBuilder::new().expect("builder").finish_tree(true);
        assert!(validated.parsed_validated);
        let unvalidated = RoBuilder::new().expect("builder").finish_tree(false);
        assert!(!unvalidated.parsed_validated);

        // L155: BOM stripping does not strip 'x' or '\0'.
        RoBuilder::parse_str("x<a/>").expect_err("leading x is invalid");
        RoBuilder::parse_str("\0<a/>").expect_err("leading nul is invalid");
        assert!(
            RoBuilder::parse_str("\u{feff}<a/>")
                .unwrap()
                .parsed_validated
        );

        // L175 (simple raw), L188 (namespaced raw), L216 (generic StringEventReader).
        assert!(RoBuilder::parse_str("<a/>").unwrap().parsed_validated);
        assert!(
            RoBuilder::parse_str("<a xmlns='urn:a'/>")
                .unwrap()
                .parsed_validated
        );
        assert!(
            RoBuilder::parse_str("<!DOCTYPE a><a/>")
                .unwrap()
                .parsed_validated
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn prepared_event_tables_and_cached_xml_ids_avoid_unnecessary_rescans() {
        for xml in ["<r a='value'/>", "<p:r xmlns:p='urn:p' a='value'/>"] {
            let mut reader = StringEventReader::from_str(xml);
            let mut builder = RoBuilder::new().expect("builder");
            let ((), work) = campaign_work::observe(|| {
                while let Some(event) = reader.next_raw_event() {
                    builder
                        .push_event(&event.expect("event"), reader.interner())
                        .expect("event");
                }
            });
            assert_eq!(
                work.get(&Work::ReadOnlyNameAdmission).copied().unwrap_or(0),
                0
            );
        }
        let mut reader = StringEventReader::from_str("<r><child xml:id='target'/></r>");
        let mut builder = RoBuilder::new().expect("builder");
        while let Some(event) = reader.next_raw_event() {
            builder
                .push_event(&event.expect("event"), reader.interner())
                .expect("event");
        }
        let (document, work) = campaign_work::observe(|| builder.finish());
        assert_eq!(work.get(&Work::ReadOnlyIdVisit).copied().unwrap_or(0), 0);
        assert!(document.element_by_id("target").is_some());
    }

    #[test]
    fn explicit_capacities_do_not_expand_the_requested_node_and_text_budgets() {
        for (nodes, text) in [(17, 257), (257, 513)] {
            let builder =
                RoBuilder::<false>::with_capacities_and_interner(nodes, text, Interner::new())
                    .expect("builder");
            assert_eq!(builder.ro.copy_limit, nodes + builder.ro.rows.len());
            assert_eq!(builder.ro.text_buf.capacity(), text);
        }
    }

    #[test]
    fn campaign_capacity_hints_preserve_copy_ceiling_and_reserved_depth() {
        let builder = RoBuilder::<false>::with_capacity_hints(4, 3, 64, Interner::new()).unwrap();
        assert_eq!(builder.ro.copy_limit, 6);
        assert!(builder.stack.capacity() >= 65);
        assert_eq!(builder.ro.rows.len(), 2);
    }

    #[cfg(feature = "std")]
    #[test]
    fn campaign_builder_propagates_identity_exhaustion() {
        crate::dom::doc_tag::DocTag::with_identity_exhausted(|| {
            let error =
                RoBuilder::<false>::with_capacity_hints(4, 3, 64, Interner::new()).unwrap_err();
            assert!(error.is_capacity_exceeded());
        });
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn campaign_raw_tag_admission_proves_the_element_allocation_cannot_fail() {
        let mut builder = RoBuilder::<false>::new().unwrap();
        let before = builder.ro.rows.len();
        builder.ro.limits.nodes = before;
        let result = builder.start_resolved_element(None, "r", None, &[], &[]);
        assert!(result.unwrap_err().is_capacity_exceeded());
        assert_eq!(builder.ro.rows.len(), before);
        builder.ro.limits.nodes += 1;
        builder
            .start_resolved_element(None, "r", None, &[], &[])
            .unwrap();
        assert_eq!(builder.ro.rows.len(), before + 1);
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn campaign_raw_names_disable_unique_imports_before_returning_to_events() {
        let mut names = Interner::new();
        let root = names.intern("r");
        let repeated = names.intern("repeated");
        let mut builder = RoBuilder::<false>::new().unwrap();
        builder.push_event(&start_event(root), &names).unwrap();
        builder
            .start_resolved_element(None, "repeated", None, &[], &[])
            .unwrap();
        assert!(builder.max_imported.is_none());
        builder.end_element(None, "repeated").unwrap();
        builder.push_event(&start_event(repeated), &names).unwrap();
        assert_eq!(
            builder
                .ro
                .interner
                .resolve(builder.ro.rows.last().unwrap().qname.unwrap().local),
            "repeated"
        );
        assert_eq!(builder.ro.interner.len(), 7);
    }

    #[test]
    fn campaign_imported_xml_language_is_not_an_id_and_raw_prefixes_survive() {
        let mut names = Interner::new();
        let local = names.intern("r");
        let language = names.intern("lang");
        let mut event = start_event(local);
        if let XmlEvent::StartElement { attributes, .. } = &mut event {
            attributes.push(Attribute {
                name: QName {
                    prefix: Some(Atom::XML),
                    local: language,
                },
                expanded: crate::ExpandedName::new(Some(Atom::XML_NS_URI), language),
                value: crate::XmlText::from("marker"),
            });
        }
        let mut builder = RoBuilder::<false>::new().unwrap();
        builder.push_event(&event, &names).unwrap();
        builder
            .push_event(
                &XmlEvent::EndElement {
                    name: QName::local(local),
                    expanded: crate::ExpandedName::no_namespace(local),
                },
                &names,
            )
            .unwrap();
        let document = builder.finish();
        assert_eq!(document.element_by_id("marker"), None);
        assert_eq!(
            document
                .document_element()
                .unwrap()
                .attribute_ns(Some(crate::XML_NS_URI), "lang")
                .as_deref(),
            Some("marker")
        );

        #[cfg(feature = "readwrite-dom")]
        {
            let mut builder = RoBuilder::<false>::new().unwrap();
            builder.ro.limits.nodes = builder.ro.rows.len() + 3;
            crate::dom::document_sink::drive_namespaced_raw_events(
                "<p:r xmlns:p='urn:p' p:a='v'/>",
                &mut builder,
            )
            .unwrap()
            .unwrap();
            let document = builder.finish();
            assert_eq!(
                document.to_xml_string().unwrap(),
                "<p:r xmlns:p=\"urn:p\" p:a=\"v\"></p:r>"
            );
        }
    }

    #[test]
    fn raw_sink_specializations_preserve_text_attributes_and_xml_ids() {
        use crate::dom::document_sink::{
            drive_namespaced_raw_events, drive_simple_raw_events_with_capacities,
        };
        let mut simple = RoBuilder::<true>::with_capacity(2).unwrap();
        assert!(matches!(
            drive_simple_raw_events_with_capacities("<r a='v'>body</r>", &mut simple, 1),
            Some(Ok(()))
        ));
        assert_eq!(
            simple.finish().to_xml_string().unwrap(),
            "<r a=\"v\">body</r>"
        );

        let mut namespaced = RoBuilder::<false>::with_capacity(2).unwrap();
        assert!(matches!(
            drive_namespaced_raw_events("<r xml:id='target'>body</r>", &mut namespaced),
            Some(Ok(()))
        ));
        let document = namespaced.finish();
        assert_eq!(
            document.element_by_id("target").map(ElementRef::handle),
            document.document_element_handle()
        );
        assert_eq!(
            document.to_xml_string().unwrap(),
            "<r xml:id=\"target\">body</r>"
        );
    }

    #[test]
    fn imports_without_a_source_identity_look_names_up() {
        let mut builder = RoBuilder::new().unwrap();
        let mut names = Interner::new();
        let name = names.intern("name");
        // Without a prepared source identity, as after identity exhaustion, nothing is cached.
        assert!(builder.name_imports.source().is_none());
        let first = builder.import_atom(name, &names);
        assert_eq!(builder.max_imported, None);
        assert_eq!(builder.import_atom(name, &names), first);
        assert_eq!(builder.ro.interner.resolve(first), "name");
        assert_eq!(builder.ro.interner.len(), 6);
    }

    #[test]
    fn empty_atom_imports_survive_cache_collisions_and_source_changes() {
        let mut builder = RoBuilder::new().unwrap();
        for prefix in ["first", "second"] {
            let mut names = Interner::new();
            let mut local = Atom::EMPTY;
            for index in 0..60 {
                local = names.intern(format!("{prefix}-{index}"));
            }
            builder.prepare_name_imports(&names);
            for atom in [local, Atom::EMPTY, local, Atom::EMPTY] {
                let imported = builder.import_atom(atom, &names);
                assert_eq!(builder.ro.interner.resolve(imported), names.resolve(atom));
            }
        }
        assert_eq!(builder.ro.interner.len(), 7);
    }

    #[test]
    fn changing_import_sources_deduplicates_names_with_new_atom_indices() {
        let mut builder = RoBuilder::new().unwrap();
        let mut first = Interner::new();
        let shared = first.intern("shared");
        builder.push_event(&start_event(shared), &first).unwrap();
        let original = builder.ro.interner.get("shared").unwrap();
        let mut second = Interner::new();
        second.intern("padding");
        let shared = second.intern("shared");
        builder.push_event(&start_event(shared), &second).unwrap();
        let node = builder.stack.last().unwrap().node;
        assert_eq!(
            builder.ro.rows[node.get() as usize].qname.unwrap().local,
            original
        );
        assert_eq!(builder.ro.interner.len(), 6);
    }

    #[test]
    fn raw_instruction_targets_disable_unique_source_imports() {
        let mut builder = RoBuilder::new().unwrap();
        let mut names = Interner::new();
        let root = names.intern("root");
        builder.push_event(&start_event(root), &names).unwrap();
        builder.processing_instruction("later", "data").unwrap();
        let original = builder.ro.interner.get("later").unwrap();
        let later = names.intern("later");
        builder.push_event(&start_event(later), &names).unwrap();
        let node = builder.stack.last().unwrap().node;
        assert_eq!(
            builder.ro.rows[node.get() as usize].qname.unwrap().local,
            original
        );
        assert_eq!(builder.ro.interner.len(), 7);
    }

    #[test]
    fn older_unused_source_names_remain_unique_after_later_imports() {
        let mut builder = RoBuilder::new().unwrap();
        let mut names = Interner::new();
        let older = names.intern("older");
        let root = names.intern("root");
        builder.push_event(&start_event(root), &names).unwrap();
        builder.push_event(&start_event(older), &names).unwrap();
        let original = builder.ro.interner.get("older").unwrap();
        let later = names.intern("later");
        builder.push_event(&start_event(later), &names).unwrap();
        builder.push_event(&start_event(older), &names).unwrap();
        let node = builder.stack.last().unwrap().node;
        assert_eq!(
            builder.ro.rows[node.get() as usize].qname.unwrap().local,
            original
        );
        assert_eq!(builder.ro.interner.len(), 8);
    }

    #[test]
    fn repeated_attributes_survive_import_cache_collisions_and_source_changes() {
        let mut builder = RoBuilder::new().unwrap();
        let mut expected = String::from("<root>");
        for source in ["first", "second"] {
            let mut names = Interner::new();
            let root = names.intern("root");
            let attribute_name = format!("{source}-key");
            let attribute = names.intern(&attribute_name);
            let locals: Vec<_> = (0..96)
                .map(|index| names.intern(format!("{source}-node-{index}")))
                .collect();
            if source == "first" {
                builder.push_event(&start_event(root), &names).unwrap();
            }
            for local in locals {
                let mut event = start_event(local);
                let XmlEvent::StartElement { attributes, .. } = &mut event else {
                    unreachable!()
                };
                attributes.push(Attribute {
                    name: QName::local(attribute),
                    expanded: crate::ExpandedName::no_namespace(attribute),
                    value: crate::XmlText::Borrowed("kept"),
                });
                builder.push_event(&event, &names).unwrap();
                let local_name = names.resolve(local);
                builder.end_element(None, local_name).unwrap();
                write!(
                    expected,
                    "<{local_name} {attribute_name}=\"kept\"></{local_name}>"
                )
                .unwrap();
            }
        }
        builder.end_element(None, "root").unwrap();
        expected.push_str("</root>");
        assert_eq!(builder.finish().to_xml_string().unwrap(), expected);
    }

    #[test]
    fn ordinary_loading_uses_initial_storage_then_releases_spare_capacity() {
        let mut builder = RoBuilder::new().unwrap();
        let capacities = (
            builder.ro.rows.capacity(),
            builder.ro.text_buf.capacity(),
            builder.stack.capacity(),
        );
        for _ in 0..12 {
            builder.start_element(None, "section", &[], &[]).unwrap();
        }
        for _ in 0..24 {
            builder
                .start_element(
                    None,
                    "item",
                    &[SinkAttr {
                        prefix: None,
                        local: "sku",
                        value: "in-stock",
                    }],
                    &[],
                )
                .unwrap();
            builder.text("available").unwrap();
            builder.end_element(None, "item").unwrap();
        }
        for _ in 0..12 {
            builder.end_element(None, "section").unwrap();
        }
        assert_eq!(
            (
                builder.ro.rows.capacity(),
                builder.ro.text_buf.capacity(),
                builder.stack.capacity(),
            ),
            capacities
        );
        let document = builder.finish();
        assert_eq!(document.rows.len(), 86);
        assert_eq!(document.rows.capacity(), document.rows.len());
        assert_eq!(document.text_buf.capacity(), document.text_buf.len());
        assert!(document.interner.get("item").is_some());
    }

    #[test]
    fn the_default_row_and_depth_budgets_do_not_double_at_their_last_reserved_slot() {
        let mut builder = RoBuilder::new().unwrap();
        for _ in 0..32 {
            builder.start_element(None, "section", &[], &[]).unwrap();
        }
        assert!(builder.stack.capacity() <= 40);
        for _ in 0..32 {
            builder.end_element(None, "section").unwrap();
        }
        for _ in 0..224 {
            builder.comment("item").unwrap();
        }
        assert_eq!(builder.ro.rows.len(), 258);
        assert!(builder.ro.rows.capacity() <= 258);
    }

    #[test]
    fn finish_reclaims_spare_storage_without_changing_names_or_metadata() {
        let names = Interner::with_capacity(4096, 32 * 1024);
        let mut builder =
            RoBuilder::<false>::with_capacities_and_interner(4096, 32 * 1024, names).unwrap();
        builder
            .start_document(Some(&Declaration {
                version: Some("1.0".into()),
                encoding: Some("UTF-8".into()),
                standalone: Some(true),
            }))
            .unwrap();
        builder
            .doctype("root", Some("public"), Some("root.dtd"))
            .unwrap();
        builder
            .start_element(
                None,
                "root",
                &[SinkAttr {
                    prefix: Some("xml"),
                    local: "id",
                    value: "kept",
                }],
                &[],
            )
            .unwrap();
        builder.text("value").unwrap();
        builder.end_element(None, "root").unwrap();
        builder.ro.base_uri = Some("https://example.test/input.xml".into());
        builder.ro.base_uri.as_mut().unwrap().reserve(32 * 1024);
        let declaration = builder.ro.declaration.as_mut().unwrap();
        declaration.version.as_mut().unwrap().reserve(1024);
        declaration.encoding.as_mut().unwrap().reserve(1024);
        let doctype = &mut builder.ro.doctypes[0].1;
        doctype.name.reserve(1024);
        doctype.public_id.as_mut().unwrap().reserve(1024);
        doctype.system_id.as_mut().unwrap().reserve(1024);
        builder.ro.doctypes.reserve(128);
        builder.ro.id_attributes.reserve(128);
        let mut document = builder.finish();
        assert_eq!(document.rows.capacity(), document.rows.len());
        assert_eq!(document.child_order.capacity(), document.child_order.len());
        assert_eq!(document.text_buf.capacity(), document.text_buf.len());
        assert_eq!(document.doctypes.capacity(), 1);
        assert_eq!(document.id_attributes.capacity(), 0);
        assert!(document.interner.is_frozen());
        assert!(document.interner.get("root").is_some());
        assert!(document.interner.get("missing").is_none());
        let uri = document.base_uri.as_ref().unwrap();
        assert_eq!(uri, "https://example.test/input.xml");
        assert_eq!(uri.capacity(), uri.len());
        let declaration = document.declaration.as_ref().unwrap();
        for field in [&declaration.version, &declaration.encoding] {
            let value = field.as_ref().unwrap();
            assert_eq!(value.capacity(), value.len());
        }
        let doctype = &document.doctypes[0].1;
        for value in [
            &doctype.name,
            doctype.public_id.as_ref().unwrap(),
            doctype.system_id.as_ref().unwrap(),
        ] {
            assert!(!value.is_heap_allocated());
        }
        assert!(document.element_by_id("kept").is_some());
        let xml = document.to_xml_string().unwrap();
        document.shrink_to_fit();
        assert_eq!(document.to_xml_string().unwrap(), xml);
        let copy = ReadOnlyDocument::from_document(&document).unwrap();
        assert!(copy.interner.is_frozen());
        assert_eq!(copy.rows.capacity(), copy.rows.len());
        assert_eq!(copy.text_buf.capacity(), copy.text_buf.len());
        assert_eq!(copy.to_xml_string().unwrap(), xml);
        assert!(copy.element_by_id("kept").is_some());
    }

    #[test]
    fn event_capacity_failure_preserves_the_builder_before_any_writes() {
        for limit in 0..4 {
            let mut builder = RoBuilder::new().unwrap();
            let count = builder.ro.rows.len();
            let name_count = builder.ro.interner.len();
            match limit {
                0 => builder.ro.limits.nodes = count + 1,
                1 => builder.ro.limits.text = 0,
                2 => builder
                    .ro
                    .interner
                    .set_capacity_limits(name_count, usize::MAX),
                _ => {
                    let bytes = builder.ro.interner.stored_bytes();
                    builder.ro.interner.set_capacity_limits(usize::MAX, bytes);
                }
            }
            let mut reader = StringEventReader::from_str("<child attr='value'/>");
            reader.next_raw_event().unwrap().unwrap();
            let event = reader.next_raw_event().unwrap().unwrap();
            let error = builder.push_event(&event, reader.interner()).unwrap_err();
            assert!(error.is_capacity_exceeded());
            assert_eq!(builder.ro.rows.len(), count);
            assert_eq!(builder.ro.interner.len(), name_count);
            assert_eq!(builder.ro.text_buf, "");
            assert_eq!(builder.stack[0].ns_mark, 0);
            assert_eq!(builder.stack.len(), 1);
            assert!(builder.stack[0].last_child.is_none());
        }
    }

    #[test]
    fn event_name_admission_retains_exact_checks_at_capacity() {
        let mut builder = RoBuilder::new().unwrap();
        builder.ro.interner.intern("child");
        builder.ro.interner.intern("attr");
        let count = builder.ro.interner.len();
        let bytes = builder.ro.interner.stored_bytes();
        builder.ro.interner.set_capacity_limits(count, bytes);
        let mut reader = StringEventReader::from_str("<child attr='value'/>");
        reader.next_raw_event().unwrap().unwrap();
        let event = reader.next_raw_event().unwrap().unwrap();
        assert!(
            !builder
                .ro
                .interner
                .can_merge_without_lookup(reader.interner())
        );
        builder.push_event(&event, reader.interner()).unwrap();
        builder.end_element(None, "child").unwrap();
        assert_eq!(
            builder.finish().to_xml_string().unwrap(),
            "<child attr=\"value\"></child>"
        );
    }

    #[test]
    fn repeated_declared_id_names_are_absorbed_once_within_the_name_capacity() {
        let mut builder = RoBuilder::new().unwrap();
        let count = builder.ro.interner.len();
        let bytes = builder.ro.interner.stored_bytes();
        builder
            .ro
            .interner
            .set_capacity_limits(count + 1, bytes + 4);
        let declaration = crate::model::DeclaredIdAttribute::new("item", "key");
        let error = builder
            .absorb_declared_id_names(slice::from_ref(&declaration))
            .unwrap_err();
        assert!(error.is_capacity_exceeded());
        assert_eq!(builder.ro.interner.len(), count);
        assert_eq!(builder.ro.id_attributes, [] as [IdAttribute; 0]);

        builder
            .ro
            .interner
            .set_capacity_limits(count + 2, bytes + 7);
        builder
            .absorb_declared_id_names(&[declaration, declaration])
            .unwrap();
        assert_eq!(
            builder.ro.id_attributes,
            [IdAttribute::Scoped {
                element: builder.ro.interner.get("item").unwrap(),
                attribute: builder.ro.interner.get("key").unwrap(),
            }]
        );
    }

    #[test]
    fn string_and_resolved_starts_check_node_and_name_capacity_before_writing() {
        use alloc::string::ToString as _;

        let mut builder = RoBuilder::new().unwrap();
        let rows = builder.ro.rows.len();
        let names = builder.ro.interner.len();
        let bytes = builder.ro.interner.stored_bytes();
        builder.ro.interner.set_capacity_limits(names, bytes);
        let error = Sink::start_element(&mut builder, None, "child", &[], &[]).unwrap_err();
        assert!(error.is_capacity_exceeded());
        let error = builder
            .start_resolved_element(None, "child", None, &[], &[])
            .unwrap_err();
        assert!(error.is_capacity_exceeded());
        builder.ro.limits.nodes = rows;
        let error = builder
            .start_resolved_element(None, "xml", None, &[], &[])
            .unwrap_err();
        assert!(error.to_string().contains("node count"));
        assert_eq!(builder.ro.rows.len(), rows);
        assert_eq!(builder.ro.interner.len(), names);
        assert_eq!(builder.stack.len(), 1);
    }

    #[test]
    fn an_origin_without_a_built_node_is_not_recorded() {
        let mut builder = RoBuilder::new().unwrap();
        let origin = crate::model::EventOrigin::new("urn:origin");
        builder.event_origin(origin, NodeKind::ProcessingInstruction);
        assert_eq!(builder.ro.entity_origins.iter().count(), 0);
        Sink::processing_instruction(&mut builder, "pi", "").unwrap();
        builder.event_origin(origin, NodeKind::ProcessingInstruction);
        let pi = builder.stack[0].last_child.unwrap().get() as usize;
        assert_eq!(
            builder.ro.entity_origins.iter().collect::<Vec<_>>(),
            [(pi, "urn:origin")]
        );
    }

    #[test]
    fn admitted_tags_preserve_text_offsets_and_reject_a_reserved_offset_before_writing() {
        for namespace in ["", " xmlns='urn:test'"] {
            for extra in ["", " c=''"] {
                let xml = format!("<child{namespace} a='aa' b='b'{extra}/>");
                let mut reader = StringEventReader::from_str(&xml);
                reader.next_raw_event().unwrap().unwrap();
                let event = reader.next_raw_event().unwrap().unwrap();
                let mut builder = RoBuilder::new().unwrap();
                let initial_nodes = builder.ro.rows.len();
                let initial_names = builder.ro.interner.len();
                builder.ro.limits.text = 3;
                let result = builder.push_event(&event, reader.interner());
                if extra.is_empty() {
                    result.unwrap();
                    let element = builder.stack.last().unwrap().node.get() as usize;
                    let first = builder.ro.rows[element].links.first_attribute.unwrap();
                    let second = builder.ro.rows[first.get() as usize]
                        .links
                        .first_child_or_next
                        .unwrap();
                    assert_eq!(builder.ro.rows[first.get() as usize].text_span, (0, 2));
                    assert_eq!(builder.ro.rows[second.get() as usize].text_span, (2, 1));
                    assert_eq!(builder.ro.text_buf, "aab");
                } else {
                    assert!(result.unwrap_err().is_capacity_exceeded());
                    assert_eq!(builder.ro.rows.len(), initial_nodes);
                    assert_eq!(builder.ro.interner.len(), initial_names);
                    assert_eq!(builder.ro.text_buf, "");
                    assert_eq!(builder.stack.len(), 1);
                }
            }
        }
    }

    #[test]
    fn namespaced_event_admission_preserves_exact_capacity_and_failed_start_atomicity() {
        for admit in [false, true] {
            let mut builder = RoBuilder::new().unwrap();
            if admit {
                for name in ["child", "attr", "p", "urn:test"] {
                    builder.ro.interner.intern(name);
                }
            }
            let nodes = builder.ro.rows.len();
            let names = builder.ro.interner.len();
            let bytes = builder.ro.interner.stored_bytes();
            builder.ro.interner.set_capacity_limits(names, bytes);
            let mut reader =
                StringEventReader::from_str("<p:child xmlns:p='urn:test' p:attr='value'/>");
            reader.next_raw_event().unwrap().unwrap();
            let event = reader.next_raw_event().unwrap().unwrap();
            assert!(
                !builder
                    .ro
                    .interner
                    .can_merge_without_lookup(reader.interner())
            );
            let result = builder.push_event(&event, reader.interner());
            if admit {
                result.unwrap();
                builder.end_element(Some("p"), "child").unwrap();
                assert_eq!(
                    builder.finish().to_xml_string().unwrap(),
                    "<p:child xmlns:p=\"urn:test\" p:attr=\"value\"></p:child>"
                );
            } else {
                assert!(result.unwrap_err().is_capacity_exceeded());
                assert_eq!(builder.ro.rows.len(), nodes);
                assert_eq!(builder.ro.interner.len(), names);
                assert_eq!(builder.ro.text_buf, "");
                assert_eq!(builder.ns_scope.len(), 0);
                assert_eq!(builder.stack[0].ns_mark, 0);
                assert_eq!(builder.stack.len(), 1);
                assert!(builder.stack[0].last_child.is_none());
            }
        }
    }

    #[test]
    fn direct_namespaced_events_preserve_shadowing_undeclarations_and_source_interners() {
        let fragments = [
            "<p:first xmlns:p='urn:first' xmlns='urn:base' p:a='one'><child xmlns=''><p:leaf/></child></p:first>",
            "<q:second xmlns:q='urn:second' q:b='two' xml:id='second'/>",
        ];
        let mut builder = RoBuilder::new().unwrap();
        builder.start_element(None, "root", &[], &[]).unwrap();
        for xml in fragments {
            let mut reader = StringEventReader::from_str(xml);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if matches!(
                    event,
                    XmlEvent::StartElement { .. } | XmlEvent::EndElement { .. }
                ) {
                    builder.push_event(&event, reader.interner()).unwrap();
                }
            }
        }
        builder.end_element(None, "root").unwrap();
        let actual = builder.finish();
        let xml = format!("<root>{}{}</root>", fragments[0], fragments[1]);
        let expected = crate::dom::Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            actual.to_xml_string().unwrap(),
            expected.to_xml_string().unwrap()
        );
        assert!(actual.element_by_id("second").is_some());
    }

    #[test]
    fn direct_events_resolve_atoms_in_each_source_interner() {
        let mut builder = RoBuilder::new().unwrap();
        builder.start_element(None, "root", &[], &[]).unwrap();
        for xml in ["<first a='one'/>", "<second b='two'/>"] {
            let mut reader = StringEventReader::from_str(xml);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if matches!(
                    event,
                    XmlEvent::StartElement { .. } | XmlEvent::EndElement { .. }
                ) {
                    builder.push_event(&event, reader.interner()).unwrap();
                }
            }
        }
        builder.end_element(None, "root").unwrap();
        assert_eq!(
            builder.finish().to_xml_string().unwrap(),
            "<root><first a=\"one\"></first><second b=\"two\"></second></root>"
        );
    }

    #[test]
    fn direct_events_recompute_namespaces_from_lexical_bindings() {
        let mut reader =
            StringEventReader::from_str("<p:child xmlns:p='urn:right' p:attr='value'/>");
        reader.next_raw_event().unwrap().unwrap();
        let mut event = reader.next_raw_event().unwrap().unwrap();
        let XmlEvent::StartElement {
            expanded,
            attributes,
            ..
        } = &mut event
        else {
            unreachable!("the fixture starts with an element");
        };
        expanded.namespace = Some(Atom::XMLNS_NS_URI);
        attributes[0].expanded.namespace = Some(Atom::XMLNS_NS_URI);
        let mut builder = RoBuilder::new().unwrap();
        builder.push_event(&event, reader.interner()).unwrap();
        builder.end_element(Some("p"), "child").unwrap();
        let actual = builder.finish();
        let namespace = actual.interner.get("urn:right").unwrap();
        let element = actual.rows[0].links.first_child_or_next.unwrap().get() as usize;
        let attribute = actual.rows[element].links.first_attribute.unwrap().get() as usize;
        assert_eq!(actual.rows[element].expanded_ns, Some(namespace));
        assert_eq!(actual.rows[attribute].expanded_ns, Some(namespace));
    }

    #[test]
    fn failed_start_tag_preserves_nodes_names_text_and_stack() {
        for text_limit in [false, true] {
            let mut builder = RoBuilder::<false>::with_capacity(16).unwrap();
            builder.start_element(None, "root", &[], &[]).unwrap();
            let count = builder.ro.rows.len();
            if text_limit {
                builder.ro.limits.text = 1;
            } else {
                builder.ro.limits.nodes = count + 2;
            }
            let attributes = [
                SinkAttr {
                    prefix: None,
                    local: "first",
                    value: "x",
                },
                SinkAttr {
                    prefix: None,
                    local: "second",
                    value: "y",
                },
            ];
            let error = builder
                .start_element(None, "child", &attributes, &[])
                .unwrap_err();
            assert!(error.is_capacity_exceeded());
            assert_eq!(builder.ro.rows.len(), count);
            assert_eq!(builder.stack.len(), 2);
            assert_eq!(builder.ro.text_buf, "");
            assert!(builder.ro.interner.get("child").is_none());
            assert!(builder.ro.interner.get("first").is_none());
            assert!(
                builder.ro.rows[builder.top().index()]
                    .links
                    .first_child_or_next
                    .is_none()
            );
        }
    }

    #[test]
    fn resolved_start_tags_index_only_xml_id_not_other_matching_name_parts() {
        let mut builder = RoBuilder::<false>::with_capacity(16).expect("builder");
        builder
            .start_resolved_element(
                None,
                "r",
                None,
                &[
                    ResolvedRawAttr {
                        prefix: None,
                        local: "id",
                        namespace: None,
                        value: "unqualified",
                    },
                    ResolvedRawAttr {
                        prefix: Some("xml"),
                        local: "lang",
                        namespace: Some(crate::XML_NS_URI),
                        value: "language",
                    },
                    ResolvedRawAttr {
                        prefix: Some("p"),
                        local: "id",
                        namespace: Some("urn:p"),
                        value: "qualified",
                    },
                    ResolvedRawAttr {
                        prefix: Some("xml"),
                        local: "id",
                        namespace: Some(crate::XML_NS_URI),
                        value: "identifier",
                    },
                ],
                &[SinkNs {
                    prefix: Some("p"),
                    uri: "urn:p",
                }],
            )
            .expect("resolved root");
        builder.end_resolved_element(None, "r").expect("end root");
        let document = builder.finish();
        assert_eq!(
            document
                .element_by_id("identifier")
                .expect("xml:id")
                .local_name(),
            "r"
        );
        for ordinary in ["unqualified", "language", "qualified"] {
            assert!(document.element_by_id(ordinary).is_none());
        }
    }

    #[test]
    fn processing_instructions_admit_one_row_and_reject_all_limits_before_writing() {
        let mut exact = RoBuilder::<false>::with_capacity(16).expect("builder");
        let count = exact.ro.rows.len();
        exact.ro.limits.nodes = count + 1;
        exact
            .processing_instruction("target", "data")
            .expect("exactly one row is available");
        assert_eq!(exact.ro.rows.len(), count + 1);
        for limit in ["nodes", "text", "names"] {
            let mut builder = RoBuilder::<false>::with_capacity(16).expect("builder");
            let count = builder.ro.rows.len();
            match limit {
                "nodes" => {
                    builder.ro.limits.nodes = count;
                    builder.ro.limits.text = 0;
                }
                "text" => builder.ro.limits.text = 0,
                _ => builder
                    .ro
                    .interner
                    .set_capacity_limits(builder.ro.interner.len(), usize::MAX),
            }
            let error = builder
                .processing_instruction("new-target", "data")
                .expect_err("exhausted admission limit");
            assert!(error.is_capacity_exceeded());
            if limit != "names" {
                assert_eq!(
                    error.context(),
                    Some(if limit == "nodes" {
                        "node count limit reached"
                    } else {
                        "text arena limit reached"
                    })
                );
            }
            assert_eq!(builder.ro.rows.len(), count);
            assert_eq!(builder.ro.text_buf, "");
            assert!(builder.ro.interner.get("new-target").is_none());
        }
    }

    #[test]
    fn failed_leaf_preserves_preallocated_columns() {
        for kind in [NodeKind::Text, NodeKind::CData, NodeKind::Comment] {
            for text_limit in [false, true] {
                let mut builder = RoBuilder::<false>::with_capacity(16).unwrap();
                let count = builder.ro.rows.len();
                if text_limit {
                    builder.ro.limits.text = 0;
                } else {
                    builder.ro.limits.nodes = count;
                }
                let error = builder.leaf(kind, "text").expect_err("exhausted limit");
                assert!(error.is_capacity_exceeded());
                assert_eq!(
                    error.context(),
                    Some(if text_limit {
                        "text arena limit reached"
                    } else {
                        "node count limit reached"
                    })
                );
                assert_eq!(builder.ro.rows.len(), count);
                assert_eq!(builder.child_count, 1);
                assert_eq!(builder.ro.text_buf, "");
                assert!(builder.stack[0].last_child.is_none());
            }
        }
        let mut builder = RoBuilder::<false>::with_capacity(16).unwrap();
        let count = builder.ro.rows.len();
        builder.ro.limits.text = 0;
        assert!(builder.comment("text").unwrap_err().is_capacity_exceeded());
        assert_eq!(builder.ro.rows.len(), count);
        assert_eq!(builder.ro.text_buf, "");
        assert!(builder.stack[0].last_child.is_none());

        builder.ro.limits.nodes = count;
        assert!(
            builder
                .doctype("root", None, None)
                .unwrap_err()
                .is_capacity_exceeded()
        );
        assert_eq!(builder.ro.rows.len(), count);
        assert!(builder.ro.doctypes.is_empty());
    }
}
