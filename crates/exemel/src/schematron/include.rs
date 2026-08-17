//! References and traversal over the original, owned schema navigators.

use crate::NodeKind;
use alloc::vec;
use core::fmt;
use core::mem;
use core::ptr;

use crate::dom::NodeSource;
use crate::dom::{Navigator, NavigatorExt, NodeHandle, NodeRef};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::compilation_error::{CompilationResult as Result, diagnostic_at};
use super::error::err;
use super::expansion_budget::ExpansionBudget;
use super::model::FragmentDocument;
use super::schematron::is_schematron_ns;
use super::xpath_rewrite::next_document_call_at_boundary as next_document_call;
use super::{CompilationError, CompilationResource};
use core::result;

pub(super) type SharedNavigator = Arc<dyn Navigator + Send + Sync>;
/// Nested `sch:include` levels. Real schemas nest a few levels; the cap bounds recursion and
/// the native stack even when a resolver keeps returning new documents.
pub(super) const MAX_INCLUDE_DEPTH: usize = 16;

fn join_base(base: &str, rel: &str) -> String {
    crate::uri::normalize_owned_location(crate::schema_loading::resolve_location(
        (!base.is_empty()).then_some(base),
        rel,
    ))
}

fn node_base(node: NodeRef<'_, impl Navigator + ?Sized>, source: Option<&str>) -> String {
    crate::schema_loading::node_base_uri(node, source).unwrap_or_default()
}

fn fragment_error(error: CompilationError) -> crate::Error {
    match error {
        CompilationError::ResourceLimit { .. } => {
            crate::Error::resource_limit(crate::Position::START).with_context(error.to_string())
        }
        CompilationError::Loading { error, .. }
        | CompilationError::Navigator { error, .. }
        | CompilationError::Streaming(error) => error,
        CompilationError::Schema(_) => err(&error.to_string()),
    }
}

/// Whether `attr_local` on `element` holds an `XPath` expression whose `document('…')` calls need
/// base-URI fixup during `<include>` expansion (ISO §6.6).
fn is_xpath_attribute(
    element: crate::dom::ElementRef<'_, dyn Navigator + Send + Sync>,
    attr_local: &str,
) -> bool {
    if !is_schematron_ns(element.namespace_uri()) {
        return false;
    }
    match element.local_name() {
        "rule" => matches!(attr_local, "context" | "subject"),
        "assert" | "report" => matches!(attr_local, "test" | "subject"),
        "let" | "param" => attr_local == "value",
        "value-of" => attr_local == "select",
        "name" => attr_local == "path",
        "pattern" => attr_local == "documents",
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ReferenceKind {
    Include,
    Extends,
}

#[derive(Debug)]
pub(super) struct Reference {
    pub(super) href: String,
    pub(super) base_uri: Option<String>,
    pub(super) kind: ReferenceKind,
    pub(super) depth: usize,
}

pub(super) fn referenced_documents(
    root: NodeRef<'_, impl Navigator + ?Sized>,
    origin: Option<&str>,
    role: Option<ReferenceKind>,
    depth: usize,
    budget: &ExpansionBudget,
) -> Result<Vec<Reference>> {
    let mut stack = Vec::new();
    if role == Some(ReferenceKind::Extends)
        || (is_schematron_ns(root.namespace_uri()) && root.local_name() == Some("schema"))
    {
        stack.extend(element_children(root, budget)?.into_iter().rev());
    } else {
        stack.push(root);
    }
    let mut refs = Vec::new();
    while let Some(elem) = stack.pop() {
        budget.charge(mem::size_of::<Reference>())?;
        if is_schematron_ns(elem.namespace_uri()) {
            let kind = match elem.local_name() {
                Some("include") => Some(ReferenceKind::Include),
                Some("extends")
                    if elem
                        .as_element()
                        .and_then(|element| element.attribute("href"))
                        .is_some() =>
                {
                    Some(ReferenceKind::Extends)
                }
                _ => None,
            };
            if let Some(kind) = kind {
                if let Some(href) = elem
                    .as_element()
                    .and_then(|element| element.attribute("href"))
                {
                    let base = node_base(elem, origin);
                    budget.charge(base.len().saturating_mul(2).saturating_add(href.len()))?;
                    refs.push(Reference {
                        href: join_base(&base, &href),
                        base_uri: (!base.is_empty()).then_some(base),
                        kind,
                        depth,
                    });
                }
                continue;
            }
        }
        stack.extend(element_children(elem, budget)?.into_iter().rev());
    }
    Ok(refs)
}

fn element_children<'a, N: Navigator + ?Sized>(
    root: NodeRef<'a, N>,
    budget: &ExpansionBudget,
) -> Result<Vec<NodeRef<'a, N>>> {
    let mut nodes = Vec::new();
    for element in root.child_elements() {
        budget.charge(mem::size_of::<NodeRef<'_, N>>())?;
        nodes.push(element.as_node());
    }
    Ok(nodes)
}

fn rewrite_document_bases(src: &str, base: &str, budget: &ExpansionBudget) -> Result<String> {
    budget.charge(src.len())?;
    if base.is_empty() || !src.contains("document(") {
        return Ok(src.to_string());
    }
    let mut out = String::new();
    let mut pos = 0;
    while let Some((start, end, literal)) = next_document_call(src, pos) {
        budget.charge(start - pos)?;
        out.push_str(&src[pos..start]);
        budget.charge(base.len().saturating_add(literal.len()))?;
        let joined = join_base(base, &literal);
        budget.charge(joined.len().saturating_mul(6).saturating_add(32))?;
        out.push_str("document(");
        super::location::push_literal(&joined, &mut out);
        out.push(')');
        pos = end;
    }
    budget.charge(src.len() - pos)?;
    out.push_str(&src[pos..]);
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SchemaNode {
    source: usize,
    node: NodeHandle,
}

#[derive(Clone, Copy)]
pub(super) struct SchemaNodeRef<'a> {
    sources: &'a SchemaSources,
    source: usize,
    node: NodeRef<'a, dyn Navigator + Send + Sync>,
}

impl fmt::Debug for SchemaNodeRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.node.fmt(f)
    }
}
impl PartialEq for SchemaNodeRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.sources, other.sources)
            && self.source == other.source
            && self.node == other.node
    }
}
impl Eq for SchemaNodeRef<'_> {}

impl<'a> SchemaNodeRef<'a> {
    pub(super) fn retain(self) -> SchemaNode {
        SchemaNode {
            source: self.source,
            node: self.node.handle(),
        }
    }
    pub(super) fn local_name(self) -> Option<&'a str> {
        self.node.local_name()
    }
    pub(super) fn namespace_uri(self) -> Option<&'a str> {
        self.node.namespace_uri()
    }
    pub(super) fn kind(self) -> NodeKind {
        self.node.kind()
    }
    pub(super) fn node_text(self) -> Option<String> {
        self.node.node_text().map(Cow::into_owned)
    }
    pub(super) fn attribute(self, local: &str) -> Option<&'a str> {
        last_attribute(
            self.sources.sources[self.source].attributes(self.node.position()),
            local,
        )
    }
    pub(super) fn children(self) -> Result<vec::IntoIter<Self>> {
        self.sources.children(self)
    }
    pub(super) fn child_elements(self) -> Result<vec::IntoIter<Self>> {
        self.sources.child_elements(self)
    }
    pub(super) fn string_value(self) -> Result<String> {
        self.sources.string_value(self)
    }
    pub(super) fn xml_lang(self) -> Option<String> {
        SchemaSources::xml_lang(self)
    }
    pub(super) fn location(self) -> Option<&'a str> {
        self.sources.sources[self.source].location.as_deref()
    }
    pub(super) fn base_uri(self) -> Result<Option<String>> {
        let source = &self.sources.sources[self.source];
        let base = crate::schema_loading::node_base_uri(self.node, source.location.as_deref());
        if let Some(base) = &base {
            self.sources
                .budget
                .charge_at(base.len(), source.location.as_deref())?;
        }
        Ok(base)
    }
}

fn last_attribute<'a>(attributes: &'a [(String, String)], local: &str) -> Option<&'a str> {
    attributes
        .iter()
        .rev()
        .find_map(|(name, value)| (name == local).then_some(value.as_str()))
}

struct Source {
    navigator: SharedNavigator,
    location: Option<String>,
    /// The range of [`Self::attributes`] that holds each storage position's attributes.
    attribute_spans: Vec<(usize, usize)>,
    /// Unqualified attribute names and base-rewritten values, grouped by element.
    attributes: Vec<(String, String)>,
}

impl Source {
    /// The unqualified attributes of the node at `position`, in document order.
    fn attributes(&self, position: usize) -> &[(String, String)] {
        self.attribute_spans
            .get(position)
            .and_then(|&(start, end)| self.attributes.get(start..end))
            .unwrap_or_default()
    }
}

pub(super) struct SchemaSources {
    sources: Vec<Source>,
    locations: BTreeMap<String, usize>,
    budget: ExpansionBudget,
}

impl SchemaSources {
    pub(super) fn new(
        main: SharedNavigator,
        loaded: BTreeMap<String, SharedNavigator>,
        budget: ExpansionBudget,
        origin: Option<String>,
    ) -> Result<Self> {
        let mut sources = vec![Self::source(main, origin, &budget)?];
        let mut locations = BTreeMap::new();
        for (href, navigator) in loaded {
            budget.charge(
                href.len()
                    .saturating_mul(2)
                    .saturating_add(mem::size_of::<Source>()),
            )?;
            locations.insert(href.clone(), sources.len());
            sources.push(Self::source(navigator, Some(href), &budget)?);
        }
        Ok(Self {
            sources,
            locations,
            budget,
        })
    }

    fn source(
        navigator: SharedNavigator,
        location: Option<String>,
        budget: &ExpansionBudget,
    ) -> Result<Source> {
        let mut attribute_spans = vec![(0, 0); navigator.storage_len()];
        let mut attributes = Vec::new();
        let mut stack = vec![NodeRef::from_position(
            navigator.as_ref(),
            navigator.storage_root(),
        )];
        while let Some(node) = stack.pop() {
            budget.charge(mem::size_of::<NodeRef<'_, dyn Navigator + Send + Sync>>())?;
            if let Some(element) = node.as_element() {
                let start = attributes.len();
                let base = node_base(node, location.as_deref());
                for attribute in element.attributes() {
                    if attribute.namespace_uri().is_none() {
                        let local = attribute.local_name();
                        budget.charge(local.len())?;
                        let value = attribute.as_node().string_value();
                        let stored = if is_xpath_attribute(element, local) {
                            rewrite_document_bases(&value, &base, budget)?
                        } else {
                            budget.charge(value.len())?;
                            value.into_owned()
                        };
                        attributes.push((local.to_string(), stored));
                    }
                }
                attribute_spans[node.position()] = (start, attributes.len());
            }
            for child in node.children() {
                budget.charge(mem::size_of::<NodeRef<'_, dyn Navigator + Send + Sync>>())?;
                stack.push(child);
            }
        }
        Ok(Source {
            navigator,
            location,
            attribute_spans,
            attributes,
        })
    }

    pub(super) fn document_element(&self) -> Option<SchemaNodeRef<'_>> {
        let nav = self.sources[0].navigator.as_ref();
        let node = NodeRef::from_position(nav, nav.storage_document_element()?);
        Some(SchemaNodeRef {
            sources: self,
            source: 0,
            node,
        })
    }

    pub(super) fn resolve(&self, retained: SchemaNode) -> SchemaNodeRef<'_> {
        SchemaNodeRef {
            sources: self,
            source: retained.source,
            node: NodeRef::new(
                self.sources[retained.source].navigator.as_ref(),
                retained.node,
            ),
        }
    }

    fn nav(node: SchemaNodeRef<'_>) -> &(dyn Navigator + Send + Sync) {
        node.node.document()
    }

    fn charge_node(&self, node: SchemaNodeRef<'_>, budget: &ExpansionBudget) -> Result<()> {
        let source = &self.sources[node.source];
        let mut bytes = mem::size_of::<SchemaNodeRef<'_>>();
        match node.kind() {
            NodeKind::Element => {
                let nav = Self::nav(node);
                let element = node
                    .node
                    .as_element()
                    .expect("element has valid name metadata");
                let qname = element.raw_qname();
                bytes = bytes.saturating_add(nav.interner().resolve(qname.local).len());
                if let Some(prefix) = qname.prefix {
                    bytes = bytes.saturating_add(nav.interner().resolve(prefix).len());
                }
                if let Some(ns) = node.namespace_uri() {
                    bytes = bytes.saturating_add(ns.len());
                }
                for (key, value) in source.attributes(node.node.position()) {
                    bytes = bytes.saturating_add(key.len()).saturating_add(value.len());
                }
                for attr in element.attributes() {
                    if let Some(ns) = attr.namespace_uri() {
                        bytes = bytes
                            .saturating_add(attr.local_name().len())
                            .saturating_add(ns.len())
                            .saturating_add(attr.as_node().string_value().len());
                    }
                }
                for ns in element.namespaces() {
                    let (prefix, uri) = ns.raw_binding();
                    bytes = bytes
                        .saturating_add(nav.interner().resolve(uri).len())
                        .saturating_add(prefix.map_or(0, |p| nav.interner().resolve(p).len()));
                }
            }
            NodeKind::Comment => {
                bytes = bytes.saturating_add(node.node.string_value().len());
            }
            NodeKind::ProcessingInstruction => {
                bytes = bytes
                    .saturating_add(node.node.pi_target().map_or(
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every ProcessingInstruction node has Some(target), so the map_or(0, ...) fallback is unreachable.")]
                        0,
                        str::len,
                    ))
                    .saturating_add(node.node.string_value().len());
            }
            _ => {}
        }
        budget.charge_at(bytes, source.location.as_deref())?;
        if matches!(node.kind(), NodeKind::Text | NodeKind::CData) {
            budget.charge_at(node.node.string_value().len(), source.location.as_deref())?;
        }
        Ok(())
    }

    pub(super) fn error_at(
        &self,
        node: SchemaNodeRef<'_>,
        message: impl AsRef<str>,
    ) -> CompilationError {
        let mut diagnostic = diagnostic_at(node.node, message);
        if let Some(location) = &self.sources[node.source].location {
            diagnostic = diagnostic.with_location(location);
        }
        CompilationError::Schema(vec![diagnostic])
    }

    pub(super) fn limit_at(
        &self,
        node: SchemaNodeRef<'_>,
        resource: CompilationResource,
        limit: usize,
    ) -> CompilationError {
        CompilationError::ResourceLimit {
            resource,
            limit,
            location: self.sources[node.source].location.clone(),
        }
    }

    pub(super) fn string_value(&self, node: SchemaNodeRef<'_>) -> Result<String> {
        if node.kind() != NodeKind::Element {
            return Ok(node.node.string_value().into_owned());
        }
        let mut result = String::new();
        let mut stack: Vec<_> = self.children(node)?.rev().collect();
        while let Some(child) = stack.pop() {
            match child.kind() {
                NodeKind::Text | NodeKind::CData => result.push_str(&child.node.string_value()),
                NodeKind::Element => stack.extend(self.children(child)?.rev()),
                _ => {}
            }
        }
        Ok(result)
    }

    pub(super) fn xml_lang(node: SchemaNodeRef<'_>) -> Option<String> {
        for element in node
            .node
            .ancestors_and_self()
            .filter_map(crate::dom::NodeRef::as_element)
        {
            if let Some(value) = element.attribute_ns(Some(crate::XML_NS_URI), "lang") {
                return Some(value.into_owned());
            }
        }
        None
    }

    pub(super) fn fragment(self: &Arc<Self>, node: SchemaNodeRef<'_>) -> Result<FragmentDocument> {
        FragmentDocument::from_source(Arc::clone(self), node.retain())
    }

    pub(super) fn expansion_budget(&self) -> &ExpansionBudget {
        &self.budget
    }

    pub(super) fn check_expansion(&self, root: SchemaNodeRef<'_>) -> Result<()> {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            stack.extend(self.children(node)?);
        }
        Ok(())
    }

    pub(super) fn fragment_charges_plan(
        &self,
        content: SchemaNodeRef<'_>,
        mut charge: impl FnMut(usize) -> Result<()>,
    ) -> Result<Option<crate::Error>> {
        let mut pending = vec![content];
        while let Some(node) = pending.pop() {
            charge(256)?;
            let nav = Self::nav(node);
            charge(
                node.local_name()
                    .unwrap_or_default()
                    .len()
                    .saturating_add(node.namespace_uri().unwrap_or_default().len()),
            )?;
            for ns in node
                .node
                .as_element()
                .into_iter()
                .flat_map(crate::dom::ElementRef::namespaces)
            {
                let (prefix, uri) = ns.raw_binding();
                charge(
                    32usize
                        .saturating_add(nav.interner().resolve(uri).len())
                        .saturating_add(
                            prefix.map_or(0, |prefix| nav.interner().resolve(prefix).len()),
                        ),
                )?;
            }
            for (name, value) in self.sources[node.source].attributes(node.node.position()) {
                charge(name.len().saturating_add(value.len()).saturating_mul(2))?;
            }
            if matches!(
                node.kind(),
                NodeKind::Text
                    | NodeKind::CData
                    | NodeKind::Comment
                    | NodeKind::ProcessingInstruction
            ) {
                charge(node.node.string_value().len().saturating_mul(2))?;
            }
            match self.children_with_budget(node, &self.budget) {
                Ok(children) => pending.extend(children),
                Err(error @ CompilationError::ResourceLimit { .. }) => return Err(error),
                Err(error) => return Ok(Some(fragment_error(error))),
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    fn fragment_charges(
        &self,
        content: SchemaNodeRef<'_>,
        mut charge: impl FnMut(usize) -> crate::Result<()>,
    ) -> crate::Result<()> {
        let mut callback_error = None;
        let result = self
            .fragment_charges_plan(content, |bytes| {
                if let Err(error) = charge(bytes) {
                    callback_error = Some(error);
                    return Err(CompilationError::Schema(Vec::new()));
                }
                Ok(())
            })
            .map_err(fragment_error);
        if let Some(error) = callback_error {
            return Err(error);
        }
        if let Some(error) = result? {
            return Err(error);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn materialize_fragment(
        &self,
        content: SchemaNodeRef<'_>,
    ) -> crate::Result<crate::dom::ReadOnlyDocument> {
        let mut sink = crate::dom::ro_store::RoBuilder::new_fragment()?;
        self.write_fragment(content, &mut sink)?;
        Ok(sink.finish())
    }

    #[inline]
    pub(super) fn write_fragment_plan<S: crate::sink::Sink>(
        &self,
        content: SchemaNodeRef<'_>,
        sink: &mut S,
    ) -> Result<Option<crate::Error>>
    where
        crate::Error: From<S::Error>,
    {
        self.write_fragment_inner(content, sink, &self.budget)
    }

    #[cfg(test)]
    #[inline]
    fn write_fragment<S: crate::sink::Sink>(
        &self,
        content: SchemaNodeRef<'_>,
        sink: &mut S,
    ) -> crate::Result<()>
    where
        crate::Error: From<S::Error>,
    {
        self.write_fragment_with_budget(content, sink, &self.budget)
    }

    #[cfg(test)]
    fn write_fragment_with_budget<S: crate::sink::Sink>(
        &self,
        content: SchemaNodeRef<'_>,
        sink: &mut S,
        budget: &ExpansionBudget,
    ) -> crate::Result<()>
    where
        crate::Error: From<S::Error>,
    {
        if let Some(error) = self
            .write_fragment_inner(content, sink, budget)
            .map_err(fragment_error)?
        {
            return Err(error);
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "keeps namespace repair and expanded source traversal in emission order"
    )]
    fn write_fragment_inner<S: crate::sink::Sink>(
        &self,
        content: SchemaNodeRef<'_>,
        sink: &mut S,
        budget: &ExpansionBudget,
    ) -> Result<Option<crate::Error>>
    where
        crate::Error: From<S::Error>,
    {
        use crate::dom::Events;
        use crate::sink::{SinkAttr, SinkNs};
        enum Work<'a> {
            Open(SchemaNodeRef<'a>),
            Close(Option<String>, String),
        }
        let nav = Self::nav(content);
        let namespaces: Vec<_> = content
            .node
            .as_element()
            .into_iter()
            .flat_map(crate::dom::ElementRef::namespaces_in_scope)
            .filter_map(|n| {
                let (prefix, uri) = n.raw_binding();
                let prefix = prefix.map(|p| nav.interner().resolve(p))?;
                (prefix != "xml").then_some(SinkNs {
                    prefix: Some(prefix),
                    uri: nav.interner().resolve(uri),
                })
            })
            .collect();
        let ns_bytes = namespaces.iter().fold(0usize, |total, ns| {
            total
                .saturating_add(ns.prefix.map_or(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every SinkNs entry in namespaces is built directly above with prefix: Some(prefix), so the None fallback is unreachable.")]
                    0,
                    str::len,
                ))
                .saturating_add(ns.uri.len())
        });
        budget.charge_at(ns_bytes, content.location())?;
        if let Err(error) = sink.start_element(None, "sch-frag", &[], &namespaces) {
            return Ok(Some(error.into()));
        }
        let children = match self.children_with_budget(content, budget) {
            Ok(children) => children,
            Err(error @ CompilationError::ResourceLimit { .. }) => return Err(error),
            Err(error) => return Ok(Some(fragment_error(error))),
        };
        let mut stack: Vec<_> = children
            .rev()
            .filter(|&node| {
                !matches!(
                    node.kind(),
                    NodeKind::Comment | NodeKind::ProcessingInstruction
                )
            })
            .map(Work::Open)
            .collect();
        while let Some(work) = stack.pop() {
            match work {
                Work::Close(prefix, local) => {
                    if let Err(error) = sink.end_element(prefix.as_deref(), &local) {
                        return Ok(Some(error.into()));
                    }
                }
                Work::Open(node) => match node.kind() {
                    NodeKind::Element => {
                        let mut reader = Events::new(node.node);
                        let raw = match reader.next_raw_event().transpose() {
                            Ok(event) => event,
                            Err(error) => return Ok(Some(error)),
                        };
                        let (name, expanded, attributes, namespaces) = raw
                            .and_then(start_element_parts)
                            .expect("the events of an element start with its StartElement");
                        let names = reader.interner();
                        let local = names.resolve(name.local);
                        let prefix = name.prefix.map(|p| names.resolve(p));
                        let attributes: Vec<_> = attributes
                            .iter()
                            .map(|a| SinkAttr {
                                prefix: a.name.prefix.map(|p| names.resolve(p)),
                                local: names.resolve(a.name.local),
                                value: &a.value,
                            })
                            .collect();
                        let mut namespaces: Vec<_> = namespaces
                            .iter()
                            .map(|ns| SinkNs {
                                prefix: ns.prefix.map(|p| names.resolve(p)),
                                uri: names.resolve(ns.uri),
                            })
                            .filter(|ns| ns.prefix != Some("xml"))
                            .collect();
                        if prefix.is_none() && expanded.namespace.is_none() {
                            namespaces.retain(|ns| ns.prefix.is_some());
                            namespaces.push(SinkNs {
                                prefix: None,
                                uri: "",
                            });
                        }
                        if let Err(error) =
                            sink.start_element(prefix, local, &attributes, &namespaces)
                        {
                            return Ok(Some(error.into()));
                        }
                        stack.push(Work::Close(
                            prefix.map(ToString::to_string),
                            local.to_string(),
                        ));
                        let children = match self.children_with_budget(node, budget) {
                            Ok(children) => children,
                            Err(error @ CompilationError::ResourceLimit { .. }) => {
                                return Err(error);
                            }
                            Err(error) => return Ok(Some(fragment_error(error))),
                        };
                        stack.extend(children.rev().map(Work::Open));
                    }
                    NodeKind::Text | NodeKind::CData => {
                        if let Err(error) = sink.text(&node.node.string_value()) {
                            return Ok(Some(error.into()));
                        }
                    }
                    NodeKind::Comment => {
                        if let Err(error) = sink.comment(&node.node.string_value()) {
                            return Ok(Some(error.into()));
                        }
                    }
                    // Expanded children are elements, character data, comments, and processing
                    // instructions.
                    _ => {
                        let target = node
                            .node
                            .pi_target()
                            .expect("the remaining child kind is a processing instruction");
                        if let Err(error) =
                            sink.processing_instruction(target, &node.node.string_value())
                        {
                            return Ok(Some(error.into()));
                        }
                    }
                },
            }
        }
        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "The only production sink is FragmentCopyPlan, which stores the closing name only to replay it into concrete RoBuilder::end_element; that implementation ignores both names and restores the structural frame. No external sink receives this private traversal.")]
        if let Err(error) = sink.end_element(None, "sch-frag") {
            return Ok(Some(error.into()));
        }
        Ok(None)
    }

    pub(super) fn children<'a>(
        &'a self,
        node: SchemaNodeRef<'a>,
    ) -> Result<vec::IntoIter<SchemaNodeRef<'a>>> {
        self.children_with_budget(node, &self.budget)
    }

    fn children_with_budget<'a>(
        &'a self,
        node: SchemaNodeRef<'a>,
        budget: &ExpansionBudget,
    ) -> Result<vec::IntoIter<SchemaNodeRef<'a>>> {
        let mut result = Vec::new();
        let mut next = node.node.first_child();
        while let Some(child) = next {
            self.expand(
                SchemaNodeRef {
                    sources: self,
                    source: node.source,
                    node: child,
                },
                0,
                &mut result,
                budget,
            )?;
            next = child.next_sibling();
        }
        Ok(result.into_iter())
    }

    pub(super) fn child_elements<'a>(
        &'a self,
        node: SchemaNodeRef<'a>,
    ) -> Result<vec::IntoIter<SchemaNodeRef<'a>>> {
        Ok(self
            .children(node)?
            .filter(|&c| c.kind() == NodeKind::Element)
            .collect::<Vec<_>>()
            .into_iter())
    }

    fn expand<'a>(
        &'a self,
        node: SchemaNodeRef<'a>,
        depth: usize,
        out: &mut Vec<SchemaNodeRef<'a>>,
        budget: &ExpansionBudget,
    ) -> Result<()> {
        self.charge_node(node, budget)?;
        let kind = if is_schematron_ns(node.namespace_uri()) {
            match node.local_name() {
                Some("include") => Some(ReferenceKind::Include),
                Some("extends") if node.attribute("href").is_some() => Some(ReferenceKind::Extends),
                _ => None,
            }
        } else {
            None
        };
        let Some(kind) = kind else {
            out.push(node);
            return Ok(());
        };
        if depth >= MAX_INCLUDE_DEPTH {
            return Err(self.limit_at(
                node,
                CompilationResource::ReferenceDepth,
                MAX_INCLUDE_DEPTH,
            ));
        }
        let href = node
            .attribute("href")
            .ok_or_else(|| self.error_at(node, "<include> without an href"))?;
        let href = join_base(
            &node_base(node.node, self.sources[node.source].location.as_deref()),
            href,
        );
        let source = *self
            .locations
            .get(&href)
            .ok_or_else(|| self.error_at(node, "unresolved Schematron reference"))?;
        let nav = self.sources[source].navigator.as_ref();
        let root = nav
            .document_element()
            .map(crate::dom::ElementRef::as_node)
            .expect("compilation rejects an answered document without an element");
        if kind == ReferenceKind::Extends
            || (is_schematron_ns(root.namespace_uri()) && root.local_name() == Some("schema"))
        {
            for child in element_children(root, budget)? {
                self.expand(
                    SchemaNodeRef {
                        sources: self,
                        source,
                        node: child,
                    },
                    depth + 1,
                    out,
                    budget,
                )?;
            }
        } else {
            self.expand(
                SchemaNodeRef {
                    sources: self,
                    source,
                    node: root,
                },
                depth + 1,
                out,
                budget,
            )?;
        }
        Ok(())
    }
}

/// The name, attributes, and namespace declarations of a `StartElement` event.
fn start_element_parts(
    event: crate::XmlEvent<'_>,
) -> Option<(
    crate::QName,
    crate::ExpandedName,
    Vec<crate::Attribute<'_>>,
    Vec<crate::NamespaceBinding>,
)> {
    match event {
        crate::XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            ..
        } => Some((name, expanded, attributes, namespaces)),
        _ => None,
    }
}

/// Count serialized XML bytes up to `limit`, returning `Ok(None)` as soon as `limit` is exceeded.
/// Do not retain serialized source or feed it back into compilation.
/// Discard pending writer output after each event.
pub(super) fn document_size(
    nav: &(impl Navigator + ?Sized),
    limit: usize,
) -> result::Result<Option<usize>, crate::Error> {
    use crate::XmlEvent;
    use crate::dom::Events;
    use crate::sink::forward_event;
    use crate::{stream::WriterOptions, writer::PushWriter};

    let mut size = 0usize;
    let mut reader = Events::new(NodeRef::from_position(nav, nav.storage_root()));
    let mut writer = PushWriter::with_options(
        &WriterOptions::default().with_write_declaration(nav.declaration().is_some()),
    );
    while let Some(event) = reader.next_raw_event() {
        let event = event?;
        let remaining = limit.saturating_sub(size);
        let lower_bound = match &event {
            XmlEvent::Text(text) | XmlEvent::CData(text) => text.as_str().len(),
            XmlEvent::Comment(text) => text.as_str().len().saturating_add(7),
            XmlEvent::ProcessingInstruction { target, data } => target
                .as_str()
                .len()
                .saturating_add(data.as_str().len())
                .saturating_add(4),
            XmlEvent::StartElement { attributes, .. } => attributes
                .iter()
                .fold(0usize, |acc, attr| acc.saturating_add(attr.value.len())),
            _ => 0,
        };
        if lower_bound > remaining {
            return Ok(None);
        }
        forward_event(&event, reader.interner(), &mut writer)?;
        size = size.saturating_add(writer.pending().len());
        writer.clear_pending();
        if size > limit {
            return Ok(None);
        }
    }
    Ok(Some(size))
}

#[cfg(test)]
mod tests {
    use super::join_base;
    use crate::dom::NodeSource;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::{Declaration, Error, Position};
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::mem;

    #[test]
    fn reference_discovery_preserves_nested_source_order_and_returns_child_budget_errors() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><pattern><include href='first.sch'/><include href='second.sch'/></pattern></schema>",
            ),
        ).expect("source");
        let root = document.document_element().expect("schema").as_node();
        let references =
            super::referenced_documents(root, None, None, 0, &super::ExpansionBudget::default())
                .expect("references");
        assert_eq!(
            references
                .iter()
                .map(|reference| reference.href.as_str())
                .collect::<Vec<_>>(),
            ["first.sch", "second.sch"]
        );
        let pattern = root.child_elements().next().expect("pattern").as_node();
        let error = super::referenced_documents(
            pattern,
            None,
            None,
            0,
            &super::ExpansionBudget::with_work_allowance(1),
        )
        .map(|_| ())
        .expect_err("child collection must exceed allowance");
        assert!(matches!(
            error,
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::ExpansionWork,
                ..
            }
        ));
    }

    #[test]
    fn fragment_default_namespace_accounting_does_not_charge_a_nonexistent_prefix() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<let xmlns='urn:payload'/>"),
        )
        .expect("source");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::default(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("sources");
        let root = sources.document_element().expect("root");
        let mut charges = Vec::new();
        sources
            .fragment_charges(root, |amount| {
                charges.push(amount);
                Ok(())
            })
            .expect("charges");
        assert!(charges.contains(&(32 + "urn:payload".len())), "{charges:?}");
    }

    #[test]
    fn attribute_lookup_retains_last_value_precedence_after_reader_recovery() {
        let attributes = [
            (String::from("defaultPhase"), String::from("first")),
            (String::from("other"), String::from("ignored")),
            (String::from("defaultPhase"), String::from("last")),
        ];
        assert_eq!(
            super::last_attribute(&attributes, "defaultPhase"),
            Some("last")
        );
        assert_eq!(super::last_attribute(&attributes, "absent"), None);
        let options = crate::stream::ReaderOptions::default().with_recover(true);
        let reader = crate::stream::adapters::StringEventReader::from_str_with_options(
            "<schema defaultPhase='first' defaultPhase='last'/>",
            &options,
        );
        let document = crate::dom::ReadOnlyDocument::parse(reader).expect("recovered schema");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::default(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("sources");
        assert_eq!(
            sources
                .document_element()
                .expect("root")
                .attribute("defaultPhase"),
            Some("first")
        );
    }

    #[test]
    fn foreign_include_elements_do_not_create_loading_requests() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema xmlns='http://purl.oclc.org/dsdl/schematron' xmlns:f='urn:foreign'>\
                 <f:include href='never.sch'/><f:extends href='also-never.sch'/></schema>",
            ),
        )
        .expect("foreign extensions are valid XML");
        let root = document.document_element().expect("schema").as_node();
        let references =
            super::referenced_documents(root, None, None, 0, &super::ExpansionBudget::default())
                .expect("ignored extension references");
        assert!(references.is_empty());
        let main: super::SharedNavigator = Arc::new(document);
        let sources = super::SchemaSources::new(
            main,
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("foreign extensions do not require loaded documents");
        let children: Vec<_> = sources
            .document_element()
            .expect("schema")
            .child_elements()
            .expect("expansion does not interpret foreign include or extends")
            .collect();
        assert_eq!(
            children
                .iter()
                .map(|child| child.local_name())
                .collect::<Vec<_>>(),
            [Some("include"), Some("extends")]
        );
        assert!(
            children
                .iter()
                .all(|child| child.namespace_uri() == Some("urn:foreign"))
        );
    }

    #[test]
    fn start_element_parts_accept_only_start_tags() {
        assert_eq!(
            super::start_element_parts(crate::XmlEvent::EndDocument),
            None
        );
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r a='1'/>"),
        )
        .expect("valid fixture");
        let mut reader = crate::dom::Events::new(
            doc.document_element()
                .expect("fixture has an element")
                .as_node(),
        );
        let (_, _, attributes, namespaces) = reader
            .next_raw_event()
            .and_then(Result::ok)
            .and_then(super::start_element_parts)
            .expect("an element starts with its start tag");
        assert_eq!(attributes.len(), 1);
        assert!(namespaces.is_empty(), "{namespaces:?}");
    }

    #[test]
    fn source_initialization_preserves_prior_expansion_work_charges() {
        let parse = |xml| -> super::SharedNavigator {
            Arc::new(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str(xml),
                )
                .expect("valid schema source"),
            )
        };
        let main = parse("<schema/>");
        let loaded = BTreeMap::from([("included.sch".into(), parse("<schema/>"))]);
        let sources = super::SchemaSources::new(
            Arc::clone(&main),
            loaded.clone(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("fresh work budget admits both sources");
        assert_eq!(sources.sources.len(), 2);
        assert!(sources.locations.contains_key("included.sch"));

        let budget = super::ExpansionBudget::default();
        for _ in 0..super::super::expansion_budget::MAX_EXPANSION_WORK - 3 {
            budget.charge(0).expect("prior work stays within the limit");
        }
        let error = super::SchemaSources::new(main, loaded, budget, None)
            .err()
            .expect("main-source indexing leaves no work for the referenced source");
        assert!(matches!(
            error,
            super::CompilationError::ResourceLimit {
                resource: super::CompilationResource::ExpansionWork,
                limit: super::super::expansion_budget::MAX_EXPANSION_WORK,
                location: None,
            }
        ));
    }

    #[test]
    fn fragment_errors_keep_the_limit_category_and_wrapped_errors() {
        use super::{CompilationError, CompilationResource, fragment_error};
        let limit = CompilationError::ResourceLimit {
            resource: CompilationResource::ExpansionWork,
            limit: 5,
            location: None,
        };
        let message = limit.to_string();
        let error = fragment_error(limit);
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(error.to_string().contains(&message), "{error}");
        let inner = || Error::unsupported_feature(Position::START).with_context("inner cause");
        for wrapped in [
            CompilationError::Loading {
                location: Some("a.sch".into()),
                error: inner(),
            },
            CompilationError::Navigator {
                location: None,
                error: inner(),
            },
            CompilationError::Streaming(inner()),
        ] {
            let error = fragment_error(wrapped);
            assert_eq!(error.category(), crate::ErrorCategory::UnsupportedFeature);
            assert_eq!(error.to_string(), inner().to_string());
        }
    }

    #[test]
    fn fragment_charges_stop_at_the_first_refused_charge() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<r xmlns:p='urn:p' a='v'>text</r>",
                ),
            )
            .expect("valid fragment source"),
        );
        let sources = super::SchemaSources::new(
            navigator,
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("bounded sources");
        let root = sources.document_element().expect("document element");
        let mut all = Vec::new();
        sources
            .fragment_charges(root, |bytes| {
                all.push(bytes);
                Ok(())
            })
            .expect("unlimited charges");
        assert_eq!(all, [256, 1, 38, 4, 256, 0, 8]);
        for refused in 0..all.len() {
            let mut accepted = 0;
            let error = sources
                .fragment_charges(root, |_| {
                    if accepted == refused {
                        return Err(Error::resource_limit(Position::START));
                    }
                    accepted += 1;
                    Ok(())
                })
                .expect_err("a refused charge stops the walk");
            assert_eq!(accepted, refused);
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        }
    }

    fn budget_with_bytes(allowance: usize) -> super::ExpansionBudget {
        let budget = super::ExpansionBudget::default();
        budget
            .charge(crate::schematron::expansion_budget::MAX_EXPANSION_BYTES - allowance)
            .expect("reserve allowance");
        budget
    }

    #[test]
    fn xpath_attribute_classification_matches_only_schematron_expression_attributes() {
        let check = |ns: Option<&str>, elem: &str, attr: &str| {
            let xml = match ns {
                Some(uri) => format!("<{elem} xmlns='{uri}'/>"),
                None => format!("<{elem}/>"),
            };
            let doc: super::SharedNavigator = Arc::new(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str(&xml),
                )
                .expect("element doc"),
            );
            let nav: &(dyn crate::dom::Navigator + Send + Sync) = doc.as_ref();
            let element = crate::dom::ElementRef::new(crate::dom::NodeRef::from_position(
                nav,
                nav.storage_document_element().expect("root element"),
            ));
            super::is_xpath_attribute(element, attr)
        };
        let sch = Some("http://purl.oclc.org/dsdl/schematron");
        let foreign = Some("urn:other");
        for ns in [None, sch] {
            assert!(check(ns, "rule", "context"));
            assert!(check(ns, "rule", "subject"));
            assert!(!check(ns, "rule", "test"));
            assert!(!check(ns, "rule", ""));
            assert!(!check(ns, "rule", "xyzzy"));

            for elem in ["assert", "report"] {
                assert!(check(ns, elem, "test"));
                assert!(check(ns, elem, "subject"));
                assert!(!check(ns, elem, "context"));
                assert!(!check(ns, elem, ""));
                assert!(!check(ns, elem, "xyzzy"));
            }

            for elem in ["let", "param"] {
                assert!(check(ns, elem, "value"));
                assert!(!check(ns, elem, "name"));
                assert!(!check(ns, elem, ""));
                assert!(!check(ns, elem, "xyzzy"));
            }

            assert!(check(ns, "value-of", "select"));
            assert!(!check(ns, "value-of", "path"));
            assert!(!check(ns, "value-of", ""));
            assert!(!check(ns, "value-of", "xyzzy"));

            assert!(check(ns, "name", "path"));
            assert!(!check(ns, "name", "select"));
            assert!(!check(ns, "name", ""));
            assert!(!check(ns, "name", "xyzzy"));

            assert!(check(ns, "pattern", "documents"));
            assert!(!check(ns, "pattern", "id"));
            assert!(!check(ns, "pattern", ""));
            assert!(!check(ns, "pattern", "xyzzy"));

            assert!(!check(ns, "schema", "context"));
            assert!(!check(ns, "xyzzy", "context"));
        }
        assert!(!check(foreign, "rule", "context"));
        assert!(!check(foreign, "assert", "test"));
    }

    #[test]
    fn schema_node_location_and_charge_node_account_for_all_components_exactly() {
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<p:item xmlns='urn:def' xmlns:p='urn:p' k='val' p:qk='qval'><?targ data?></p:item>",
            ),
        )
        .expect("valid fixture");
        let main: super::SharedNavigator = Arc::new(doc);
        let sources = super::SchemaSources::new(
            Arc::clone(&main),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            Some(String::from("schema.sch")),
        )
        .expect("sources");
        let root = sources.document_element().expect("root");
        assert_eq!(root.location(), Some("schema.sch"));
        let pi = root
            .children()
            .expect("children")
            .next()
            .expect("processing instruction child");

        let elem_expected = mem::size_of::<super::SchemaNodeRef<'_>>()
            + "item".len()
            + "p".len()
            + "urn:p".len()
            + ("k".len() + "val".len())
            + ("qk".len() + "urn:p".len() + "qval".len())
            + "urn:def".len()
            + ("urn:p".len() + "p".len());
        let too_small = budget_with_bytes(elem_expected - 1);
        assert!(sources.charge_node(root, &too_small).is_err());
        let exact = budget_with_bytes(elem_expected);
        sources
            .charge_node(root, &exact)
            .expect("exact element charge fits");
        assert!(
            exact.charge(1).is_err(),
            "exact element charge consumes all bytes"
        );

        let pi_expected = mem::size_of::<super::SchemaNodeRef<'_>>() + "targ".len() + "data".len();
        let pi_small = budget_with_bytes(pi_expected - 1);
        assert!(sources.charge_node(pi, &pi_small).is_err());
        let pi_exact = budget_with_bytes(pi_expected);
        sources
            .charge_node(pi, &pi_exact)
            .expect("exact PI charge fits");
        assert!(
            pi_exact.charge(1).is_err(),
            "exact PI charge consumes all bytes"
        );
    }

    #[test]
    fn write_fragment_charges_exact_namespace_bytes_and_propagates_nested_child_budget_errors() {
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<f xmlns:p='urn:p'/>"),
        )
        .expect("fixture");
        let sources = super::SchemaSources::new(
            Arc::new(doc),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("sources");
        let root = sources.document_element().expect("root");
        let ns_bytes = "p".len() + "urn:p".len();
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            ..StoppingSink::default()
        };
        sources
            .write_fragment_inner(root, &mut sink, &budget_with_bytes(ns_bytes - 1))
            .expect_err("ns_bytes - 1 must fail");
        let exact = budget_with_bytes(ns_bytes);
        assert!(
            sources
                .write_fragment_inner(root, &mut sink, &exact)
                .expect("exact ns_bytes succeeds")
                .is_none()
        );
        exact
            .charge(1)
            .expect_err("exact ns_bytes exhausted budget");

        let nested_doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<f><child><a/></child></f>"),
        )
        .expect("fixture");
        let nested_sources = super::SchemaSources::new(
            Arc::new(nested_doc),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("sources");
        let nested_root = nested_sources.document_element().expect("root");
        let child_cost = mem::size_of::<super::SchemaNodeRef<'_>>() + "child".len();
        let tight = budget_with_bytes(child_cost);
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            ..StoppingSink::default()
        };
        let err = nested_sources
            .write_fragment_inner(nested_root, &mut sink, &tight)
            .expect_err("nested child budget exhaustion must return Err");
        assert!(matches!(
            err,
            crate::schematron::CompilationError::ResourceLimit {
                resource: crate::schematron::CompilationResource::ExpansionBytes,
                ..
            }
        ));
    }

    #[test]
    fn document_size_enforces_exact_lower_bounds_for_comments_and_processing_instructions() {
        let with_comment = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/><!--x-->"),
        )
        .expect("comment doc");
        let comment_total = super::document_size(&with_comment, usize::MAX)
            .expect("serializes")
            .expect("fits");
        assert_eq!(
            super::document_size(&with_comment, comment_total).expect("exact comment bound"),
            Some(comment_total)
        );

        let with_pi = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<r/><?t?>"),
        )
        .expect("pi doc");
        let pi_total = super::document_size(&with_pi, usize::MAX)
            .expect("serializes")
            .expect("fits");
        assert_eq!(
            super::document_size(&with_pi, pi_total).expect("exact pi bound"),
            Some(pi_total)
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn document_size_short_circuits_oversized_events_before_serialization_validation() {
        use crate::dom::Document;

        // Comment "a--b" (len 4 -> lower_bound = 4 + 7 = 11): at limit 10, short-circuits to Ok(None)
        // instead of failing serialization on "--".
        let mut comment_doc = Document::new().expect("doc");
        let bad_comment = comment_doc
            .create_comment("a--b")
            .expect("comment")
            .into_handle();
        comment_doc
            .root_mut()
            .append_child(bad_comment)
            .expect("append");
        comment_doc.root_mut().append_element("r").expect("root");
        assert_eq!(
            super::document_size(&comment_doc, 10).expect("short-circuit"),
            None
        );
        super::document_size(&comment_doc, 11).expect_err("invalid comment at limit 11");

        // PI ("t", "a?>b") (len 1 + 4 -> lower_bound = 1 + 4 + 4 = 9): at limit 8, short-circuits.
        let mut pi_doc = Document::new().expect("doc");
        let bad_pi = pi_doc.create_pi("t", "a?>b").expect("pi").into_handle();
        pi_doc.root_mut().append_child(bad_pi).expect("append");
        pi_doc.root_mut().append_element("r").expect("root");
        assert_eq!(
            super::document_size(&pi_doc, 8).expect("short-circuit"),
            None
        );
        super::document_size(&pi_doc, 9).expect_err("invalid PI at limit 9");

        // Text "\0\0\0\0" (len 4 -> lower_bound = 4) inside <r>: <r> takes <= 3 bytes, so at limit 3
        // remaining <= 1 < 4 -> short-circuits to Ok(None) instead of failing on NUL.
        let mut text_doc = Document::new().expect("doc");
        let elem = text_doc
            .root_mut()
            .append_element("r")
            .expect("root")
            .into_handle();
        let bad_text = text_doc
            .create_text("\0\0\0\0")
            .expect("text")
            .into_handle();
        text_doc
            .edit_element(elem)
            .expect("edit")
            .append_child(bad_text)
            .expect("append");
        assert_eq!(
            super::document_size(&text_doc, 3).expect("short-circuit"),
            None
        );

        // StartElement <r k="\0"> (attr value len 1 -> lower_bound = 0 + 1 = 1):
        // At limit 0 -> Ok(None) (kills StartElement match_arm.never_matches);
        // At limit 1 -> Err (kills fold initial value 0usize -> 1!).
        let mut attr_doc = Document::new().expect("doc");
        attr_doc
            .root_mut()
            .append_element("r")
            .expect("root")
            .set_attribute("k", "\0")
            .expect("attr");
        assert_eq!(
            super::document_size(&attr_doc, 0).expect("short-circuit"),
            None
        );
        super::document_size(&attr_doc, 1).expect_err("invalid attr at limit 1");
    }

    type NamespaceEvent = (String, Vec<(Option<String>, String)>);

    #[derive(Default)]
    struct StoppingSink {
        fail_at: usize,
        seen: Vec<&'static str>,
        names: Vec<String>,
        xml_namespaces: usize,
        namespace_events: Vec<NamespaceEvent>,
    }

    #[test]
    fn expansion_admits_exactly_16_nested_references() {
        let parse = |xml: &str| -> super::SharedNavigator {
            Arc::new(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str(xml),
                )
                .expect("valid schema source"),
            )
        };
        for (levels, admitted, wrapped) in [
            (16, true, true),
            (17, false, true),
            (16, true, false),
            (17, false, false),
        ] {
            let loaded = (1..=levels)
                .map(|level| {
                    let body = if level == levels {
                        "<pattern><rule context='a'><assert test='b'>c</assert></rule></pattern>"
                            .to_string()
                    } else {
                        format!("<include href='{}.sch'/>", level + 1)
                    };
                    let xml = if wrapped {
                        format!("<schema>{body}</schema>")
                    } else {
                        body
                    };
                    (format!("{level}.sch"), parse(&xml))
                })
                .collect();
            let sources = super::SchemaSources::new(
                parse("<schema><include href='1.sch'/></schema>"),
                loaded,
                super::ExpansionBudget::default(),
                None,
            )
            .expect("bounded sources");
            match super::super::Schematron::compile_sources(sources) {
                Ok(_) => assert!(admitted, "{levels} nested references must be refused"),
                Err(error) => {
                    assert!(!admitted, "{levels} nested references must expand: {error}");
                    assert!(
                        matches!(
                            error,
                            super::CompilationError::ResourceLimit {
                                resource: super::CompilationResource::ReferenceDepth,
                                limit: 16,
                                ..
                            }
                        ),
                        "{error}"
                    );
                }
            }
        }
    }
    #[test]
    fn reference_enumeration_preserves_extends_role_order_and_exact_byte_charges() {
        let origin = "https://example.test/path/root.sch";
        let document = crate::dom::ReadOnlyDocument::parse(
                                    crate::stream::adapters::StringEventReader::from_str(
                                        "<extends href='container.sch'><include href='first.sch'><include href='ignored.sch'/></include><include href='second.sch'/></extends>"
                                    )
                                ).expect("valid source");
        let root = document.document_element().expect("root").as_node();
        let child_bytes = 2 * mem::size_of::<super::NodeRef<'_, crate::dom::ReadOnlyDocument>>();
        let reference_bytes = mem::size_of::<super::Reference>();
        let first_bytes = 2 * origin.len() + "first.sch".len();
        let expected = child_bytes
            + 2 * reference_bytes
            + 4 * origin.len()
            + "first.sch".len()
            + "second.sch".len();
        for allowance in [
            0,
            child_bytes,
            child_bytes + reference_bytes - 1,
            child_bytes + reference_bytes + first_bytes - 1,
            expected - 1,
            expected,
        ] {
            let budget = super::ExpansionBudget::default();
            budget
                .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve test allowance");
            let result = super::referenced_documents(
                root,
                Some(origin),
                Some(super::ReferenceKind::Extends),
                0,
                &budget,
            );
            if allowance == expected {
                let references = result.expect("exact allowance admits both references");
                assert_eq!(
                    references
                        .iter()
                        .map(|reference| reference.href.as_str())
                        .collect::<Vec<_>>(),
                    [
                        "https://example.test/path/first.sch",
                        "https://example.test/path/second.sch"
                    ]
                );
                assert!(references.iter().all(|reference| reference.depth == 0));
            } else {
                assert!(
                    matches!(
                        result,
                        Err(super::CompilationError::ResourceLimit {
                            resource: super::CompilationResource::ExpansionBytes,
                            ..
                        })
                    ),
                    "allowance {allowance}"
                );
            }
        }
    }

    #[test]
    fn source_indexing_excludes_qualified_attributes_and_returns_every_admission_error() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<schema xmlns:p='urn:p' test='literal' p:foreign='ignored'/>",
                ),
            )
            .expect("source"),
        );
        let required = 3 * mem::size_of::<
            super::NodeRef<'_, dyn crate::dom::Navigator + Send + Sync>,
        >() + "test".len()
            + "literal".len();
        for allowance in 0..=required {
            let budget = super::ExpansionBudget::default();
            budget
                .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve allowance");
            let result = super::SchemaSources::source(Arc::clone(&navigator), None, &budget);
            if allowance == required {
                let source = result.expect("exact source admission");
                let root = navigator.storage_document_element().expect("root");
                assert_eq!(source.attributes(root), [("test".into(), "literal".into())]);
            } else {
                assert!(
                    matches!(
                        result,
                        Err(super::CompilationError::ResourceLimit {
                            resource: super::CompilationResource::ExpansionBytes,
                            ..
                        })
                    ),
                    "allowance {allowance}"
                );
            }
        }
    }

    #[test]
    fn source_registration_charges_both_location_copies_and_preserves_the_main_origin() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<schema/>"),
            )
            .expect("source"),
        );
        let location = "https://example.test/loaded.sch";
        let origin = "https://example.test/main.sch";
        let required = 6 * mem::size_of::<
            super::NodeRef<'_, dyn crate::dom::Navigator + Send + Sync>,
        >() + 2 * location.len()
            + mem::size_of::<super::Source>();
        for allowance in [required - 1, required] {
            let budget = super::ExpansionBudget::default();
            budget
                .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve allowance");
            let result = super::SchemaSources::new(
                Arc::clone(&navigator),
                BTreeMap::from([(location.into(), Arc::clone(&navigator))]),
                budget,
                Some(origin.into()),
            );
            if allowance == required {
                let mut sources = result.expect("exact source registration");
                sources.budget = super::ExpansionBudget::default();
                assert_eq!(
                    sources
                        .document_element()
                        .expect("root")
                        .base_uri()
                        .expect("base"),
                    Some(origin.into())
                );
                assert_eq!(sources.locations.get(location), Some(&1));
            } else {
                assert!(matches!(
                    result,
                    Err(super::CompilationError::ResourceLimit {
                        resource: super::CompilationResource::ExpansionBytes,
                        ..
                    })
                ));
            }
        }
    }

    #[test]
    fn schema_node_identity_includes_its_source_table_and_its_slot_even_for_shared_navigators() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<schema/>"),
            )
            .expect("source"),
        );
        let first = super::SchemaSources::new(
            Arc::clone(&navigator),
            BTreeMap::from([("same.sch".into(), Arc::clone(&navigator))]),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("first sources");
        let second = super::SchemaSources::new(
            navigator,
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("second sources");
        let first_root = first.document_element().expect("root");
        let same_row_other_slot = super::SchemaNodeRef {
            source: 1,
            ..first_root
        };
        assert_ne!(first_root, same_row_other_slot);
        assert_ne!(first_root, second.document_element().expect("other root"));
        assert_eq!(first_root, first.resolve(first_root.retain()));
    }

    #[test]
    fn expanded_string_values_keep_nested_text_in_order_and_return_each_child_budget_failure() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<r>first<a>middle<b>inner</b>end</a>last</r>",
                ),
            )
            .expect("source"),
        );
        for work in 0..40 {
            let mut sources = super::SchemaSources::new(
                Arc::clone(&navigator),
                BTreeMap::new(),
                super::ExpansionBudget::default(),
                None,
            )
            .expect("sources");
            sources.budget = super::ExpansionBudget::with_work_allowance(work);
            let result = sources.document_element().expect("root").string_value();
            match result {
                Ok(text) => assert_eq!(text, "firstmiddleinnerendlast"),
                Err(error) => assert!(matches!(
                    error,
                    super::CompilationError::ResourceLimit {
                        resource: super::CompilationResource::ExpansionWork,
                        ..
                    }
                )),
            }
        }
    }
    #[test]
    fn extends_without_an_external_href_does_not_hide_nested_references() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><extends><include href='nested.sch'/></extends></schema>",
            ),
        )
        .expect("valid source");
        let references = super::referenced_documents(
            document.document_element().expect("schema root").as_node(),
            None,
            None,
            0,
            &super::ExpansionBudget::default(),
        )
        .expect("reference discovery succeeds");
        assert_eq!(
            references
                .iter()
                .map(|reference| reference.href.as_str())
                .collect::<Vec<_>>(),
            ["nested.sch"]
        );
    }

    #[test]
    fn included_foreign_schema_named_root_is_not_unwrapped() {
        let parse = |xml: &str| -> super::SharedNavigator {
            Arc::new(
                crate::dom::ReadOnlyDocument::parse(
                    crate::stream::adapters::StringEventReader::from_str(xml),
                )
                .expect("valid source"),
            )
        };
        let sources = super::SchemaSources::new(
            parse("<schema><include href='foreign.sch'/></schema>"),
            BTreeMap::from([(
                "foreign.sch".to_string(),
                parse("<f:schema xmlns:f='urn:foreign'><pattern/></f:schema>"),
            )]),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("bounded sources");
        let children = sources
            .document_element()
            .expect("root")
            .child_elements()
            .expect("expanded children")
            .collect::<Vec<_>>();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].local_name(), Some("schema"));
        assert_eq!(children[0].namespace_uri(), Some("urn:foreign"));
    }

    #[test]
    fn foreign_named_schema_reference_scan_charges_the_wrapper() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<f:schema xmlns:f='urn:foreign'><include href='child.sch'/></f:schema>",
            ),
        )
        .expect("valid XML");
        let root = document.document_element().expect("root").as_node();
        let expected = 2 * mem::size_of::<super::Reference>()
            + mem::size_of::<super::NodeRef<'_, crate::dom::ReadOnlyDocument>>()
            + "child.sch".len();
        let budget = super::ExpansionBudget::default();
        budget
            .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - expected + 1)
            .expect("reserve allowance");
        assert!(matches!(
            super::referenced_documents(root, None, None, 0, &budget),
            Err(super::CompilationError::ResourceLimit {
                resource: super::CompilationResource::ExpansionBytes,
                ..
            })
        ));
    }

    #[test]
    fn document_base_rewriting_has_exact_charges_and_returns_each_budget_error() {
        let base = "https://example.test/root/";
        let source = "prefix document('a') middle document('b') tail";
        let expected = source.len()
            + "prefix ".len()
            + " middle ".len()
            + " tail".len()
            + 2 * base.len()
            + 2
            + 12 * (base.len() + 1)
            + 64;
        for allowance in 0..=expected {
            let budget = super::ExpansionBudget::default();
            budget
                .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reserve allowance");
            let result = super::rewrite_document_bases(source, base, &budget);
            if allowance == expected {
                assert_eq!(
                    result.expect("exact allowance"),
                    "prefix document('https://example.test/root/a') middle document('https://example.test/root/b') tail"
                );
            } else {
                assert!(
                    matches!(
                        result,
                        Err(super::CompilationError::ResourceLimit {
                            resource: super::CompilationResource::ExpansionBytes,
                            ..
                        })
                    ),
                    "allowance {allowance}"
                );
            }
        }
    }

    #[test]
    #[expect(
        clippy::err_expect,
        reason = "the successful child iterator does not implement Debug"
    )]
    fn unresolved_include_retains_its_specific_diagnostic() {
        let main: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<schema><include href='missing.sch'/></schema>",
                ),
            )
            .expect("valid source"),
        );
        let sources = super::SchemaSources::new(
            main,
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source indexing");
        let error = sources
            .document_element()
            .expect("root")
            .child_elements()
            .err()
            .expect("unresolved include");
        assert!(
            error
                .to_string()
                .contains("unresolved Schematron reference"),
            "{error}"
        );
    }
    impl StoppingSink {
        fn record(&mut self, event: &'static str) -> crate::Result<()> {
            self.seen.push(event);
            if self.seen.len() - 1 == self.fail_at {
                Err(Error::well_formedness(Position::START).with_context(event))
            } else {
                Ok(())
            }
        }
    }

    impl Sink for StoppingSink {
        type Error = Error;

        fn start_document(&mut self, _: Option<&Declaration>) -> crate::Result<()> {
            self.record("start_document")
        }

        fn doctype(&mut self, _: &str, _: Option<&str>, _: Option<&str>) -> crate::Result<()> {
            self.record("doctype")
        }

        fn start_element(
            &mut self,
            _: Option<&str>,
            local: &str,
            _: &[SinkAttr<'_>],
            namespaces: &[SinkNs<'_>],
        ) -> crate::Result<()> {
            self.names.push(local.to_string());
            self.namespace_events.push((
                local.to_string(),
                namespaces
                    .iter()
                    .map(|namespace| {
                        (
                            namespace.prefix.map(ToString::to_string),
                            namespace.uri.to_string(),
                        )
                    })
                    .collect(),
            ));
            self.xml_namespaces += namespaces
                .iter()
                .filter(|namespace| namespace.prefix == Some("xml"))
                .count();
            self.record("open")
        }

        fn end_element(&mut self, _: Option<&str>, _: &str) -> crate::Result<()> {
            self.record("close")
        }

        fn text(&mut self, _: &str) -> crate::Result<()> {
            self.record("text")
        }

        fn cdata(&mut self, _: &str) -> crate::Result<()> {
            self.record("cdata")
        }

        fn comment(&mut self, _: &str) -> crate::Result<()> {
            self.record("comment")
        }

        fn processing_instruction(&mut self, _: &str, _: &str) -> crate::Result<()> {
            self.record("pi")
        }

        fn end_document(&mut self) -> crate::Result<()> {
            self.record("end_document")
        }
    }

    #[test]
    fn dec10_late_fragment_sink_receives_explicit_default_namespace_resets() {
        let navigator: super::SharedNavigator = Arc::new(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<f><plain/><same xmlns='urn:outer'/><p:child xmlns:p='urn:p'/></f>",
                ),
            )
            .expect("fragment source"),
        );
        let sources = super::SchemaSources::new(
            navigator,
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source registration");
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            ..StoppingSink::default()
        };
        sources
            .write_fragment(sources.document_element().expect("fragment"), &mut sink)
            .expect("fragment events");
        assert_eq!(
            sink.namespace_events
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["sch-frag", "plain", "same", "child"]
        );
        assert_eq!(
            sink.namespace_events[1]
                .1
                .iter()
                .filter(|(prefix, _)| prefix.is_none())
                .collect::<Vec<_>>(),
            [&(None, String::new())]
        );
        assert!(
            sink.namespace_events[3]
                .1
                .contains(&(Some("p".into()), "urn:p".into()))
        );
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn dec10_late_fragment_sink_does_not_reset_default_namespace_for_an_unbound_prefix() {
        let mut document =
            crate::dom::Document::parse_str_internal("<f/>").expect("fragment source");
        let root = document.document_element_handle().expect("root").as_node();
        let child = document
            .create_element_ns_handle(None::<&str>, Some("unbound"), "child")
            .expect("detached prefixed name");
        document.append_child(root, child);
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source registration");
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            ..StoppingSink::default()
        };
        sources
            .write_fragment(sources.document_element().expect("fragment"), &mut sink)
            .expect("the sink, not the fragment traversal, validates unbound names");
        assert_eq!(sink.names, ["sch-frag", "child"]);
        assert!(
            sink.namespace_events[1]
                .1
                .iter()
                .all(|(prefix, _)| prefix.is_some()),
            "{:?}",
            sink.namespace_events
        );
    }

    #[test]
    fn fragment_copy_stops_at_each_sink_failure_and_preserves_its_diagnostic() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><let><entry>text<!--note--><?keep data?></entry></let></schema>",
            ),
        )
        .expect("valid fragment source");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("bounded source");
        let content = sources
            .document_element()
            .expect("schema")
            .child_elements()
            .expect("schema content")
            .next()
            .expect("let");
        let expected = ["open", "open", "text", "comment", "pi", "close", "close"];
        let mut successful = StoppingSink {
            fail_at: usize::MAX,
            seen: Vec::new(),
            ..StoppingSink::default()
        };
        sources
            .write_fragment(content, &mut successful)
            .expect("complete copy");
        assert_eq!(successful.seen, expected);
        for (fail_at, event) in expected.iter().enumerate() {
            let mut sink = StoppingSink {
                fail_at,
                seen: Vec::new(),
                ..StoppingSink::default()
            };
            let error = sources
                .write_fragment(content, &mut sink)
                .expect_err("sink failure must propagate");
            let expected_error = Error::well_formedness(Position::START).with_context(*event);
            assert_eq!(error.to_string(), expected_error.to_string());
            assert_eq!(sink.seen, expected[..=fail_at]);
        }
    }

    #[test]
    #[cfg(feature = "readwrite-dom")]
    fn fragment_copy_reports_a_namespace_repair_failure_after_the_wrapper() {
        use alloc::format;
        use alloc::string::String;
        use core::fmt::Write as _;

        let mut declarations = String::new();
        for index in 0..64 {
            write!(declarations, " xmlns:ns{index}='urn:{index}'").expect("string write");
        }
        let mut document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                &format!("<schema><let><entry{declarations}/></let></schema>"),
            ))
            .expect("valid fragment source");
        let entry = document
            .document_element()
            .and_then(|schema| schema.as_node().first_child())
            .and_then(crate::dom::NodeRef::first_child)
            .and_then(crate::dom::NodeRef::as_element)
            .expect("entry")
            .handle();
        let _ = document
            .edit_element(entry)
            .expect("editable entry")
            .set_attribute_ns(Some("urn:x"), None, "a", "v")
            .expect("namespaced attribute");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("bounded source");
        let content = sources
            .document_element()
            .expect("schema")
            .child_elements()
            .expect("schema content")
            .next()
            .expect("let");
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            seen: Vec::new(),
            ..StoppingSink::default()
        };
        let error = sources
            .write_fragment(content, &mut sink)
            .expect_err("no generated prefix is free");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(sink.seen, ["open"]);
    }

    #[test]
    fn fragment_copy_preserves_sibling_order_and_omits_xml_namespace_declarations() {
        let document = crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<schema><let><first xmlns:xml='http://www.w3.org/XML/1998/namespace' xml:lang='en'/><second/></let></schema>"
        )).expect("valid source");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source indexing succeeds");
        let content = sources
            .document_element()
            .expect("schema root")
            .child_elements()
            .expect("schema children")
            .next()
            .expect("let body");
        let mut sink = StoppingSink {
            fail_at: usize::MAX,
            ..StoppingSink::default()
        };
        sources
            .write_fragment(content, &mut sink)
            .expect("fragment copy succeeds");
        assert_eq!(sink.names, ["sch-frag", "first", "second"]);
        assert_eq!(sink.xml_namespaces, 0);
    }

    #[test]
    fn fragment_attribute_rewriting_returns_small_expansion_budget_failures() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><let><a test=\"document('child.xml')\"/></let></schema>",
            ),
        )
        .expect("valid source");
        let sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source indexing succeeds");
        let content = sources
            .document_element()
            .expect("schema root")
            .child_elements()
            .expect("schema children")
            .next()
            .expect("let body");
        let mut admitted = false;
        for allowance in 0..=256 {
            let budget = super::ExpansionBudget::default();
            budget
                .charge(super::super::expansion_budget::MAX_EXPANSION_BYTES - allowance)
                .expect("reduced allowance fits the default budget");
            let mut sink = StoppingSink {
                fail_at: usize::MAX,
                ..StoppingSink::default()
            };
            match sources.write_fragment_with_budget(content, &mut sink, &budget) {
                Ok(()) => {
                    admitted = true;
                    assert_eq!(sink.names, ["sch-frag", "a"]);
                }
                Err(error) => assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit),
            }
        }
        assert!(admitted);
    }

    #[test]
    fn source_text_views_ignore_markup_and_keep_non_element_values() {
        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><title>A<!-- ignored --><?pi data?><b>B</b><![CDATA[C]]></title></schema>",
            ),
        )
        .expect("valid source");
        let sources = Arc::new(
            super::SchemaSources::new(
                Arc::new(document),
                BTreeMap::new(),
                super::ExpansionBudget::default(),
                None,
            )
            .expect("bounded source"),
        );
        let title = sources
            .document_element()
            .expect("root")
            .child_elements()
            .expect("children")
            .next()
            .expect("title");
        assert_eq!(title.string_value().expect("title text"), "ABC");
        assert!(format!("{title:?}").contains("kind: Element"));
        let text = title.children().expect("content").next().expect("text");
        assert_eq!(text.string_value().expect("text value"), "A");
        let fragment = sources.fragment(title).expect("bounded fragment");
        assert!(format!("{fragment:?}").contains("FragmentDocument"));
    }

    fn rewrite_document_bases(source: &str, base: &str) -> String {
        super::rewrite_document_bases(source, base, &super::ExpansionBudget::default())
            .expect("bounded test fixture")
    }

    #[test]
    fn bases_preserve_absolute_locations_and_rewrite_each_call() {
        assert_eq!(join_base("dir/", "/a"), "/a");
        assert_eq!(join_base("dir/", "https://host/a"), "https://host/a");
        assert_eq!(
            rewrite_document_bases("document('a')/document('b')", "dir/"),
            "document('dir/a')/document('dir/b')"
        );
        assert_eq!(
            rewrite_document_bases("document(\"a\")", ""),
            "document(\"a\")"
        );
    }

    #[test]
    fn rebased_document_literals_preserve_both_quote_kinds() {
        use super::next_document_call;
        for (source, base, expected) in [
            ("document(\"a'b.xml\")", "dir/", "dir/a'b.xml"),
            ("document('a.xml')", "dir's/", "dir's/a.xml"),
            ("document('a\"b.xml')", "dir's/", "dir's/a\"b.xml"),
        ] {
            let rewritten = rewrite_document_bases(source, base);
            assert_eq!(
                next_document_call(&rewritten, 0).map(|(_, _, uri)| uri),
                Some(expected.into())
            );
        }
        assert_eq!(
            rewrite_document_bases(r#""document('ghost')""#, "dir/"),
            r#""document('ghost')""#
        );
    }

    #[test]
    fn fragment_charges_plan_propagates_child_expansion_resource_limits() {
        use crate::dom::NavigatorExt as _;

        let document = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str(
                "<schema><let><a/></let></schema>",
            ),
        )
        .expect("valid source");
        let mut sources = super::SchemaSources::new(
            Arc::new(document),
            BTreeMap::new(),
            super::ExpansionBudget::default(),
            None,
        )
        .expect("source indexing succeeds");
        sources.budget = super::ExpansionBudget::with_work_allowance(0);
        let let_node = sources.sources[0]
            .navigator
            .document_element()
            .expect("schema root")
            .as_node()
            .first_child()
            .expect("let body");
        let content = super::SchemaNodeRef {
            sources: &sources,
            source: 0,
            node: let_node,
        };
        let error = sources
            .fragment_charges_plan(content, |_| Ok(()))
            .expect_err("exhausted expansion work budget must fail fragment charging");
        assert!(matches!(
            error,
            super::CompilationError::ResourceLimit { .. }
        ));
    }
}
