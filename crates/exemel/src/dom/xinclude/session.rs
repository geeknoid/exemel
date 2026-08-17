//! Caller-driven `XInclude` expansion.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use core::ops::{ControlFlow, Deref, DerefMut};

#[cfg(test)]
use crate::XmlEvent;
use crate::dom::append_sink::AppendSink;
use crate::dom::event_reader::drive_document_events;
use crate::dom::{Document, Navigator, NodeHandle};
use crate::uri;
use crate::{Atom, Error, NodeKind, Result};
use crate::{reader::PushReader, sink::forward_event, stream::adapters::EventReader};

use super::{
    IncludeSelection, ParseMode, ResourceCharge, XIncludeOptions, XiBudget, event_weight,
    xi_check_spec, xi_check_text_chars, xi_error,
};

use super::include_details::{IncludeDetails, IncludeParseMode};
use core::mem;

enum State {
    Waiting(IncludeDetails),
    XmlInput {
        request: IncludeDetails,
        holder: NodeHandle,
        reader: Box<PushReader>,
        input: String,
        sink: crate::dom::append_sink::AppendSinkState,
        charge: ResourceCharge,
    },
    TextInput {
        request: IncludeDetails,
        holder: NodeHandle,
    },
    Xml {
        request: IncludeDetails,
        holder: NodeHandle,
    },
    Selection {
        request: IncludeDetails,
        holder: NodeHandle,
        isolated: Box<super::IsolatedSelection>,
        expression: String,
        error: Error,
    },
    Fallback {
        child: NodeHandle,
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Work {
    Visit(NodeHandle),
    Finish(NodeHandle),
}

impl State {
    fn subtree(&self) -> Option<NodeHandle> {
        match self {
            Self::Fallback { child: holder }
            | Self::Xml { holder, .. }
            | Self::Selection { holder, .. }
            | Self::XmlInput { holder, .. }
            | Self::TextInput { holder, .. } => Some(*holder),
            Self::Waiting(_) => None,
        }
    }

    /// Returns the synthetic `<__xinclude__>` holder owned by this state, excluding
    /// caller-authored `<xi:fallback>` elements.
    fn holder(&self) -> Option<NodeHandle> {
        match self {
            Self::Xml { holder, .. }
            | Self::Selection { holder, .. }
            | Self::XmlInput { holder, .. }
            | Self::TextInput { holder, .. } => Some(*holder),
            Self::Waiting(_) | Self::Fallback { .. } => None,
        }
    }

    const fn fallback_child(&self) -> Option<NodeHandle> {
        match self {
            Self::Fallback { child } => Some(*child),
            _ => None,
        }
    }
}

struct DocumentSlot<D>(Option<D>);

impl<D: DerefMut<Target = Document>> Deref for DocumentSlot<D> {
    type Target = Document;

    fn deref(&self) -> &Document {
        self.0
            .as_deref()
            .expect("XIncludeEngine document is present until into_document")
    }
}

impl<D: DerefMut<Target = Document>> DerefMut for DocumentSlot<D> {
    fn deref_mut(&mut self) -> &mut Document {
        self.0
            .as_deref_mut()
            .expect("XIncludeEngine document is present until into_document")
    }
}

pub(super) struct XIncludeEngine<D: DerefMut<Target = Document>> {
    document: DocumentSlot<D>,
    options: XIncludeOptions,
    states: BTreeMap<NodeHandle, State>,
    base_uri: Option<String>,
    resource_uris: BTreeMap<NodeHandle, String>,
    budget: XiBudget,
    failed: bool,
    walk: Vec<Work>,
    started: bool,
}

impl<D: DerefMut<Target = Document>> fmt::Debug for XIncludeEngine<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("XIncludeEngine")
            .field("outstanding", &self.states.len())
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl<D: DerefMut<Target = Document>> Drop for XIncludeEngine<D> {
    fn drop(&mut self) {
        self.detach_holders();
    }
}

impl<D: DerefMut<Target = Document>> XIncludeEngine<D> {
    fn detach_holders(&mut self) {
        let Some(document) = self.document.0.as_deref_mut() else {
            return;
        };
        for state in self.states.values() {
            if let Some(holder) = state.holder() {
                document.detach(holder);
            }
        }
        self.states.clear();
    }

    pub(super) fn into_document(mut self) -> D {
        self.detach_holders();
        self.document
            .0
            .take()
            .expect("XIncludeEngine document is present until into_document")
    }

    pub(super) fn new(document: D, options: XIncludeOptions) -> Self {
        let base_uri = document.base_uri().map(ToString::to_string);
        Self {
            document: DocumentSlot(Some(document)),
            options,
            states: BTreeMap::new(),
            base_uri,
            resource_uris: BTreeMap::new(),
            budget: XiBudget::new(),
            failed: false,
            walk: Vec::new(),
            started: false,
        }
    }

    /// Fail the session when `result` is an error.
    fn fail_on(&mut self, result: Result<()>) -> Result<()> {
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn check_active(&self) -> Result<()> {
        if self.failed {
            Err(xi_error("XInclude session failed; discard it"))
        } else {
            Ok(())
        }
    }

    /// Set the document's source URI before discovering any includes.
    ///
    /// # Errors
    /// Returns an error if expansion has already started.
    pub(super) fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        self.check_active()?;
        if self.started {
            return Err(xi_error(
                "set the document base URI before discovering includes",
            ));
        }
        let uri = uri.into();
        self.document.base_uri = Some(uri.clone());
        self.base_uri = Some(uri);
        Ok(())
    }

    /// Record the final URI of a fetched resource, including any redirects.
    ///
    /// Nested relative includes use this URI as their base. If unset, the session uses the
    /// request's [`resolved_uri`](IncludeDetails::resolved_uri).
    ///
    /// # Errors
    /// Returns an error if `id` is not a current XML request.
    pub(super) fn set_resource_uri(
        &mut self,
        id: NodeHandle,
        uri: impl Into<String>,
    ) -> Result<()> {
        self.check_active()?;
        if !matches!(
            self.states.get(&id),
            Some(
                State::Waiting(IncludeDetails {
                    parse: IncludeParseMode::Xml,
                    ..
                }) | State::XmlInput { .. }
                    | State::Xml { .. }
            )
        ) {
            return Err(xi_error("no XML include at this request"));
        }
        self.resource_uris.insert(id, uri.into());
        Ok(())
    }

    fn queue_children(&mut self, parent: NodeHandle) {
        let start = self.walk.len();
        self.walk
            .extend(self.document.cursor_children(parent).map(Work::Visit));
        self.walk[start..].reverse();
    }

    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    fn advance(&mut self) -> Result<Option<(IncludeDetails, bool)>> {
        if !self.started {
            self.started = true;
            self.queue_children(self.document.root_handle().as_node());
        }
        while let Some(work) = self.walk.pop() {
            #[cfg(all(test, feature = "std"))]
            crate::dom::campaign_work::record(crate::dom::campaign_work::Work::XIncludeWalk);
            let id = match work {
                Work::Visit(id) => id,
                Work::Finish(id) => {
                    // Keep the inclusion's frame available if selection activates its fallback.
                    self.walk.push(Work::Visit(id));
                    self.finish_include(id)?;
                    continue;
                }
            };
            if self.document.cursor_parent(id).is_none() {
                continue;
            }
            if !self.document.is_xi_include(id) {
                if self.document.namespace_uri(id) != Some(super::XINCLUDE_NS) {
                    self.queue_children(id);
                }
                continue;
            }
            self.walk.push(Work::Visit(id));
            if !self.states.contains_key(&id) {
                self.register(id)?;
            }
            if
            // #[gamma::skip(cond.always_true, cond.negate, tag = "timeout", reason = "This exact mutant exhausted the interrupted campaign resource budget.")]
            {
                // #[gamma::skip(cond.always_true, cond.negate, option.some_to_none, relational.ne_to_eq, tag = "timeout", reason = "Losing the pending-visit identity check requeues the same inclusion and prevents the work stack from draining.")]
                self.walk.last() != Some(&Work::Visit(id))
            } {
                continue;
            }
            // Registration either records a state for the inclusion or moves the walk elsewhere.
            match self
                .states
                .get(&id)
                .expect("an inclusion on top of the walk has a state")
            {
                State::Waiting(request) | State::Selection { request, .. } => {
                    return Ok(Some((request.clone(), false)));
                }
                State::XmlInput { request, .. } | State::TextInput { request, .. } => {
                    return Ok(Some((request.clone(), true)));
                }
                State::Xml { holder, .. } | State::Fallback { child: holder } => {
                    let holder = *holder;
                    self.walk.pop();
                    self.walk.push(Work::Finish(id));
                    self.queue_children(holder);
                }
            }
        }
        self.document.build_element_name_index();
        Ok(None)
    }

    fn register(&mut self, id: NodeHandle) -> Result<()> {
        let mut depth = 0;
        let mut ancestor = self.document.cursor_parent(id);
        while let Some(parent) = ancestor {
            if self.states.contains_key(&parent) {
                depth += 1;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            ancestor = self.document.cursor_parent(parent);
        }
        self.budget.depth = depth;
        self.budget.enter()?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "register recomputes budget.depth from the active ancestor states before every enter.")]
        self.budget.leave();
        let attrs = self.document.xi_include_attrs(id);
        let spec = attrs.spec();
        let (href, parse) = match xi_check_spec(&spec) {
            Ok(value) => value,
            Err(err) => return self.fallback(id, err),
        };
        let request = IncludeDetails {
            id,
            href: href.to_string(),
            base_uri: self.include_base_uri(id),
            parse: match parse {
                ParseMode::Xml => IncludeParseMode::Xml,
                ParseMode::Text => IncludeParseMode::Text,
            },
            xpointer: spec.effective_xpointer().map(ToString::to_string),
            accept: attrs.accept,
            accept_language: attrs.accept_language,
            set_xml_id: attrs.set_xml_id,
        };
        if
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "xi_check_spec already rejected every control character in href.")]
        request
            .base_uri
            .as_deref()
            .is_some_and(uri::has_control_characters)
            || uri::has_control_characters(&request.resolved_uri())
        {
            return self.fallback(
                id,
                xi_error("xi:include base URI contains control characters"),
            );
        }
        if self.repeats_an_enclosing_inclusion(id, &request) {
            return Err(xi_error("XInclude inclusion loop detected"));
        }
        self.states.insert(id, State::Waiting(request));
        Ok(())
    }

    /// Whether an enclosing XML inclusion has the same include location and `xpointer`, which
    /// `XInclude` 1.0 §4.5 makes a fatal loop.
    fn repeats_an_enclosing_inclusion(&self, id: NodeHandle, request: &IncludeDetails) -> bool {
        let resolved = request.resolved_uri();
        let location = uri::normalize_location(&resolved);
        let mut ancestor = self.document.cursor_parent(id);
        while let Some(parent) = ancestor {
            if let Some(State::Xml {
                request: enclosing, ..
            }) = self.states.get(&parent)
                && enclosing.xpointer == request.xpointer
                && uri::normalize_location(&enclosing.resolved_uri()) == location
            {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            ancestor = self.document.cursor_parent(parent);
        }
        false
    }

    fn include_base_uri(&self, id: NodeHandle) -> Option<String> {
        let mut bases = Vec::new();
        let mut source = self.base_uri.clone();
        let mut node = Some(id);
        while let Some(current) = node {
            if let Some(State::Xml { request, .. }) = self.states.get(&current) {
                source = Some(
                    self.resource_uris
                        .get(&current)
                        .cloned()
                        .unwrap_or_else(|| request.resolved_uri()),
                );
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The completed source lookup must terminate.")]
                break;
            }
            if let Some(base) = self.document.xml_attr(current, "base") {
                bases.push(base.to_string());
            }
            if let Some(origin) = self.document.entity_origins.get(current.index()) {
                source = Some(origin.to_string());
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The completed source lookup must terminate.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            node = self.document.cursor_parent(current);
        }
        bases.reverse();
        for base in bases {
            source = Some(source.map_or_else(|| base.clone(), |uri| uri::resolve(&uri, &base)));
        }
        source
    }

    fn fallback(&mut self, id: NodeHandle, error: Error) -> Result<()> {
        if error.is_capacity_exceeded() {
            self.failed = true;
            return Err(error);
        }
        let mut current = id;
        loop {
            if !matches!(self.states.get(&current), Some(State::Fallback { .. }))
                && let Some(child) = self.document.xi_fallback_child(current)
            {
                let states = &self.states;
                let result = self
                    .document
                    .xi_inherit_fallback_namespaces(current, child, |node| {
                        states.contains_key(&node)
                    });
                self.fail_on(result)?;
                self.states.insert(current, State::Fallback { child });
                let frame =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The DFS retains Visit for a waiting request and Finish for every active enclosing inclusion, including during finish_include.")]
                self.walk.iter().rposition(|work| {
                    matches!(work, Work::Visit(node) | Work::Finish(node) if *node == current)
                }).ok_or_else(|| xi_error(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Unreachable diagnostic: the DFS retains this request's Visit or its enclosing inclusion's Finish frame until fallback completes.")]
                "XInclude fallback lost its traversal frame"))?; // coverage:ignore -- active inclusions retain their DFS frame.
                self.walk.truncate(frame);
                self.walk.push(Work::Visit(current));
                return Ok(());
            }
            let mut ancestor = self.document.cursor_parent(current);
            let enclosing = loop {
                match ancestor {
                    Some(parent) if self.states.contains_key(&parent) => break Some(parent),
                    Some(parent) => ancestor = self.document.cursor_parent(parent),
                    None => {
                        break
                    // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "This Option<NodeHandle>::None break value is exactly its Default.")]
                    None;
                    }
                }
            };
            let Some(parent) = enclosing else {
                self.failed = true;
                return Err(error);
            };
            let state = self
                .states
                .remove(&parent)
                .expect("the enclosing inclusion has a state");
            // Only the content of an expanded inclusion or of its fallback is walked.
            let holder = state
                .subtree()
                .expect("an enclosing inclusion holds the failed content");
            let document = &*self.document;
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "There is only one outstanding leaf request; all remaining states are its active ancestors, removed or replaced by the surrounding fallback steps.")]
            self.states
                .retain(|&node, _| !document.xi_is_descendant_or_self(node, holder));
            match state.fallback_child() {
                Some(child) => {
                    self.states.insert(parent, State::Fallback { child });
                }
                None => self.document.detach(holder),
            }
            current = parent;
        }
    }

    /// Remove the state of `id` if `take` breaks with a value from it, or keep the state that
    /// `take` continues with.
    fn take_state<T>(
        &mut self,
        id: NodeHandle,
        take: impl FnOnce(State) -> ControlFlow<T, State>,
    ) -> Option<T> {
        match take(self.states.remove(&id)?) {
            ControlFlow::Break(taken) => Some(taken),
            ControlFlow::Continue(state) => {
                self.states.insert(id, state);
                None
            }
        }
    }

    fn waiting(&self, id: NodeHandle, mode: IncludeParseMode) -> Result<IncludeDetails> {
        self.check_active()?;
        match self.states.get(&id) {
            Some(State::Waiting(request)) if request.parse == mode => Ok(request.clone()),
            _ => Err(xi_error(
                "no XInclude request of this type is waiting at this node",
            )),
        }
    }

    fn new_holder(&mut self, id: NodeHandle) -> Result<NodeHandle> {
        let holder = self.document.create_element_handle("__xinclude__")?;
        self.document.append_child(id, holder);
        Ok(holder)
    }

    /// Supply one complete XML resource as pull events.
    ///
    /// # Errors
    /// Returns an error for an unknown request or a fatal expansion limit. A malformed resource
    /// activates its `xi:fallback`, or returns the parse error if it has none.
    pub(super) fn supply_xml_events<'e, R: EventReader<'e> + ?Sized>(
        &mut self,
        id: NodeHandle,
        reader: &mut R,
    ) -> Result<()> {
        let request = self.waiting(id, IncludeParseMode::Xml)?;
        let holder = self.new_holder(id)?;
        self.states.remove(&id);
        let mut exhausted = false;
        let result = {
            let budget = &mut self.budget;
            let mut sink = self.document.append_sink(holder);
            sink.reserve_ahead();
            sink.isolate_namespaces();
            drive_document_events(reader, |event, interner, origin| {
                use crate::sink::Sink as _;
                if let Err(error) = budget.charge(event_weight(event, interner)) {
                    exhausted = true;
                    return Err(error);
                }
                forward_event(event, interner, &mut sink)?;
                sink.retain_event_origin(event, origin);
                Ok(())
            })
        };
        match result {
            Ok(()) => {
                self.states.insert(id, State::Xml { request, holder });
                Ok(())
            }
            Err(err) => {
                self.document.detach(holder);
                if exhausted {
                    self.failed = true;
                    Err(err)
                } else {
                    self.fallback(id, err)
                }
            }
        }
    }

    /// Begin feeding an XML resource in UTF-8 chunks.
    ///
    /// # Errors
    /// Returns an error if the request is not waiting for XML.
    pub(super) fn start_xml(&mut self, id: NodeHandle) -> Result<()> {
        let request = self.waiting(id, IncludeParseMode::Xml)?;
        let holder = self.new_holder(id)?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The following infallible sink construction cannot access states; insert then replaces this same key.")]
        self.states.remove(&id);
        let mut sink = self.document.append_sink(holder);
        sink.isolate_namespaces();
        let sink = sink.into_state();
        self.states.insert(
            id,
            State::XmlInput {
                request,
                holder,
                reader: Box::new(PushReader::with_options(&self.options.reader_options())),
                input: String::new(),
                sink,
                charge: ResourceCharge::default(),
            },
        );
        Ok(())
    }

    /// Feed UTF-8 input after [`start_xml`](Self::start_xml).
    /// For the last chunk, set `complete`.
    ///
    /// # Errors
    /// Returns a fatal budget error, or a parse error when no fallback exists.
    pub(super) fn push_xml(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        self.check_active()?;
        let (request, holder, mut reader, mut input, sink, mut charge) = self
            .take_state(id, |state| match state {
                State::XmlInput {
                    request,
                    holder,
                    reader,
                    input,
                    sink,
                    charge,
                } => ControlFlow::Break((request, holder, reader, input, sink, charge)),
                other => ControlFlow::Continue(other),
            })
            .ok_or_else(|| xi_error("XInclude request is not receiving XML chunks"))?;
        if let Err(err) = charge.input(&mut self.budget, chunk.len()) {
            self.failed = true;
            self.document.detach(holder);
            return Err(err);
        }
        input.push_str(chunk);
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record_amount(
            crate::dom::campaign_work::Work::XIncludeChunkCopy,
            chunk.len(),
        );
        let mut append = AppendSink::resume(&mut self.document, sink);
        let mut exhausted = false;
        let budget = &mut self.budget;
        let result = super::read_included_xml(&mut reader, &input, complete, |event, names| {
            if let Err(error) = charge.event(budget, event, names) {
                exhausted = true;
                return Err(error);
            }
            forward_event(event, names, &mut append).map_err(Into::into)
        });
        let sink = append.into_state();
        match result {
            Ok(true) => {
                self.states.insert(id, State::Xml { request, holder });
                Ok(())
            }
            Ok(false) => {
                let consumed = reader.consumed();
                reader.release_consumed(&input, consumed);
                input.drain(..consumed);
                self.states.insert(
                    id,
                    State::XmlInput {
                        request,
                        holder,
                        reader,
                        input,
                        sink,
                        charge,
                    },
                );
                Ok(())
            }
            Err(error) => {
                self.document.detach(holder);
                if exhausted {
                    self.failed = true;
                    Err(error)
                } else {
                    self.fallback(id, error)
                }
            }
        }
    }

    /// Supply an entire XML resource without maintaining a chunk buffer yourself.
    ///
    /// # Errors
    /// As [`push_xml`](Self::push_xml).
    pub(super) fn supply_xml_str(&mut self, id: NodeHandle, xml: &str) -> Result<()> {
        let request = self.waiting(id, IncludeParseMode::Xml)?;
        let mut charge = ResourceCharge::default();
        if let Err(error) = charge.input(&mut self.budget, xml.len()) {
            self.failed = true;
            return Err(error);
        }
        let budget = &mut self.budget;
        let mut exhausted = false;
        let parsed = self.document.xi_parse_resource(
            id,
            xml,
            &self.options.reader_options(),
            |event, names| {
                charge
                    .event(budget, event, names)
                    .inspect_err(|_| exhausted = true)
            },
        );
        match parsed {
            Ok(holder) => {
                self.states.insert(id, State::Xml { request, holder });
                Ok(())
            }
            Err(error) if exhausted => {
                self.failed = true;
                Err(error)
            }
            Err(error) => self.fallback(id, error),
        }
    }

    /// Begin supplying a `parse="text"` resource.
    ///
    /// # Errors
    /// Returns an error if the request is not waiting for text.
    pub(super) fn start_text(&mut self, id: NodeHandle) -> Result<()> {
        let request = self.waiting(id, IncludeParseMode::Text)?;
        let holder = self.new_holder(id)?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "insert immediately replaces this same key, with no fallible operation between removal and insertion.")]
        self.states.remove(&id);
        self.states.insert(id, State::TextInput { request, holder });
        Ok(())
    }

    /// Charge text to the size budget and check its characters, failing the session on error.
    fn accept_text(&mut self, text: &str) -> Result<()> {
        let xml11 = self
            .document
            .declaration()
            .and_then(|declaration| declaration.version.as_deref())
            == Some("1.1");
        let result = self
            .budget
            .charge(text.len())
            .and_then(|()| xi_check_text_chars(text, xml11));
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    /// Append a text chunk.
    /// For the final chunk, set `complete`.
    ///
    /// # Errors
    /// Returns an error for a non-text request, a fatal resource-size limit, or a character that
    /// XML does not allow in the document.
    pub(super) fn push_text(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        self.check_active()?;
        let Some(State::TextInput { holder, .. }) = self.states.get(&id) else {
            return Err(xi_error("XInclude request is not receiving text chunks"));
        };
        let holder = *holder;
        let result = (|| -> Result<()> {
            self.accept_text(chunk)?;
            if !chunk.is_empty() && !self.document.coalesce_into_last_char_data(holder, chunk)? {
                let text = self.document.create_text_handle(chunk)?;
                self.document.append_child(holder, text);
            }
            if complete {
                self.document.xi_check_document_level(
                    id,
                    self.document.cursor_children(holder),
                    self.options.reader_options().recover(),
                )?;
                self.document.xi_splice_children_of(id, holder)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.failed = true;
            self.states.remove(&id);
            self.document.detach(holder);
            return Err(error);
        }
        if complete {
            self.states.remove(&id);
        }
        Ok(())
    }

    /// Supply a complete text resource.
    ///
    /// # Errors
    /// As [`push_text`](Self::push_text).
    pub(super) fn supply_text(&mut self, id: NodeHandle, text: &str) -> Result<()> {
        self.waiting(id, IncludeParseMode::Text)?;
        self.accept_text(text)?;
        let result =
            self.document
                .xi_include_text(id, text, self.options.reader_options().recover());
        self.fail_on(result)?;
        self.states.remove(&id);
        Ok(())
    }

    /// Report an unavailable resource or failed fetch, invoking `xi:fallback` if present.
    ///
    /// # Errors
    /// Returns an `XInclude` error when there is no fallback.
    pub(super) fn fail_include(&mut self, id: NodeHandle) -> Result<()> {
        self.check_active()?;
        let state = self
            .states
            .remove(&id)
            .ok_or_else(|| xi_error("unknown XInclude request"))?;
        match state {
            State::Waiting(_) | State::XmlInput { .. } | State::TextInput { .. } => {
                if let Some(holder) = state.subtree() {
                    self.document.detach(holder);
                }
            }
            other => {
                self.states.insert(id, other);
                return Err(xi_error("XInclude resource has already been supplied"));
            }
        }
        self.fallback(id, xi_error("xi:include resource could not be resolved"))
    }

    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Returning without completing inclusion leaves the session pending indefinitely.")]
    fn finish_include(&mut self, id: NodeHandle) -> Result<()> {
        let state = self.states.remove(&id).expect("ready include has state");
        let State::Xml { request, holder } = state else {
            let child = state
                .fallback_child()
                .expect("only expanded and fallback includes are finished");
            let result = self.document.xi_check_document_level(
                id,
                self.document.cursor_children(child),
                self.options.reader_options().recover(),
            );
            self.fail_on(result)?;
            self.document.xi_splice_children_of(id, child)?;
            return Ok(());
        };
        let selected = match request.xpointer.as_deref() {
            Some(pointer) => self.document.xi_resolve_xpointer(holder, pointer),
            None => Ok(self
                .document
                .cursor_children(holder)
                .filter(|&child| self.document.kind(child) != NodeKind::DocumentType)
                .collect()),
        };
        match selected {
            Ok(nodes) => self.finish_xml(id, &request, holder, nodes)?,
            Err(error) => {
                if let Some(expression) = request
                    .xpointer
                    .as_deref()
                    .and_then(|pointer| pointer.strip_prefix("xpointer("))
                    .and_then(|pointer| pointer.strip_suffix(')'))
                {
                    let expression = expression.trim().to_string();
                    let isolated = match self
                        .document
                        .xi_isolate_subtree(holder, Some(request.resolved_uri()))
                    {
                        Ok(isolated) => Box::new(isolated),
                        Err(err) => {
                            self.document.detach(holder);
                            // #[gamma::skip(stmt.delete_assign, literal.bool_flip, tag = "equivalent", reason = "finish_include is only called via advance() inside next_request(), which unconditionally sets self.failed = true on any Err.")]
                            self.failed = true;
                            return Err(err);
                        }
                    };
                    self.states.insert(
                        id,
                        State::Selection {
                            request,
                            holder,
                            isolated,
                            expression,
                            error,
                        },
                    );
                } else {
                    self.document.detach(holder);
                    self.fallback(id, error)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn selection(&self, id: NodeHandle) -> Option<IncludeSelection<'_>> {
        let State::Selection {
            isolated,
            expression,
            ..
        } = self.states.get(&id)?
        else {
            return None;
        };
        let source: &(dyn Navigator + 'static) = &isolated.document;
        let holder = crate::dom::NodeRef::new(source, isolated.holder);
        Some(IncludeSelection::new(holder, expression))
    }

    pub(super) fn supply_selection(
        &mut self,
        id: NodeHandle,
        selected: Option<Vec<NodeHandle>>,
    ) -> Result<()> {
        self.check_active()?;
        let (request, holder, isolated, error) = self
            .take_state(id, |state| match state {
                State::Selection {
                    request,
                    holder,
                    isolated,
                    error,
                    ..
                } => ControlFlow::Break((request, holder, isolated, error)),
                other => ControlFlow::Continue(other),
            })
            .ok_or_else(|| xi_error("no XPointer selection is waiting at this request"))?;
        let result = selected.ok_or(error).and_then(|nodes| {
            let root =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "IsolatedSelection minted and retained isolated.holder in its standalone arena; no handle can become stale.")]
            Navigator::resolve(&isolated.document, isolated.holder)?;
            Document::xi_check_xpointer_selection(root, &nodes)?;
            Ok(nodes
                .into_iter()
                .map(|handle| {
                    isolated
                        .handles
                        .get(&handle)
                        .copied()
                        .expect("validated xpointer selection belongs to isolated subtree")
                })
                .collect::<Vec<NodeHandle>>())
        });
        match result {
            Ok(nodes) => self.finish_xml(id, &request, holder, nodes),
            Err(error) => {
                self.document.detach(holder);
                self.fallback(id, error)
            }
        }
    }

    fn has_enclosing_default_namespace(&self, id: NodeHandle) -> bool {
        let mut path = Vec::new();
        let mut current = self.document.cursor_parent(id);
        while let Some(element) = current {
            if matches!(self.states.get(&element), Some(State::Xml { .. })) {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                break;
            }
            path.push(element);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
            current = self.document.cursor_parent(element);
        }
        let mut default_ns = Atom::EMPTY;
        let mut parent_replaced =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The outermost ancestor in path is always either the Document root or an internal inclusion holder, neither of which has namespace bindings or appears in self.states; iteration 0 therefore never records a namespace and always resets parent_replaced to false.")]
            false;
        for &element in path.iter().rev() {
            let element_replaced = self.states.contains_key(&element);
            if !mem::replace(&mut parent_replaced, element_replaced) && !element_replaced {
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Ancestors are only Elements or the Document root, and the Document root never carries a default (prefixless) namespace node.")]
                if self.document.kind(element) == NodeKind::Element {
                    for ns in self.document.cursor_namespaces(element) {
                        if let Some((None, uri)) = self.document.namespace_binding(ns) {
                            default_ns = uri;
                        }
                    }
                }
            }
        }
        default_ns != Atom::EMPTY
    }

    fn finish_xml(
        &mut self,
        id: NodeHandle,
        request: &IncludeDetails,
        holder: NodeHandle,
        selected: Vec<NodeHandle>,
    ) -> Result<()> {
        let uri = self
            .resource_uris
            .get(&id)
            .cloned()
            .unwrap_or_else(|| request.resolved_uri());
        let result = self.document.xi_check_document_level(
            id,
            selected.iter().copied(),
            self.options.reader_options().recover(),
        );
        if let Err(error) = self.fail_on(result) {
            self.document.detach(holder);
            return Err(error);
        }
        let clear_default_namespace = self.has_enclosing_default_namespace(id);
        if let Err(error) = self.document.xi_splice_included(
            id,
            holder,
            &uri,
            &request.spec(),
            self.options,
            clear_default_namespace,
            selected,
        ) {
            self.document.detach(holder);
            self.fallback(id, error)?;
        }
        Ok(())
    }

    /// Require all inclusions to have been supplied and expanded.
    ///
    /// # Errors
    /// Returns an error if requests remain or the session has failed.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn finish(mut self) -> Result<()> {
        if self.next_request()?.is_none() {
            Ok(())
        } else {
            Err(xi_error("XInclude resources are still needed"))
        }
    }

    pub(super) fn next_request(&mut self) -> Result<Option<(IncludeDetails, bool)>> {
        self.check_active()?;
        let result = self.advance();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

impl<D: DerefMut<Target = Document> + Send> super::inclusion_engine::InclusionEngine
    for XIncludeEngine<D>
{
    type Output = D;

    fn into_output(self) -> Result<D> {
        Ok(self.into_document())
    }

    fn set_base_uri(&mut self, uri: String) -> Result<()> {
        Self::set_base_uri(self, uri)
    }

    fn set_resource_uri(&mut self, id: NodeHandle, uri: String) -> Result<()> {
        Self::set_resource_uri(self, id, uri)
    }

    fn next_request(&mut self) -> Result<Option<(IncludeDetails, bool)>> {
        Self::next_request(self)
    }

    fn selection(&self, id: NodeHandle) -> Option<IncludeSelection<'_>> {
        Self::selection(self, id)
    }

    fn supply_selection(&mut self, id: NodeHandle, nodes: Option<Vec<NodeHandle>>) -> Result<()> {
        Self::supply_selection(self, id, nodes)
    }

    fn supply_xml_events<'e, R: EventReader<'e> + ?Sized>(
        &mut self,
        id: NodeHandle,
        reader: &mut R,
    ) -> Result<()> {
        Self::supply_xml_events(self, id, reader)
    }

    fn supply_xml_str(&mut self, id: NodeHandle, xml: &str) -> Result<()> {
        Self::supply_xml_str(self, id, xml)
    }

    fn start_xml(&mut self, id: NodeHandle) -> Result<()> {
        Self::start_xml(self, id)
    }

    fn push_xml(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        Self::push_xml(self, id, chunk, complete)
    }

    fn supply_text(&mut self, id: NodeHandle, text: &str) -> Result<()> {
        Self::supply_text(self, id, text)
    }

    fn start_text(&mut self, id: NodeHandle) -> Result<()> {
        Self::start_text(self, id)
    }

    fn push_text(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        Self::push_text(self, id, chunk, complete)
    }

    fn fail_include(&mut self, id: NodeHandle) -> Result<()> {
        Self::fail_include(self, id)
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;

    const TEXT_REQUEST: &str = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="text" parse="text/plain"/></r>"#;

    #[test]
    fn fatal_text_errors_poison_every_request_and_configuration_entry_point() {
        let mut document =
            Document::parse(StringEventReader::from_str(TEXT_REQUEST)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("text").0.id;
        session
            .accept_text("\0")
            .expect_err("forbidden XML character");
        assert!(session.failed);
        let expected = Some("XInclude session failed; discard it");
        assert_eq!(
            session
                .set_base_uri("other")
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session
                .set_resource_uri(id, "other")
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session
                .push_xml(id, "", true)
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session.fail_include(id).expect_err("poisoned").context(),
            expected
        );
        assert_eq!(
            session
                .supply_selection(id, None)
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session
                .waiting(id, IncludeParseMode::Text)
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session.start_xml(id).expect_err("poisoned").context(),
            expected
        );
        assert_eq!(
            session.start_text(id).expect_err("poisoned").context(),
            expected
        );
        let mut reader = StringEventReader::from_str("<r/>");
        assert_eq!(
            session
                .supply_xml_events(id, &mut reader)
                .expect_err("poisoned")
                .context(),
            expected
        );
        assert_eq!(
            session.next_request().expect_err("poisoned").context(),
            expected
        );
    }

    #[test]
    fn xml_chunks_and_configuration_reject_wrong_phases_without_losing_requests() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#,
        ))
        .expect("document");
        let root = document.root;
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        assert_eq!(
            session
                .push_xml(id, "", true)
                .expect_err("not chunked")
                .context(),
            Some("XInclude request is not receiving XML chunks")
        );
        assert_eq!(
            session
                .push_xml(root, "", true)
                .expect_err("unknown request")
                .context(),
            Some("XInclude request is not receiving XML chunks")
        );
        assert_eq!(
            session
                .set_base_uri("late")
                .expect_err("already started")
                .context(),
            Some("set the document base URI before discovering includes")
        );
        assert_eq!(
            session
                .set_resource_uri(root, "other")
                .expect_err("not an include")
                .context(),
            Some("no XML include at this request")
        );
        assert_eq!(
            session
                .next_request()
                .expect("preserved")
                .expect("request")
                .0
                .id,
            id
        );
    }

    #[test]
    fn each_resource_entry_point_propagates_holder_capacity_failure_and_preserves_waiting() {
        for mode in 0..3 {
            let xml = if mode == 2 {
                TEXT_REQUEST
            } else {
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#
            };
            let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session
                .next_request()
                .expect("request")
                .expect("resource")
                .0
                .id;
            let limit = session.document.nodes.len();
            session.document.limit_campaign_nodes(limit);
            let result = match mode {
                0 => session.start_xml(id),
                1 => session.supply_xml_events(id, &mut StringEventReader::from_str("<r/>")),
                _ => session.start_text(id),
            };
            assert!(
                result
                    .expect_err("holder cannot fit")
                    .is_capacity_exceeded()
            );
            assert!(matches!(session.states.get(&id), Some(State::Waiting(_))));
        }
    }

    #[test]
    fn nested_base_resolution_preserves_ancestor_order_and_checks_each_control_source() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude" xml:base="first/"><a xml:base="second/"><xi:include href="resource"/></a></r>"#,
        )).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        session
            .set_base_uri("https://example.test/base/")
            .expect("base");
        assert_eq!(
            session
                .next_request()
                .expect("request")
                .expect("XML")
                .0
                .resolved_uri(),
            "https://example.test/base/first/second/resource"
        );
        for (base, href, expected) in [
            (
                "https://example.test/\t",
                "https://safe.test/resource",
                "xi:include base URI contains control characters",
            ),
            (
                "https://example.test/",
                "https://safe.test/\tresource",
                "xi:include href contains control characters",
            ),
        ] {
            let mut document = Document::parse(StringEventReader::from_str(
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#,
            )).expect("document");
            let include = document
                .document_element()
                .expect("root")
                .as_node()
                .child_elements()
                .next()
                .expect("include")
                .as_node()
                .handle();
            document.set_attribute(include, "href", href).expect("href");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            session.set_base_uri(base).expect("base");
            assert_eq!(
                session.next_request().expect_err("unsafe URI").context(),
                Some(expected)
            );
            assert!(session.failed);
        }
    }

    #[test]
    fn fallback_namespace_capacity_failure_is_fatal_before_publishing_the_fallback() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource" xmlns:p="urn:p"><xi:fallback><p:kept/></xi:fallback></xi:include></r>"#,
        )).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        let limit = session.document.nodes.len();
        session.document.limit_campaign_nodes(limit);
        assert!(
            session
                .fail_include(id)
                .expect_err("namespace cannot fit")
                .is_capacity_exceeded()
        );
        assert_eq!(
            session.next_request().expect_err("poisoned").context(),
            Some("XInclude session failed; discard it")
        );
    }

    #[test]
    fn malformed_pull_resources_remove_pending_state_and_detach_their_partial_holder() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#,
        ))
        .expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        session
            .supply_xml_events(id, &mut StringEventReader::from_str("<unfinished>"))
            .expect_err("malformed resource");
        assert!(!session.states.contains_key(&id));
        assert_eq!(session.document.cursor_children(id).count(), 0);
    }

    #[test]
    fn pull_resource_events_propagate_node_admission_errors_and_chunks_charge_exact_bytes() {
        let xml =
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#;
        let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        let limit = session.document.nodes.len() + 1;
        session.document.limit_campaign_nodes(limit);
        assert!(
            session
                .supply_xml_events(id, &mut StringEventReader::from_str("<included/>"))
                .expect_err("only the holder fits")
                .is_capacity_exceeded()
        );
        let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        session.start_xml(id).expect("start");
        let payload = format!("<a>{}</a>", "<!---->".repeat(16));
        session.budget.bytes = XiBudget::MAX_BYTES - payload.len();
        session
            .push_xml(id, &payload, true)
            .expect("exact input allowance");
        assert_eq!(session.budget.bytes, XiBudget::MAX_BYTES);
        assert!(session.next_request().expect("complete").is_none());
    }

    #[test]
    fn abandoned_chunks_and_rejected_selections_detach_their_holder() {
        for mode in 0..4 {
            let xml = if mode == 3 {
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource" xpointer="element(/1/99)"/></r>"#
            } else {
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource" xpointer="xpointer(unsupported())"/></r>"#
            };
            let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session.next_request().expect("request").expect("XML").0.id;
            if mode < 2 {
                session.start_xml(id).expect("start");
                let holder = session.states[&id].subtree().expect("holder");
                if mode == 0 {
                    session
                        .push_xml(id, "<unfinished>", true)
                        .expect_err("malformed");
                } else {
                    session.fail_include(id).expect_err("unavailable");
                }
                assert_eq!(session.document.cursor_parent(holder), None);
            } else {
                session.supply_xml_str(id, "<included/>").expect("resource");
                let holder = session.states[&id].subtree().expect("holder");
                if mode == 2 {
                    session.next_request().expect("selection request");
                    session
                        .supply_selection(id, None)
                        .expect_err("rejected selection");
                } else {
                    session.next_request().expect_err("selection absent");
                }
                assert_eq!(session.document.cursor_parent(holder), None);
            }
        }
    }

    #[test]
    fn complete_xml_budget_failures_never_activate_fallback_and_remain_poisoned() {
        for expanded in [false, true] {
            let mut document =
                Document::parse(StringEventReader::from_str(GUARDED)).expect("document");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session.next_request().expect("request").expect("XML").0.id;
            let resource = if expanded {
                format!(
                    "<!DOCTYPE a [<!ENTITY e '{}'>]><a>{}</a>",
                    "x".repeat(64),
                    "&e;".repeat(64)
                )
            } else {
                "<a/>".into()
            };
            session.budget.bytes = XiBudget::MAX_BYTES - if expanded { resource.len() } else { 0 };
            assert_eq!(
                session
                    .supply_xml_str(id, &resource)
                    .expect_err("budget exhausted")
                    .context(),
                Some("XInclude expansion size budget exceeded")
            );
            assert_eq!(
                session.next_request().expect_err("poisoned").context(),
                Some("XInclude session failed; discard it")
            );
        }
    }

    #[test]
    fn completed_text_releases_its_request_and_partial_xml_failure_keeps_its_diagnostics() {
        let mut document =
            Document::parse(StringEventReader::from_str(TEXT_REQUEST)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("text").0.id;
        session.supply_text(id, "complete").expect("text");
        assert!(session.states.is_empty());
        let mut document = Document::parse(StringEventReader::from_str(GUARDED)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        session.start_xml(id).expect("start");
        session.budget.bytes = XiBudget::MAX_BYTES;
        session.push_xml(id, "x", false).expect_err("budget");
        assert!(session.states.is_empty());
        let children: Vec<_> = session.document.cursor_children(id).collect();
        assert_eq!(children.len(), 1);
        assert_eq!(session.document.local_name(children[0]), Some("fallback"));
        assert!(session.failed);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "covers holder detachment, isolation, selection, and default-ns cases"
    )]
    fn detach_holders_streamed_reserve_isolation_selection_and_default_ns_edge_cases() {
        // L152 + L156: detach_holders detaches holder and clears states.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='c'/></r>",
        ))
        .unwrap();
        let holder = {
            let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
            let id = session.next_request().unwrap().unwrap().0.id;
            session.start_xml(id).unwrap();
            let h = session.states[&id].subtree().unwrap();
            assert!(session.document.cursor_parent(h).is_some());
            session.detach_holders();
            assert!(session.states.is_empty());
            h
        };
        assert_eq!(doc.cursor_parent(holder), None);

        // into_document also detaches any in-progress inclusion holders.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='c'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(id).unwrap();
        let holder = session.states[&id].subtree().unwrap();
        assert!(session.document.cursor_parent(holder).is_some());
        let returned_doc = session.into_document();
        assert_eq!(returned_doc.cursor_parent(holder), None);

        // L537: supply_xml_events calls sink.reserve_ahead() (grows by >= STREAMED_GROWTH_FLOOR = 64)
        // and sink.isolate_namespaces(), and splicing clears the enclosing default namespace.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='c'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(
            &mut doc,
            XIncludeOptions::default()
                .with_base_fixup(false)
                .with_lang_fixup(false),
        );
        let id = session.next_request().unwrap().unwrap().0.id;
        session.document.nodes.shrink_to_fit();
        session.document.nodes.reserve_exact(1); // exactly enough for holder, 0 spare for <a/>
        let len_before = session.document.nodes.len();
        session
            .supply_xml_events(id, &mut StringEventReader::from_str("<a/>"))
            .unwrap();
        assert!(session.document.nodes.capacity() >= len_before + 1 + 64);
        assert!(session.next_request().unwrap().is_none());
        let a = session
            .document
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        assert_eq!(a.namespace_uri(), None);
        assert!(
            session
                .document
                .cursor_namespaces(a.handle())
                .filter_map(|ns| session.document.namespace_binding(ns))
                .any(|(prefix, uri)| prefix.is_none() && uri == Atom::EMPTY),
            "included unprefixed element must declare xmlns=\"\" to clear enclosing default namespace"
        );

        // L576: start_xml isolates namespaces from host default namespace.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='c'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(
            &mut doc,
            XIncludeOptions::default()
                .with_base_fixup(false)
                .with_lang_fixup(false),
        );
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(id).unwrap();
        session.push_xml(id, "<a/>", true).unwrap();
        assert!(session.next_request().unwrap().is_none());
        let a = session
            .document
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        assert_eq!(a.namespace_uri(), None);

        // L764: push_text(complete=true) and push_text failure both remove id from states.
        let mut doc = Document::parse(StringEventReader::from_str(TEXT_REQUEST)).unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_text(id).unwrap();
        session.push_text(id, "hi", true).unwrap();
        assert!(session.states.is_empty());

        let mut doc = Document::parse(StringEventReader::from_str(TEXT_REQUEST)).unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_text(id).unwrap();
        session.document.limit_campaign_text_length(2);
        let err = session
            .push_text(id, "toolong", false)
            .expect_err("text exceeding campaign limit fails");
        assert!(err.is_capacity_exceeded(), "{err}");
        assert!(session.states.is_empty());

        // L849: selection isolated document preserves resolved_uri as base_uri.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='sub.xml' xpointer='xpointer(unsupported())'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        session
            .set_base_uri("https://example.test/dir/host.xml")
            .unwrap();
        let id = session.next_request().unwrap().unwrap().0.id;
        session.supply_xml_str(id, "<a/>").unwrap();
        let _sel_req = session.next_request().unwrap().unwrap();
        let sel = session.selection(id).unwrap();
        assert_eq!(
            sel.holder().document().base_uri(),
            Some("https://example.test/dir/sub.xml")
        );

        // L854: xi_isolate_subtree failure sets session.failed = true.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='sub.xml' xpointer='xpointer(unsupported())'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.supply_xml_str(id, "<a/>").unwrap();
        session.document.limit_campaign_nodes(2);
        session
            .next_request()
            .expect_err("isolation fails under node limit");
        assert!(session.failed);

        // L934-L956: has_enclosing_default_namespace cases.
        // 1) Simple non-empty enclosing default ns -> true.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='c'/></r>",
        ))
        .unwrap();
        let inc = doc
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap()
            .handle();
        let session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        assert!(session.has_enclosing_default_namespace(inc));

        // 2) Inner xmlns="" overrides outer xmlns="urn:outer" -> false (kills remove_rev).
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><inner xmlns=''><xi:include href='c'/></inner></r>",
        ))
        .unwrap();
        let inc = doc
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap()
            .first_child()
            .unwrap()
            .handle();
        let session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        assert!(!session.has_enclosing_default_namespace(inc));

        // 3) Nested XML include inside State::Xml stops walking at the outer State::Xml include -> false.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='outer.xml'/></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let outer_id = session.next_request().unwrap().unwrap().0.id;
        session
            .supply_xml_str(
                outer_id,
                "<inner xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='inner.xml'/></inner>",
            )
            .unwrap();
        let inner_id = session.next_request().unwrap().unwrap().0.id;
        assert!(!session.has_enclosing_default_namespace(inner_id));

        // 4a) Fallback: replaced xi:include's xmlns="" is ignored, keeping outer xmlns="urn:outer" -> true.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include xmlns='' href='outer.xml'><xi:fallback><xi:include href='inner.xml'/></xi:fallback></xi:include></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let outer_id = session.next_request().unwrap().unwrap().0.id;
        session.fail_include(outer_id).unwrap();
        let inner_id = session.next_request().unwrap().unwrap().0.id;
        assert!(session.has_enclosing_default_namespace(inner_id));

        // 4b) Fallback: replaced xi:fallback's xmlns="urn:fb" is ignored (parent_replaced) -> false.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='outer.xml'><xi:fallback xmlns='urn:fb'><xi:include href='inner.xml'/></xi:fallback></xi:include></r>",
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let outer_id = session.next_request().unwrap().unwrap().0.id;
        session.fail_include(outer_id).unwrap();
        let inner_id = session.next_request().unwrap().unwrap().0.id;
        assert!(!session.has_enclosing_default_namespace(inner_id));
    }

    #[test]
    #[cfg(feature = "std")]
    fn inclusion_traversal_does_not_revisit_completed_frames_and_pull_input_reserves_growth() {
        use crate::dom::campaign_work::{self, Work as Count};
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#,
        ))
        .expect("document");
        let ((), work) = campaign_work::observe(|| {
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session.next_request().expect("request").expect("XML").0.id;
            session.supply_xml_str(id, "<included/>").expect("resource");
            session.finish().expect("complete");
        });
        assert_eq!(work.get(&Count::XIncludeWalk), Some(&6));
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource"/></r>"#,
        ))
        .expect("document");
        document.nodes.shrink_to_fit();
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("XML").0.id;
        let xml = format!("<included>{}</included>", "<a/>".repeat(40));
        let ((), work) = campaign_work::observe(|| {
            session
                .supply_xml_events(id, &mut StringEventReader::from_str(&xml))
                .expect("resource");
        });
        assert_eq!(work.get(&Count::StreamedNodeGrowth), Some(&1));
    }

    #[test]
    fn text_chunks_skip_empty_nodes_coalesce_and_complete_the_request() {
        let mut document =
            Document::parse(StringEventReader::from_str(TEXT_REQUEST)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("text").0.id;
        session.start_text(id).expect("start text");
        let holder = session.states[&id].subtree().expect("text holder");
        session.push_text(id, "", false).expect("empty chunk");
        assert_eq!(session.document.cursor_children(holder).count(), 0);
        session.push_text(id, "first", false).expect("first chunk");
        session.push_text(id, "last", false).expect("second chunk");
        let children: Vec<_> = session.document.cursor_children(holder).collect();
        assert_eq!(children.len(), 1);
        assert_eq!(
            session
                .document
                .resolve(children[0])
                .expect("text")
                .string_value(),
            "firstlast"
        );
        session.push_text(id, "", true).expect("complete text");
        assert!(!session.states.contains_key(&id));
        assert!(
            session
                .next_request()
                .expect("completed traversal")
                .is_none()
        );
        session.finish().expect("completed session");
        assert_eq!(
            document
                .document_element()
                .expect("root")
                .as_node()
                .string_value(),
            "firstlast"
        );
    }

    #[test]
    fn text_chunks_reject_wrong_phases_and_preserve_fatal_failure_diagnostics() {
        let mut document =
            Document::parse(StringEventReader::from_str(TEXT_REQUEST)).expect("document");
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().expect("request").expect("text").0.id;
        assert_eq!(
            session
                .push_text(id, "before start", false)
                .expect_err("not in chunk mode")
                .context(),
            Some("XInclude request is not receiving text chunks")
        );
        session
            .start_text(id)
            .expect("phase error preserves request");
        session.budget.bytes = XiBudget::MAX_BYTES;
        assert_eq!(
            session
                .push_text(id, "x", false)
                .expect_err("input budget exhausted")
                .context(),
            Some("XInclude expansion size budget exceeded")
        );
        assert_eq!(
            session
                .push_text(id, "", false)
                .expect_err("session remains failed")
                .context(),
            Some("XInclude session failed; discard it")
        );
    }

    #[test]
    fn text_chunks_propagate_both_creation_and_coalescing_capacity_failures() {
        for existing in [false, true] {
            let mut document =
                Document::parse(StringEventReader::from_str(TEXT_REQUEST)).expect("document");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session.next_request().expect("request").expect("text").0.id;
            session.start_text(id).expect("start text");
            let holder = session.states[&id].subtree().expect("text holder");
            if existing {
                session.push_text(id, "a", false).expect("initial text");
                session.document.limit_campaign_text_length(1);
            } else {
                let limit = session.document.nodes.len();
                session.document.limit_campaign_nodes(limit);
            }
            assert!(
                session
                    .push_text(id, "b", false)
                    .expect_err("selected capacity bound")
                    .is_capacity_exceeded()
            );
            assert_eq!(
                session
                    .document
                    .resolve(holder)
                    .expect("holder")
                    .string_value(),
                if existing { "a" } else { "" }
            );
        }
    }

    #[test]
    fn finishing_text_propagates_document_framing_and_neighbor_merge_errors() {
        for (xml, bounded_merge) in [
            (
                r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="text" parse="text/plain"/>"#,
                false,
            ),
            (
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude">A<xi:include href="text" parse="text/plain"/>B</r>"#,
                true,
            ),
        ] {
            let mut document = Document::parse(StringEventReader::from_str(xml)).expect("document");
            let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
            let id = session.next_request().expect("request").expect("text").0.id;
            session.start_text(id).expect("start text");
            if bounded_merge {
                session.document.limit_campaign_text_length(2);
            }
            let error = session
                .push_text(id, "xy", true)
                .expect_err("completion must reject the selected constraint");
            if bounded_merge {
                assert!(error.is_capacity_exceeded());
            } else {
                assert!(!error.is_capacity_exceeded());
                assert!(session.failed);
            }
        }
    }

    #[test]
    fn out_of_phase_selection_preserves_the_pending_xml_request() {
        let mut document = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="ready.xml"/></r>"#,
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        assert!(
            session
                .selection(session.document.root_handle().as_node())
                .is_none()
        );
        assert_eq!(
            session
                .waiting(id, IncludeParseMode::Text)
                .unwrap_err()
                .context(),
            Some("no XInclude request of this type is waiting at this node"),
        );
        let error = session.supply_selection(id, None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no XPointer selection is waiting at this request")
        );
        assert_eq!(session.next_request().unwrap().unwrap().0.id, id);
        session.supply_xml_str(id, "<kept>value</kept>").unwrap();
        session.finish().unwrap();
        let child = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap();
        assert_eq!(child.local_name(), "kept");
        assert_eq!(child.as_node().string_value(), "value");
    }

    #[test]
    fn caller_selection_receives_the_loaded_resource_container_not_a_renamed_placeholder() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' xpointer='xpointer(//included)'/></r>",
        )).unwrap();
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session
            .supply_xml_events(id, &mut StringEventReader::from_str("<included/>"))
            .unwrap();
        let id = session.next_request().unwrap().unwrap().0.id;
        let selection = session.selection(id).unwrap();
        let holder = selection.holder();
        assert_eq!(holder.local_name(), Some("__xinclude__"));
        let child = holder.first_child().unwrap().handle();
        session.supply_selection(id, Some(vec![child])).unwrap();
        session.finish().unwrap();
        assert_eq!(
            document
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "included"
        );
    }

    #[test]
    fn fallback_splicing_returns_the_real_adjacent_text_merge_limit() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'>before<xi:include href='missing'><xi:fallback>kept</xi:fallback></xi:include>after</r>",
        )).unwrap();
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.fail_include(id).unwrap();
        session.document.limit_campaign_text_length(6);
        assert!(session.next_request().unwrap_err().is_capacity_exceeded());
    }

    #[test]
    fn rejecting_a_late_resource_failure_preserves_the_supplied_xml() {
        let mut document = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="ready.xml"><xi:fallback><wrong/></xi:fallback></xi:include></r>"#,
    ))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut document, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.supply_xml_str(id, "<kept>value</kept>").unwrap();
        let error = session.fail_include(id).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("XInclude resource has already been supplied")
        );
        session.finish().unwrap();
        let root = document.document_element().unwrap();
        let children: Vec<_> = root.as_node().child_elements().collect();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].local_name(), "kept");
        assert_eq!(children[0].as_node().string_value(), "value");
    }

    #[test]
    fn complete_resources_charge_the_exact_input_length() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="exact" parse="text"/><xi:include href="xml"/></doc>"#)).unwrap();
        let mut engine = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let text = engine.next_request().unwrap().unwrap().0;
        let payload = "x".repeat(XiBudget::MAX_BYTES - 7);
        engine.supply_text(text.id, &payload).unwrap();
        assert_eq!(engine.budget.bytes, payload.len());
        let xml = engine.next_request().unwrap().unwrap().0;
        engine.supply_xml_str(xml.id, "<x></x>").unwrap();
        assert_eq!(engine.budget.bytes, XiBudget::MAX_BYTES);
        engine.finish().unwrap();
    }

    #[test]
    fn pull_event_budget_exhaustion_is_fatal_even_with_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#))
    .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.budget.bytes = XiBudget::MAX_BYTES;
        let mut reader = StringEventReader::from_str("<included/>");
        let err = session.supply_xml_events(id, &mut reader).unwrap_err();
        assert!(err.to_string().contains("size budget exceeded"));
        (session.next_request()).expect_err("expected failure");
        drop(session);
        assert_eq!(doc.cursor_children(root).count(), 1);
        assert_eq!(doc.child_elements(id).count(), 1);
    }

    #[test]
    fn event_weights_account_for_prefixes_attributes_and_namespace_uris() {
        let mut reader = StringEventReader::from_str(
            r#"<p:r xmlns:p="urn:example" p:key="value"><![CDATA[data]]><?go now?></p:r>"#,
        );
        let mut start_weight = None;
        let mut cdata_weight = None;
        let mut pi_weight = None;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            match event {
                XmlEvent::StartElement { .. } => {
                    start_weight = Some(event_weight(&event, reader.interner()));
                }

                XmlEvent::CData(_) => cdata_weight = Some(event_weight(&event, reader.interner())),
                XmlEvent::ProcessingInstruction { .. } => {
                    pi_weight = Some(event_weight(&event, reader.interner()));
                }
                _ => {}
            }
        }
        assert_eq!(start_weight, Some(38));
        assert_eq!(cdata_weight, Some(5));
        assert_eq!(pi_weight, Some(9));

        let mut reader = StringEventReader::from_str("<!DOCTYPE r SYSTEM 'urn:system'><r/>");
        let mut doctype_weight = None;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::Doctype(_)) {
                doctype_weight = Some(event_weight(&event, reader.interner()));
            }
        }
        assert_eq!(doctype_weight, Some(21));
    }

    #[test]
    fn exhausted_include_count_fails_during_discovery_and_poison_session() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"/></r>"#,
        ))
        .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        session.budget.expansions = XiBudget::MAX_EXPANSIONS;
        assert!(
            session
                .next_request()
                .unwrap_err()
                .to_string()
                .contains("expansion budget exceeded")
        );
        assert_eq!(
            session
                .next_request()
                .expect_err("poisoned session")
                .context(),
            Some("XInclude session failed; discard it")
        );
    }

    #[test]
    fn partial_resources_are_reported_until_supplied_or_failed() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><saved/></xi:fallback></xi:include><xi:include href="b.txt" parse="text"><xi:fallback>missing</xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let xml = session.next_request().unwrap().unwrap().0.id;
        session.push_xml(xml, "<x/>", true).unwrap_err();

        session.start_xml(xml).unwrap();
        session.push_xml(xml, "<x", false).unwrap();
        let (partial, continuing) = session.next_request().unwrap().unwrap();
        assert_eq!(partial.id, xml);
        assert!(continuing);
        session.fail_include(xml).unwrap();
        let text = session.next_request().unwrap().unwrap().0.id;
        session.set_resource_uri(text, "resolved.txt").unwrap_err();
        session.push_text(text, "x", true).unwrap_err();
        session.start_text(text).unwrap();
        assert!(session.next_request().unwrap().unwrap().1);
        session.finish().unwrap_err();
    }

    #[test]
    fn failed_partial_resources_activate_both_fallbacks() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><saved/></xi:fallback></xi:include><xi:include href="b.txt" parse="text"><xi:fallback>missing</xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let xml = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(xml).unwrap();
        session.push_xml(xml, "<x", false).unwrap();
        session.fail_include(xml).unwrap();
        let text = session.next_request().unwrap().unwrap().0.id;
        session.start_text(text).unwrap();
        session.fail_include(text).unwrap();
        session.finish().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert_eq!(doc.child_elements(root).count(), 1);
        assert_eq!(doc.resolve(root).unwrap().string_value(), "missing");
    }

    #[test]
    fn chunked_xml_budget_failure_is_fatal_even_with_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><safe/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(id).unwrap();
        session.budget.bytes = XiBudget::MAX_BYTES;
        let err = session.push_xml(id, "<unsafe/>", true).unwrap_err();
        assert!(err.to_string().contains("size budget exceeded"));
        session.next_request().unwrap_err();
        drop(session);
        let children: Vec<_> = doc.child_elements(id).collect();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].local_name(), "fallback");
        assert!(!doc.to_xml_string().unwrap().contains("__xinclude__"));
    }

    #[test]
    fn invalid_request_uses_fallback_without_asking_for_a_resource() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="bad.bin" parse="application/octet-stream"><xi:fallback><safe/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        session.finish().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            doc.local_name(
                doc.child_elements(root)
                    .map(|element| element.as_node().handle())
                    .next()
                    .unwrap()
            ),
            Some("safe")
        );
    }

    #[test]
    fn failed_selection_without_fallback_marks_session_failed() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml" xpointer="element(/1/99)"/></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.supply_xml_str(id, "<included/>").unwrap();
        session.next_request().unwrap_err();
        session.next_request().unwrap_err();
    }

    #[test]
    fn invalid_nested_include_uses_enclosing_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="outer.xml"><xi:fallback><safe/></xi:fallback></xi:include><xi:include href="sibling.xml"/></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let request = session.next_request().unwrap().unwrap().0;
        session
        .supply_xml_str(
            request.id,
            r#"<outer xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="bad" parse="application/octet-stream"/></outer>"#,
        )
        .unwrap();
        let remaining = session.next_request().unwrap().unwrap().0;
        assert_eq!(remaining.href, "sibling.xml");
        session.supply_xml_str(remaining.id, "<sibling/>").unwrap();
        session.finish().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let names: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .map(|child| doc.local_name(child).unwrap())
            .collect();
        assert_eq!(names, ["safe", "sibling"]);
    }

    #[test]
    fn recursive_include_is_fatal_despite_enclosing_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="same.xml"><xi:fallback><safe/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session
        .supply_xml_str(
            id,
            r#"<outer xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="same.xml"/></outer>"#,
        )
        .unwrap();
        let err = session.finish().unwrap_err();
        assert!(
            err.to_string().contains("XInclude inclusion loop detected"),
            "{err}"
        );
    }

    #[test]
    fn failure_inside_active_fallback_does_not_retry_that_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="missing.xml"><xi:fallback><xi:include href="also-missing.xml"/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.fail_include(id).unwrap();
        let child = session.next_request().unwrap().unwrap().0.id;
        assert_ne!(child, id);
        session.fail_include(child).unwrap_err();
        session.next_request().unwrap_err();
    }

    #[test]
    fn fallback_children_remain_hidden_during_partial_xml_and_text_input() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="outer.xml"><xi:fallback><xi:include href="hidden.xml"/></xi:fallback></xi:include><xi:include href="outer.txt" parse="text"><xi:fallback><xi:include href="hidden.txt" parse="text"/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let xml = session.next_request().unwrap().unwrap().0;
        session.start_xml(xml.id).unwrap();
        session.push_xml(xml.id, "<incomplete", false).unwrap();
        assert_eq!(session.next_request().unwrap().unwrap().0.href, "outer.xml");
        session.fail_include(xml.id).unwrap();
        let hidden = session.next_request().unwrap().unwrap().0;
        assert_eq!(hidden.href, "hidden.xml");
        session.supply_xml_str(hidden.id, "<recovered/>").unwrap();
        let text = session.next_request().unwrap().unwrap().0;
        session.start_text(text.id).unwrap();
        assert_eq!(session.next_request().unwrap().unwrap().0.href, "outer.txt");
        session.fail_include(text.id).unwrap();
        let hidden = session.next_request().unwrap().unwrap().0;
        assert_eq!(hidden.href, "hidden.txt");
        session.supply_text(hidden.id, "text").unwrap();
        session.finish().unwrap();
        assert_eq!(
            doc.resolve(
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap()
            )
            .unwrap()
            .string_value(),
            "text"
        );
    }

    #[test]
    fn default_chunk_reader_does_not_request_external_entities() {
        let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="resource.xml"><xi:fallback><safe/></xi:fallback></xi:include></r>"#))
    .unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session
        .supply_xml_str(
            id,
            "<!DOCTYPE included [<!ENTITY remote SYSTEM 'unfetched.ent'>]><included>&remote;</included>",
        )
        .unwrap();
        session.finish().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            doc.local_name(
                doc.child_elements(root)
                    .map(|element| element.as_node().handle())
                    .next()
                    .unwrap()
            ),
            Some("included")
        );
    }

    const GUARDED: &str = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><safe/></xi:fallback></xi:include></r>"#;

    #[test]
    fn chunked_xml_expansion_beyond_the_input_exhausts_the_budget_despite_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(GUARDED)).unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(id).unwrap();
        let resource = format!(
            "<!DOCTYPE a [<!ENTITY e '{}'>]><a>{}</a>",
            "x".repeat(64),
            "&e;".repeat(64)
        );
        session.budget.bytes = XiBudget::MAX_BYTES - resource.len();
        let error = session.push_xml(id, &resource, true).unwrap_err();
        assert!(
            error.to_string().contains("size budget exceeded"),
            "{error}"
        );
        let discarded = session.next_request().unwrap_err();
        assert!(
            discarded.to_string().contains("session failed"),
            "{discarded}"
        );
    }

    #[test]
    fn chunked_xml_name_capacity_failure_is_fatal_despite_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(GUARDED)).unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.start_xml(id).unwrap();
        let names = &mut session.document.interner;
        names.set_capacity_limits(names.len(), usize::MAX);
        let error = session.push_xml(id, "<unseen/>", true).unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
        let discarded = session.next_request().unwrap_err();
        assert!(
            discarded.to_string().contains("session failed"),
            "{discarded}"
        );
    }

    #[test]
    fn splice_capacity_failure_is_fatal_despite_fallback() {
        let mut doc = Document::parse(StringEventReader::from_str(GUARDED)).unwrap();
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::with_fixups());
        let id = session.next_request().unwrap().unwrap().0.id;
        session.supply_xml_str(id, "<a/>").unwrap();
        let holder = session.states[&id].subtree().expect("holder");
        // The base URI fix-up needs the name `base`, which the document does not hold yet.
        let names = &mut session.document.interner;
        names.set_capacity_limits(names.len(), usize::MAX);
        let error = session.next_request().unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
        assert_eq!(session.document.cursor_parent(holder), None);
        let discarded = session.next_request().unwrap_err();
        assert!(
            discarded.to_string().contains("session failed"),
            "{discarded}"
        );
    }

    #[test]
    fn failing_an_unknown_request_is_rejected() {
        let mut doc = Document::parse(StringEventReader::from_str(GUARDED)).unwrap();
        let root = doc.root;
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session.next_request().unwrap().unwrap().0.id;
        let error = session.fail_include(root).unwrap_err();
        assert!(
            error.to_string().contains("unknown XInclude request"),
            "{error}"
        );
        session.supply_xml_str(id, "<kept/>").unwrap();
        session.finish().unwrap();
    }

    #[test]
    fn xpointer_isolation_capacity_failure_on_attribute_text_is_fatal() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'>\
             <xi:include href='part.xml' xpointer='xpointer(//included)'>\
             <xi:fallback><fb/></xi:fallback>\
             </xi:include></r>",
        ))
        .expect("fixture parses");
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session
            .next_request()
            .expect("initial step")
            .expect("include request")
            .0
            .id;
        session
            .supply_xml_str(id, "<included attr='longer-value'/>")
            .expect("supply included XML");
        let holder = session.states[&id].subtree().expect("holder");
        session.document.limit_campaign_text_length(4);
        let error = session
            .next_request()
            .expect_err("attribute text copy must fail isolation capacity");
        assert!(error.is_capacity_exceeded(), "{error}");
        assert_eq!(session.document.cursor_parent(holder), None);
        let discarded = session
            .next_request()
            .expect_err("failed session rejects further polling");
        assert!(
            discarded.to_string().contains("session failed"),
            "{discarded}"
        );

        // Capacity failure while cloning a non-attribute node's own text data is also fatal.
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'>\
             <xi:include href='part.xml' xpointer='xpointer(//included)'>\
             <xi:fallback><fb/></xi:fallback>\
             </xi:include></r>",
        ))
        .expect("fixture parses");
        let mut session = XIncludeEngine::new(&mut doc, XIncludeOptions::default());
        let id = session
            .next_request()
            .expect("initial step")
            .expect("include request")
            .0
            .id;
        session
            .supply_xml_str(id, "<included>longer-text</included>")
            .expect("supply included XML");
        session.document.limit_campaign_text_length(4);
        let error = session
            .next_request()
            .expect_err("text node copy must fail isolation capacity");
        assert!(error.is_capacity_exceeded(), "{error}");
    }
}
