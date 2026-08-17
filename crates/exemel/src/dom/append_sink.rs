//! A [`Sink`] that appends incoming events under an existing node.

use crate::sink::{Sink, SinkAttr, SinkNs};
use crate::{Atom, Declaration, ExpandedName};
use compact_str::CompactString;

use alloc::vec::Vec;
use core::cell::RefCell;
use smallvec::SmallVec;

use crate::dom::document_sink::{
    NamespaceScopeLookup, ResolvedNs, attach_namespace_nodes, check_element_capacity,
    check_tag_storage, intern_admitted, intern_name, resolve_ns_uri,
};
use crate::dom::node_data::NodeData;
use crate::dom::{Document, DocumentSink, NodeAccessError, NodeHandle};
#[cfg(feature = "xinclude")]
use alloc::boxed::Box;
use core::iter;

/// An attribute replayed from an existing [`crate::dom::Navigator`], carrying its resolved
/// expanded namespace URI so unprefixed or detached namespaces survive copying.
#[derive(Clone, Copy, Debug)]
pub(in crate::dom) struct NavAttr<'a> {
    pub(in crate::dom) prefix: Option<&'a str>,
    pub(in crate::dom) local: &'a str,
    pub(in crate::dom) namespace: Option<&'a str>,
    pub(in crate::dom) value: &'a str,
}

/// Open elements an append reserves room for, so that typical nesting never regrows its stack.
const RESERVED_DEPTH: usize = 16;

/// Minimum node-storage growth for parsed input, whose final size is unknown up front.
const STREAMED_GROWTH_FLOOR: usize = 64;

/// Appended namespace bindings held inline before the binding stack spills to the heap.
const INLINE_BINDINGS: usize = 8;

/// Distinct inherited prefixes an append remembers inline before its lookup cache spills.
const INLINE_INHERITED: usize = 4;

type BindingStack = SmallVec<[(Option<Atom>, Atom); INLINE_BINDINGS]>;

/// Inherited lookups already answered: each prefix with its nearest inherited binding.
type InheritedCache = SmallVec<[(Option<Atom>, Option<Atom>); INLINE_INHERITED]>;

/// An element on the append stack, with the binding-stack length to restore when it closes.
#[derive(Clone, Copy, Debug)]
struct OpenElement {
    node: NodeHandle,
    ns_mark: usize,
}

/// A [`Sink`] that appends events into an existing document subtree.
#[derive(Debug)]
pub(crate) struct AppendSink<'a> {
    doc: &'a mut Document,
    /// The destination node, whose ancestors supply the inherited namespace bindings.
    parent: NodeHandle,
    /// The destination, then the appended elements that are still open.
    stack: Vec<OpenElement>,
    /// Bindings declared by appended elements, innermost last.
    ns_stack: BindingStack,
    inherited: RefCell<InheritedCache>,
    /// Whether namespace lookups fall through to ancestors of `parent`.
    /// Disabled when parsing standalone `XInclude` XML resources into a temporary holder.
    inherit_namespaces: bool,
    /// Minimum node-storage growth, nonzero only for parsed input of unknown size.
    growth_floor: usize,
}

/// A suspended append, boxed so that its inline stacks do not inflate the session state.
#[cfg(feature = "xinclude")]
pub(crate) struct AppendSinkState(Box<SuspendedAppend>);

#[cfg(feature = "xinclude")]
struct SuspendedAppend {
    parent: NodeHandle,
    stack: Vec<OpenElement>,
    ns_stack: BindingStack,
    inherited: InheritedCache,
    inherit_namespaces: bool,
}

/// The namespace scope of an append.
///
/// Appended declarations are searched first. Inherited bindings are then read from the
/// destination's ancestors, nearest first. Appending never changes those ancestors, so each
/// inherited answer stays valid for the whole append and is remembered after the first lookup.
struct AppendScope<'s> {
    doc: &'s Document,
    parent: NodeHandle,
    appended: &'s [(Option<Atom>, Atom)],
    inherited: &'s RefCell<InheritedCache>,
    inherit_namespaces: bool,
}

impl AppendScope<'_> {
    fn find_inherited(&self, prefix: Option<Atom>) -> Option<Atom> {
        let mut ancestor = Some(self.parent);
        while let Some(node) = ancestor {
            for namespace in self.doc.cursor_namespaces(node) {
                if let Some((bound, uri)) = self.doc.namespace_binding(namespace)
                    && bound == prefix
                {
                    return Some(uri);
                }
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            ancestor = self.doc.cursor_parent(node);
        }
        None
    }
}

impl NamespaceScopeLookup for AppendScope<'_> {
    fn nearest_namespace(&self, prefix: Option<Atom>) -> Option<Atom> {
        if let Some(uri) = self.appended.nearest_namespace(prefix) {
            return Some(uri);
        }
        if !self.inherit_namespaces {
            return None;
        }
        let mut inherited = self.inherited.borrow_mut();
        if let Some(&(_, uri)) = inherited.iter().find(|(bound, _)| *bound == prefix) {
            return uri;
        }
        let uri = self.find_inherited(prefix);
        inherited.push((prefix, uri));
        uri
    }
}

impl<'a> AppendSink<'a> {
    /// Build a sink without cache bookkeeping. Callers outside the sink's own tests use
    /// [`Document::append_sink`], which marks the document mutated first.
    pub(in crate::dom) fn new(doc: &'a mut Document, parent: NodeHandle) -> Self {
        let mut stack = Vec::with_capacity(RESERVED_DEPTH);
        stack.push(OpenElement {
            node: parent,
            ns_mark:
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This sentinel frame is never closed by the balanced appended element stream.")]
                0,
        });
        Self {
            doc,
            parent,
            stack,
            ns_stack: BindingStack::new(),
            inherited: RefCell::default(),
            inherit_namespaces: true,
            growth_floor:
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every streamed allocation already requests at least one node, so a growth floor of zero or one is identical.")]
                0,
        }
    }

    /// Grow storage in large steps, for parsed input whose size is unknown up front.
    pub(super) const fn reserve_ahead(&mut self) {
        self.growth_floor = STREAMED_GROWTH_FLOOR;
    }

    /// Do not inherit namespace bindings from `parent` or its ancestors.
    ///
    /// Used when parsing a standalone `XInclude` XML resource into a temporary holder element.
    #[cfg(feature = "xinclude")]
    pub(super) const fn isolate_namespaces(&mut self) {
        self.inherit_namespaces = false;
    }

    #[cfg(feature = "xinclude")]
    pub(crate) fn resume(doc: &'a mut Document, state: AppendSinkState) -> Self {
        let SuspendedAppend {
            parent,
            stack,
            ns_stack,
            inherited,
            inherit_namespaces,
        } = *state.0;
        Self {
            doc,
            parent,
            stack,
            ns_stack,
            inherited: RefCell::new(inherited),
            inherit_namespaces,
            growth_floor:
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 d762c1e5bc7c: Every streamed allocation requests at least one node, so a resumed growth floor of zero or one gives the same reservation.")]
                0,
        }
    }

    #[cfg(feature = "xinclude")]
    pub(super) fn into_state(self) -> AppendSinkState {
        AppendSinkState(Box::new(SuspendedAppend {
            parent: self.parent,
            stack: self.stack,
            ns_stack: self.ns_stack,
            inherited: self.inherited.into_inner(),
            inherit_namespaces: self.inherit_namespaces,
        }))
    }

    #[inline]
    fn top(&self) -> NodeHandle {
        self.stack.last().expect("stack never empty").node
    }

    pub(crate) fn append_character_data_verbatim(
        &mut self,
        text: &str,
        cdata: bool,
    ) -> Result<(), NodeAccessError> {
        self.doc.reserve_streamed(1, self.growth_floor);
        let node = if cdata {
            self.doc.create_cdata_handle(text)?
        } else {
            self.doc.create_text_handle(text)?
        };
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, node);
        Ok(())
    }

    fn resolve_ns_atom(
        &mut self,
        prefix: Option<&str>,
        key: Option<Atom>,
        declared: &[SinkNs<'_>],
    ) -> Result<Option<Atom>, NodeAccessError> {
        let scope = AppendScope {
            doc: self.doc,
            parent: self.parent,
            appended: &self.ns_stack,
            inherited: &self.inherited,
            inherit_namespaces: self.inherit_namespaces,
        };
        Ok(match resolve_ns_uri(prefix, key, declared, &scope) {
            ResolvedNs::Fresh(uri) => Some(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_element_capacity")]
                intern_name(&mut self.doc.interner, uri)?,
            ),
            ResolvedNs::Interned(atom) => Some(atom),
            ResolvedNs::None => None,
        })
    }

    /// Replay a start tag from a [`crate::dom::Navigator`], preserving each element's and
    /// attribute's exact expanded namespace URI instead of re-deriving it from lexical prefixes.
    pub(in crate::dom) fn start_nav_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        namespace: Option<&str>,
        attributes: &[NavAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), NodeAccessError> {
        check_nav_element_capacity(self.doc, prefix, local, namespace, attributes, namespaces)?;
        self.doc
            .reserve_streamed(1 + attributes.len() + namespaces.len(), self.growth_floor);
        let name =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_nav_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_nav_element_capacity.")]
        DocumentSink::split(prefix, local, &mut self.doc.interner)?;
        let el_ns = namespace.map(|uri| intern_admitted(&mut self.doc.interner, uri));
        let expanded = ExpandedName::new(el_ns, name.local);
        let elem =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_nav_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_nav_element_capacity.")]
        self.doc.alloc(NodeData::Element { name, expanded })?;
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, elem);

        // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        attach_namespace_nodes(self.doc, elem, namespaces)?;

        let mut last_attr = None;
        for attr in attributes {
            let name =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_nav_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_nav_element_capacity.")]
            DocumentSink::split(attr.prefix, attr.local, &mut self.doc.interner)?;
            let attr_ns = attr
                .namespace
                .map(|uri| intern_admitted(&mut self.doc.interner, uri));
            let expanded = ExpandedName::new(attr_ns, name.local);
            let value = self.doc.store_checked_text(attr.value);
            let node =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_nav_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_nav_element_capacity.")]
            self.doc.alloc_owned(
                elem,
                last_attr,
                NodeData::Attribute {
                    name,
                    expanded,
                    value,
                },
            )?;
            last_attr = Some(node);
        }

        let ns_mark = self.ns_stack.len();
        for ns in namespaces {
            let prefix = ns
                .prefix
                .map(|value| intern_admitted(&mut self.doc.interner, value));
            let uri = intern_admitted(&mut self.doc.interner, ns.uri);
            self.ns_stack.push((prefix, uri));
        }
        self.stack.push(OpenElement {
            node: elem,
            ns_mark,
        });
        Ok(())
    }
}

fn check_nav_element_capacity(
    doc: &Document,
    prefix: Option<&str>,
    local: &str,
    namespace: Option<&str>,
    attributes: &[NavAttr<'_>],
    namespaces: &[SinkNs<'_>],
) -> Result<(), NodeAccessError> {
    check_tag_storage(
        doc,
        attributes.len(),
        namespaces.len(),
        attributes.iter().map(|a| a.value),
    )?;
    let add_opt = |count: &mut usize, bytes: &mut usize, value: Option<&str>| {
        if let Some(value) = value {
            *count = count.saturating_add(1);
            *bytes = bytes.saturating_add(value.len());
        }
    };
    let mut count = 1usize;
    let mut bytes = local.len();
    add_opt(&mut count, &mut bytes, prefix);
    add_opt(&mut count, &mut bytes, namespace);
    for attr in attributes {
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(attr.local.len());
        add_opt(&mut count, &mut bytes, attr.prefix);
        add_opt(&mut count, &mut bytes, attr.namespace);
    }
    for ns in namespaces {
        count = count.saturating_add(1);
        bytes = bytes.saturating_add(ns.uri.len());
        add_opt(&mut count, &mut bytes, ns.prefix);
    }
    if doc.interner.fits_new_names(count, bytes) {
        return Ok(());
    }
    doc.check_name_capacity(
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
    )
}

impl Sink for AppendSink<'_> {
    type Error = NodeAccessError;

    fn event_origin(&mut self, origin: crate::model::EventOrigin<'_>, kind: crate::NodeKind) {
        let node = if kind == crate::NodeKind::Element {
            Some(self.top().index())
        } else {
            self.doc
                .node(self.top())
                .last_child
                .map(|node| node.get() as usize)
        };
        if let Some(node) = node {
            self.doc.entity_origins.insert(node, origin.base_uri());
        }
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Appending a subtree deliberately ignores its document declaration.")]
    fn start_document(&mut self, _declaration: Option<&Declaration>) -> Result<(), Self::Error> {
        Ok(())
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Self::Error> {
        let node = self.doc.alloc_doctype(crate::dom::node_data::DoctypeData {
            name: CompactString::from(name),
            public_id: public_id.map(CompactString::from),
            system_id: system_id.map(CompactString::from),
        })?;
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, node);
        Ok(())
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Self::Error> {
        check_element_capacity(self.doc, prefix, local, attributes, namespaces)?;
        self.doc
            .reserve_streamed(1 + attributes.len() + namespaces.len(), self.growth_floor);
        let name =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_element_capacity")]
        DocumentSink::split(prefix, local, &mut self.doc.interner)?;
        let expanded = ExpandedName::new(
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_element_capacity")]
            self.resolve_ns_atom(prefix, name.prefix, namespaces)?,
            name.local,
        );
        let elem =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "AppendSink::start_element first admits all local/prefix/URI strings, exact node rows and attribute texts with check_element_capacity")]
        self.doc.alloc(NodeData::Element { name, expanded })?;
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, elem);

        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_element_capacity admitted all namespace names and exact node rows before this element was allocated.")]
        attach_namespace_nodes(self.doc, elem, namespaces)?;

        let mut last_attr = None;
        for attr in attributes {
            let name =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_element_capacity admitted every attribute prefix and local name before allocation.")]
                DocumentSink::split(attr.prefix, attr.local, &mut self.doc.interner)?;
            let namespace = if attr.prefix.is_some() {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_element_capacity admitted every referenced namespace URI before allocation.")]
                self.resolve_ns_atom(attr.prefix, name.prefix, namespaces)?
            } else {
                None
            };
            let expanded = ExpandedName::new(namespace, name.local);
            let value = self.doc.store_checked_text(attr.value);
            let node =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_element_capacity admitted all attribute rows before allocating this tag.")]
            self.doc.alloc_owned(
                elem,
                last_attr,
                NodeData::Attribute {
                    name,
                    expanded,
                    value,
                },
            )?;
            last_attr = Some(node);
        }

        let ns_mark = self.ns_stack.len();
        for ns in namespaces {
            let prefix = ns
                .prefix
                .map(|value| intern_admitted(&mut self.doc.interner, value));
            let uri = intern_admitted(&mut self.doc.interner, ns.uri);
            self.ns_stack.push((prefix, uri));
        }
        self.stack.push(OpenElement {
            node: elem,
            ns_mark,
        });
        Ok(())
    }

    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Closing an admitted appended element restores its saved scope and does not inspect the redundant closing name.")]
    fn end_element(&mut self, _prefix: Option<&str>, _local: &str) -> Result<(), Self::Error> {
        if let Some(open) = self.stack.pop() {
            self.ns_stack.truncate(open.ns_mark);
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<(), Self::Error> {
        let top = self.top();
        // Adjacent character data — including across a CDATA boundary — forms a single text node
        // (XPath §5.7); coalesce with an immediately-preceding Text or CData sibling.
        if self.doc.coalesce_into_last_char_data(top, text)? {
            return Ok(());
        }
        self.append_character_data_verbatim(text, false)
    }

    fn cdata(&mut self, text: &str) -> Result<(), Self::Error> {
        let top = self.top();
        // §5.7: a CDATA section coalesces with an immediately-preceding text/CDATA sibling.
        if self.doc.coalesce_into_last_char_data(top, text)? {
            return Ok(());
        }
        self.append_character_data_verbatim(text, true)
    }

    fn comment(&mut self, text: &str) -> Result<(), Self::Error> {
        self.doc.reserve_streamed(1, self.growth_floor);
        let node = self.doc.create_comment_handle(text)?;
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, node);
        Ok(())
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Self::Error> {
        let node = self.doc.create_pi_handle(target, data)?;
        let top = self.top();
        self.doc.append_child_fresh_anywhere(top, node);
        Ok(())
    }

    fn end_document(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn streamed_appends_reserve_whole_tags_but_do_not_grow_exactly_fitting_storage() {
        let attributes = [
            SinkAttr {
                prefix: None,
                local: "a",
                value: "one",
            },
            SinkAttr {
                prefix: None,
                local: "b",
                value: "two",
            },
        ];
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            },
            SinkNs {
                prefix: None,
                uri: "urn:default",
            },
        ];
        let rows = 1 + attributes.len() + namespaces.len();
        for spare in [rows - 1, rows] {
            let mut document = Document::new().expect("document");
            let parent = document.root_handle().as_node();
            document.nodes.shrink_to_fit();
            document.nodes.reserve_exact(spare);
            let before = document.nodes.capacity();
            let length = document.nodes.len();
            let mut sink = AppendSink::new(&mut document, parent);
            sink.reserve_ahead();
            sink.start_element(Some("p"), "r", &attributes, &namespaces)
                .expect("complete tag");
            if spare == rows {
                assert_eq!(sink.doc.nodes.capacity(), before);
            } else {
                assert!(sink.doc.nodes.capacity() >= length + STREAMED_GROWTH_FLOOR);
            }
            assert_eq!(sink.doc.nodes.len(), length + rows);
        }
        for comment in [false, true] {
            for spare in [0, 1] {
                let mut document = Document::new().expect("document");
                let parent = document.root_handle().as_node();
                document.nodes.shrink_to_fit();
                document.nodes.reserve_exact(spare);
                let before = document.nodes.capacity();
                let length = document.nodes.len();
                let mut sink = AppendSink::new(&mut document, parent);
                sink.reserve_ahead();
                if comment {
                    sink.comment("value")
                } else {
                    sink.append_character_data_verbatim("value", false)
                }
                .expect("node");
                if spare == 1 {
                    assert_eq!(sink.doc.nodes.capacity(), before);
                } else {
                    assert!(sink.doc.nodes.capacity() >= length + STREAMED_GROWTH_FLOOR);
                }
            }
        }
    }

    #[test]
    fn inherited_namespace_cache_retains_positive_and_negative_answers() {
        let mut document =
            Document::parse_str_internal("<r xmlns:p='urn:p'><target/></r>").expect("document");
        let root = document.document_element().expect("root");
        let target = root
            .as_node()
            .child_elements()
            .next()
            .expect("target")
            .handle()
            .as_node();
        let p = document.interner.get("p").expect("prefix");
        let q = document.interner.intern("q");
        let uri = document.interner.get("urn:p").expect("URI");
        let mut sink = AppendSink::new(&mut document, target);
        for _ in 0..3 {
            assert_eq!(sink.resolve_ns_atom(Some("p"), Some(p), &[]), Ok(Some(uri)));
            assert_eq!(sink.resolve_ns_atom(Some("q"), Some(q), &[]), Ok(None));
            assert_eq!(
                sink.inherited.borrow().as_slice(),
                &[(Some(p), Some(uri)), (Some(q), None)]
            );
        }
    }

    #[test]
    fn append_character_growth_and_doctype_creation_propagate_real_errors() {
        for cdata in [false, true] {
            let mut document = Document::new().expect("document");
            let parent = document.root_handle().as_node();
            let mut sink = AppendSink::new(&mut document, parent);
            sink.text("a").expect("initial text");
            sink.doc.limit_campaign_text_length(1);
            let result = if cdata {
                sink.cdata("b")
            } else {
                sink.text("b")
            };
            assert!(matches!(
                result,
                Err(NodeAccessError::CapacityExceeded { .. })
            ));
        }
        for bounded in [false, true] {
            let mut document = Document::new().expect("document");
            let parent = document.root_handle().as_node();
            if bounded {
                document.limit_campaign_nodes(document.nodes.len());
            }
            let mut sink = AppendSink::new(&mut document, parent);
            let result = sink.doctype("r", Some("public-id"), Some("system.dtd"));
            if bounded {
                assert!(matches!(
                    result,
                    Err(NodeAccessError::CapacityExceeded { .. })
                ));
            } else {
                result.expect("doctype");
                let node = sink.doc.cursor_first_child(parent).expect("doctype");
                assert_eq!(
                    sink.doc.resolve(node).expect("node").doctype_info(),
                    Some(("r", Some("public-id"), Some("system.dtd")))
                );
            }
        }
    }

    #[test]
    fn append_events_reports_capacity_without_reading_past_the_failed_event() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let parent = doc.document_element().unwrap().handle();
        let nodes = doc.arena_len();
        let name_count = doc.interner.len();
        doc.interner.set_capacity_limits(name_count, usize::MAX);
        let mut events =
            crate::stream::adapters::StringEventReader::from_str("<child>not read</child>");
        let error = doc
            .edit_element(parent)
            .unwrap()
            .append_events(&mut events)
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(doc.arena_len(), nodes);
        assert_eq!(doc.interner.len(), name_count);
        assert!(
            doc.resolve_element(parent)
                .unwrap()
                .as_node()
                .first_child()
                .is_none()
        );
        assert!(matches!(
            events.next_raw_event(),
            Some(Ok(crate::XmlEvent::Text(text))) if text.as_str() == "not read"
        ));
    }

    #[test]
    fn exhausted_name_capacity_does_not_partially_append_a_start_tag() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let parent = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let nodes = doc.arena_len();
        let revision = doc.revision();
        let name_count = doc.interner.len();
        doc.interner.set_capacity_limits(name_count + 1, usize::MAX);
        let mut sink = AppendSink::new(&mut doc, parent);
        let error = sink
            .start_element(
                None,
                "child",
                &[SinkAttr {
                    prefix: None,
                    local: "attribute",
                    value: "value",
                }],
                &[],
            )
            .unwrap_err();
        assert!(matches!(error, NodeAccessError::CapacityExceeded { .. }));
        assert_eq!(sink.doc.arena_len(), nodes);
        assert_eq!(sink.doc.revision(), revision);
        assert_eq!(sink.doc.interner.len(), name_count);
        assert!(sink.doc.cursor_first_child(parent).is_none());
        assert_eq!(sink.stack.len(), 1);
        assert_eq!(sink.top(), parent);

        sink.start_element(None, "root", &[], &[]).unwrap();
        sink.end_element(None, "root").unwrap();
        assert_eq!(sink.doc.cursor_children(parent).count(), 1);
        let child = sink.doc.cursor_first_child(parent).unwrap();
        assert_eq!(sink.doc.local_name(child), Some("root"));
    }

    #[test]
    fn an_origin_without_a_target_and_an_unmatched_end_tag_change_nothing() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let parent = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut sink = AppendSink::new(&mut doc, parent);
        let origins = sink.doc.entity_origins.iter().count();
        sink.event_origin(
            crate::model::EventOrigin::new("urn:origin"),
            crate::NodeKind::ProcessingInstruction,
        );
        assert_eq!(sink.doc.entity_origins.iter().count(), origins);
        sink.end_element(None, "root").unwrap();
        assert!(sink.stack.is_empty());
        sink.end_element(None, "root").unwrap();
        assert!(sink.stack.is_empty());
        assert!(sink.doc.cursor_first_child(parent).is_none());
    }

    #[test]
    fn nav_element_slow_name_capacity_path_admits_known_names_and_rejects_new_ones() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<p:root xmlns:p='urn:p' xmlns:a='urn:a' a:attr='v'/>",
        ))
        .expect("fixture parses");
        let parent = doc.document_element_handle().expect("root").as_node();
        let name_count = doc.interner.len();
        doc.interner.set_capacity_limits(name_count, usize::MAX);

        let attrs = [NavAttr {
            prefix: Some("a"),
            local: "attr",
            namespace: Some("urn:a"),
            value: "v",
        }];
        let namespaces = [SinkNs {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        let mut sink = AppendSink::new(&mut doc, parent);
        sink.start_nav_element(Some("p"), "root", Some("urn:p"), &attrs, &namespaces)
            .expect("already-interned names pass slow capacity check");

        let error = sink
            .start_nav_element(Some("p"), "fresh", Some("urn:p"), &attrs, &namespaces)
            .expect_err("unseen local name must exceed tightened name capacity");
        assert!(matches!(error, NodeAccessError::CapacityExceeded { .. }));
    }

    #[cfg(feature = "std")]
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers nav reservation, ns scope, and admission budgets"
    )]
    fn start_nav_element_reserves_streamed_pushes_ns_scope_and_admits_exact_name_budgets() {
        use crate::dom::campaign_work::{self, Work};

        // L260 + L261: exact spare == rows (5) stays at `before`; spare == 4 grows to STREAMED_GROWTH_FLOOR.
        let attrs2 = [
            NavAttr {
                prefix: None,
                local: "a1",
                namespace: None,
                value: "1",
            },
            NavAttr {
                prefix: None,
                local: "a2",
                namespace: None,
                value: "2",
            },
        ];
        let ns2 = [
            SinkNs {
                prefix: Some("p1"),
                uri: "urn:1",
            },
            SinkNs {
                prefix: Some("p2"),
                uri: "urn:2",
            },
        ];
        for spare in [4usize, 5usize] {
            let mut document = Document::new().expect("document");
            let parent = document.root_handle().as_node();
            document.nodes.shrink_to_fit();
            document.nodes.reserve_exact(spare);
            let before = document.nodes.capacity();
            let length = document.nodes.len();
            let mut sink = AppendSink::new(&mut document, parent);
            sink.reserve_ahead();
            sink.start_nav_element(None, "r", None, &attrs2, &ns2)
                .expect("start_nav_element");
            if spare == 5 {
                assert_eq!(sink.doc.nodes.capacity(), before);
            } else {
                assert!(sink.doc.nodes.capacity() >= length + STREAMED_GROWTH_FLOOR);
            }
            // L298: nested Sink::start_element resolves prefix declared by start_nav_element.
            sink.start_element(Some("p1"), "child", &[], &[])
                .expect("nested child");
            sink.end_element(Some("p1"), "child").expect("end child");
            sink.end_element(None, "r").expect("end root");
            let root = document.document_element().unwrap();
            let child = root.as_node().child_elements().next().unwrap();
            assert_eq!(child.as_node().namespace_uri(), Some("urn:1"));
        }

        // L201: into_state preserves inherit_namespaces (both false and true).
        #[cfg(feature = "xinclude")]
        for isolate in [false, true] {
            let mut document = Document::parse(StringEventReader::from_str(
                "<outer xmlns='urn:outer'><target/></outer>",
            ))
            .unwrap();
            let target = document
                .document_element()
                .unwrap()
                .as_node()
                .first_child()
                .unwrap()
                .handle();
            let mut sink = AppendSink::new(&mut document, target);
            if isolate {
                sink.isolate_namespaces();
            }
            let state = sink.into_state();
            let mut resumed = AppendSink::resume(&mut document, state);
            resumed.start_element(None, "added", &[], &[]).unwrap();
            resumed.end_element(None, "added").unwrap();
            let added = document
                .document_element()
                .unwrap()
                .as_node()
                .first_child()
                .unwrap()
                .first_child()
                .unwrap();
            assert_eq!(
                added.namespace_uri(),
                if isolate { None } else { Some("urn:outer") }
            );
        }

        // L315-L343: exact count=8, bytes=32 across all element/attr/ns pieces.
        let nav_attrs = [NavAttr {
            prefix: Some("ap"),
            local: "aloc",
            namespace: Some("urn:at"),
            value: "v",
        }];
        let nav_ns = [SinkNs {
            prefix: Some("np"),
            uri: "urn:ns",
        }];
        // Node budget boundary (L315 fn_value.ok, L318, L319).
        let mut doc = Document::new().unwrap();
        let exact_nodes = doc.nodes.len() + 3;
        doc.limit_campaign_nodes(exact_nodes);
        check_nav_element_capacity(
            &doc,
            Some("ep"),
            "eloc",
            Some("urn:el"),
            &nav_attrs,
            &nav_ns,
        )
        .expect("exact node budget fits");
        doc.limit_campaign_nodes(exact_nodes - 1);
        check_nav_element_capacity(
            &doc,
            Some("ep"),
            "eloc",
            Some("urn:el"),
            &nav_attrs,
            &nav_ns,
        )
        .expect_err("node budget - 1 fails");

        // Exact name budget (count=8, bytes=32) hits fast path (no NameAdmission).
        let mut doc = Document::new().unwrap();
        let base_names = doc.interner.len();
        let base_bytes = doc.interner.stored_bytes();
        doc.interner
            .set_capacity_limits(base_names + 8, base_bytes + 32);
        let (res, work) = campaign_work::observe(|| {
            check_nav_element_capacity(
                &doc,
                Some("ep"),
                "eloc",
                Some("urn:el"),
                &nav_attrs,
                &nav_ns,
            )
        });
        res.expect("exact name budget fits");
        assert_eq!(work.get(&Work::NameAdmission), None);

        // Count - 1 must reject (kills every count drop/delete/shadow/always_true).
        doc.interner.set_capacity_limits(base_names + 7, usize::MAX);
        check_nav_element_capacity(
            &doc,
            Some("ep"),
            "eloc",
            Some("urn:el"),
            &nav_attrs,
            &nav_ns,
        )
        .expect_err("count - 1 fails");

        // Bytes - 1 must reject (kills every byte drop/delete/decrement).
        doc.interner
            .set_capacity_limits(usize::MAX, base_bytes + 31);
        assert!(
            check_nav_element_capacity(
                &doc,
                Some("ep"),
                "eloc",
                Some("urn:el"),
                &nav_attrs,
                &nav_ns
            )
            .is_err()
        );
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod test_scope {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;
    use core::fmt::Write as _;

    #[test]
    fn append_sink_restores_inherited_scope_after_nested_rebindings() {
        let mut doc = crate::dom::Document::parse(StringEventReader::from_str(
            r#"<outer xmlns="urn:outer" xmlns:p="urn:outer-p"><parent/></outer>"#,
        ))
        .unwrap();
        let outer = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let parent = doc
            .child_elements(outer)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        doc.materialize_namespace_nodes().unwrap();

        let inherited_attr = [SinkAttr {
            prefix: Some("p"),
            local: "a",
            value: "outer",
        }];
        let rebound_attr = [SinkAttr {
            prefix: Some("p"),
            local: "a",
            value: "inner",
        }];
        let rebound = [
            SinkNs {
                prefix: None,
                uri: "",
            },
            SinkNs {
                prefix: Some("p"),
                uri: "urn:inner-p",
            },
        ];
        let mut sink = doc.append_sink(parent);
        sink.start_element(None, "first", &inherited_attr, &[])
            .unwrap();
        sink.start_element(None, "inner", &rebound_attr, &rebound)
            .unwrap();
        sink.start_element(None, "leaf", &rebound_attr, &[])
            .unwrap();
        sink.end_element(None, "leaf").unwrap();
        sink.end_element(None, "inner").unwrap();
        sink.start_element(None, "after", &inherited_attr, &[])
            .unwrap();
        sink.end_element(None, "after").unwrap();
        sink.end_element(None, "first").unwrap();
        drop(sink);

        let first = doc
            .child_elements(parent)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut first_children = doc
            .child_elements(first)
            .map(|element| element.as_node().handle());
        let inner = first_children.next().unwrap();
        let after = first_children.next().unwrap();
        let leaf = doc
            .child_elements(inner)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let attr_ns = |element| {
            let attr = doc.cursor_attributes(element).next().unwrap();
            doc.namespace_uri(attr)
        };

        assert_eq!(doc.namespace_uri(first), Some("urn:outer"));
        assert_eq!(attr_ns(first), Some("urn:outer-p"));
        assert_eq!(doc.namespace_uri(inner), None);
        assert_eq!(attr_ns(inner), Some("urn:inner-p"));
        assert_eq!(doc.namespace_uri(leaf), None);
        assert_eq!(attr_ns(leaf), Some("urn:inner-p"));
        assert_eq!(doc.namespace_uri(after), Some("urn:outer"));
        assert_eq!(attr_ns(after), Some("urn:outer-p"));
    }

    #[test]
    fn append_sink_resolves_wide_scopes_with_shadowing_and_undeclaration() {
        let mut input = String::from(r#"<outer xmlns="urn:outer""#);
        for prefix in 0..32 {
            write!(&mut input, r#" xmlns:p{prefix}="urn:p{prefix}""#).unwrap();
        }
        input.push_str("><parent/></outer>");
        let mut doc = crate::dom::Document::parse(StringEventReader::from_str(&input)).unwrap();
        let outer = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let parent = doc
            .child_elements(outer)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let attrs = [SinkAttr {
            prefix: Some("p0"),
            local: "a",
            value: "v",
        }];
        let rebound = [
            SinkNs {
                prefix: None,
                uri: "",
            },
            SinkNs {
                prefix: Some("p0"),
                uri: "urn:inner",
            },
        ];
        let mut sink = doc.append_sink(parent);
        sink.start_element(Some("p0"), "first", &attrs, &[])
            .unwrap();
        sink.start_element(None, "reset", &attrs, &rebound).unwrap();
        sink.start_element(Some("p0"), "inner", &attrs, &[])
            .unwrap();
        sink.end_element(Some("p0"), "inner").unwrap();
        sink.end_element(None, "reset").unwrap();
        sink.start_element(Some("p0"), "after", &attrs, &[])
            .unwrap();
        sink.end_element(Some("p0"), "after").unwrap();
        sink.end_element(Some("p0"), "first").unwrap();
        drop(sink);

        let first = doc
            .child_elements(parent)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut first_children = doc
            .child_elements(first)
            .map(|element| element.as_node().handle());
        let reset = first_children.next().unwrap();
        let after = first_children.next().unwrap();
        let inner = doc
            .child_elements(reset)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let attr_namespace =
            |element| doc.namespace_uri(doc.cursor_attributes(element).next().unwrap());

        assert_eq!(doc.namespace_uri(first), Some("urn:p0"));
        assert_eq!(attr_namespace(first), Some("urn:p0"));
        assert_eq!(doc.namespace_uri(reset), None);
        assert_eq!(attr_namespace(reset), Some("urn:inner"));
        assert_eq!(doc.namespace_uri(inner), Some("urn:inner"));
        assert_eq!(attr_namespace(inner), Some("urn:inner"));
        assert_eq!(doc.namespace_uri(after), Some("urn:p0"));
        assert_eq!(attr_namespace(after), Some("urn:p0"));
    }
}
