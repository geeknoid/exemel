use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::dom::dtd_metadata::OwnedDtdMetadata;
use crate::dom::event_reader::drive_document_events;
use crate::dom::event_structure::EventStructure;
use crate::dom::filtered_sink::FilteredSink;
use crate::dom::tree_builder::TreeBuilder;
use crate::dom::{Navigator, NavigatorExt, NodeHandle, NodeRef, ReadOnlyDocument};
use crate::reader::PushReader;
use crate::stream::adapters::EventReader;
use crate::{Attribute, Error, Interner, NamespaceBinding, Result, XmlEvent};

use super::event_load_builder::EventLoadBuilder;
use super::event_tape::{Context, EventTape, RecordedEvent};
use super::include_details::IncludeDetails;
use super::inclusion_engine::InclusionEngine;
use super::{
    AttributeCopy, IncludeAttrs, IncludeParseMode, IncludeSelection, ParseMode, ResourceCharge,
    XINCLUDE_NS, XIncludeOptions, XiBudget, xi_check_spec, xi_check_text_chars, xi_error,
};
use alloc::vec;
use core::iter;
use core::mem;

struct Site {
    details: IncludeDetails,
    fallback: Option<(EventTape, Context)>,
    copies: Vec<AttributeCopy>,
    /// The include location: `href` resolved against the base URI.
    location: String,
    resource_uri: String,
    clear_default_namespace: bool,
}

struct Frame {
    input: EventTape,
    output: EventTape,
    contexts: Vec<Context>,
    site: Option<Site>,
    fallback: bool,
}

enum Input {
    Waiting,
    Xml {
        reader: Box<PushReader>,
        input: String,
        tape: EventTape,
        charge: ResourceCharge,
    },
    Text(EventTape),
    Selection {
        document: Box<ReadOnlyDocument>,
        holder: NodeHandle,
        expression: String,
        error: Error,
    },
}

struct Pending {
    site: Site,
    input: Input,
}

pub(in crate::dom) struct EventExpansion<B> {
    sink: FilteredSink<B>,
    frames: Vec<Frame>,
    pending: Option<Pending>,
    /// The check of the expanded events, or `None` if the main document has no inclusion.
    structure: Option<EventStructure>,
    owner: NodeHandle,
    options: XIncludeOptions,
    budget: XiBudget,
    base_uri: Option<String>,
    metadata: OwnedDtdMetadata,
    /// Whether the main document declares XML 1.1.
    xml11: bool,
    started: bool,
}

impl<B> fmt::Debug for EventExpansion<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventExpansion")
            .field("depth", &self.frames.len())
            .field("pending", &self.pending.is_some())
            .finish_non_exhaustive()
    }
}

impl<B: TreeBuilder> EventExpansion<B>
where
    B::Error: Into<Error>,
{
    pub(super) fn new(
        builder: EventLoadBuilder<B>,
        base_uri: Option<String>,
        options: XIncludeOptions,
    ) -> Self {
        let contexts = builder.contexts();
        Self {
            sink: builder.sink,
            frames: vec![Frame {
                input: builder.tape,
                output: EventTape::new(),
                contexts,
                site: None,
                fallback: false,
            }],
            pending: None,
            structure: builder.structure,
            owner: builder.owner,
            options,
            budget: XiBudget::new(),
            base_uri,
            metadata: builder.metadata,
            xml11: builder.xml11,
            started: false,
        }
    }

    fn begin(&mut self) {
        if !self.started {
            self.started = true;
            let frame = self
                .frames
                .first_mut()
                .expect("loading retains its main frame");
            for context in &mut frame.contexts {
                if !context.boundary {
                    context.base = match (self.base_uri.as_deref(), context.base.as_deref()) {
                        (Some(base), Some(relative)) => Some(crate::uri::resolve(base, relative)),
                        (Some(base), None) => Some(String::from(base)),
                        (None, _) => context.base.clone(),
                    };
                }
            }
            frame.contexts.insert(
                0,
                Context {
                    base: self.base_uri.clone(),
                    ..Context::default()
                },
            );
        }
    }

    /// The pending request `id` in `mode`, if its input `accepts`.
    fn pending(
        &mut self,
        id: NodeHandle,
        mode: IncludeParseMode,
        accepts: fn(&Input) -> bool,
    ) -> Result<&mut Pending> {
        self.pending
            .as_mut()
            .filter(|pending| {
                pending.site.details.id == id
                    && pending.site.details.parse == mode
                    && accepts(&pending.input)
            })
            .ok_or_else(|| xi_error("XInclude request is not waiting for this resource"))
    }

    /// The document, holder, and evaluation error of the selection pending at `id`.
    fn pending_selection(
        &self,
        id: NodeHandle,
    ) -> Option<(&ReadOnlyDocument, NodeHandle, &str, &Error)> {
        let pending = self
            .pending
            .as_ref()
            .filter(|pending| pending.site.details.id == id)?;
        let Input::Selection {
            document,
            holder,
            expression,
            error,
        } = &pending.input
        else {
            return None;
        };
        Some((document, *holder, expression, error))
    }

    fn append(&mut self, tape: EventTape) -> Result<()> {
        let parent = self
            .frames
            .last_mut()
            .expect("an inclusion retains its parent");
        if parent.site.is_some() {
            return parent.output.append(tape);
        }
        let structure = self
            .structure
            .as_mut()
            .expect("an inclusion starts the check");
        for record in tape.events {
            structure.push(&record.event, &tape.names)?;
            self.sink
                .push_event(&record.event, &tape.names)
                .map_err(Into::into)?;
            Self::retain(&mut self.sink, &record);
        }
        Ok(())
    }

    fn retain(sink: &mut FilteredSink<B>, record: &RecordedEvent) {
        use crate::sink::Sink as _;
        let kind = match record.event {
            XmlEvent::StartElement { .. } => crate::NodeKind::Element,
            XmlEvent::ProcessingInstruction { .. } => crate::NodeKind::ProcessingInstruction,
            _ => return,
        };
        if let Some(origin) = record.origin.as_deref() {
            sink.event_origin(crate::model::EventOrigin::new(origin), kind);
        }
    }

    fn fallback(&mut self, mut site: Site, error: Error) -> Result<()> {
        if error.is_capacity_exceeded() {
            return Err(error);
        }
        loop {
            if let Some((input, context)) = site.fallback.take() {
                self.frames.push(Frame {
                    input,
                    output: EventTape::new(),
                    contexts: vec![context],
                    site: Some(site),
                    fallback: true,
                });
                return Ok(());
            }
            let Some(Frame {
                site: Some(enclosing),
                ..
            }) = self.frames.pop()
            else {
                return Err(error);
            };
            site = enclosing;
        }
    }

    fn supplied(&mut self, pending: Pending, input: EventTape) {
        let context = Context {
            base: Some(pending.site.resource_uri.clone()),
            ..Context::default()
        };
        self.frames.push(Frame {
            input,
            output: EventTape::new(),
            contexts: vec![context],
            site: Some(pending.site),
            fallback: false,
        });
    }

    fn finish_resource(&mut self, frame: Frame) -> Result<()> {
        let mut site = frame
            .site
            .expect("resource frames retain their inclusion site");
        if frame.fallback {
            return self.append(frame.output);
        }
        if let Some(pointer) = site.details.xpointer.as_deref() {
            let document = super::event_fixups::selection_document(
                &frame.output,
                &site.resource_uri,
                &self.metadata,
            )?;
            let holder = NavigatorExt::document_element(&document)
                .expect("the selection container exists")
                .as_node()
                .handle();
            let root =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "holder is the document_element handle just obtained from this same immutably held ReadOnlyDocument.")]
            Navigator::resolve(&document, holder)?;
            match super::selection::resolve(root, pointer) {
                Ok(nodes) => {
                    let mut tape = super::event_fixups::selected_events(
                        EventTape::new(),
                        &document,
                        holder,
                        &nodes,
                        self.options.lang_fixup,
                    )?;
                    super::event_fixups::apply(
                        &mut tape,
                        &site.resource_uri,
                        self.options,
                        site.details.set_xml_id.as_deref(),
                        &site.copies,
                        site.clear_default_namespace,
                    )?;
                    return self.append(tape);
                }
                Err(error) => {
                    if let Some(expression) = pointer
                        .strip_prefix("xpointer(")
                        .and_then(|s| s.strip_suffix(')'))
                    {
                        self.pending = Some(Pending {
                            input: Input::Selection {
                                document: Box::new(document),
                                holder,
                                expression: expression.trim().to_string(),
                                error,
                            },
                            site,
                        });
                        return Ok(());
                    }
                    return self.fallback(site, error);
                }
            }
        }
        let mut tape = frame.output;
        super::event_fixups::apply(
            &mut tape,
            &site.resource_uri,
            self.options,
            site.details.set_xml_id.as_deref(),
            &site.copies,
            site.clear_default_namespace,
        )?;
        // A successful resource no longer needs its fallback or its acquisition input.
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "site is not read again and drops at this function's return; clearing its fallback here only releases that unused private tape earlier.")]
        site.fallback = None;
        self.append(tape)
    }

    fn discover(
        &self,
        frame: &mut Frame,
        (attributes, namespaces): XiElement<'_, '_>,
        origin: Option<&str>,
    ) -> Result<(Site, Option<Error>)> {
        let names = &frame.input.names;
        let context = Context::child(frame.contexts.last(), attributes, namespaces, names, origin);
        let attr = |local| {
            attributes
                .iter()
                .find(|attr| {
                    attr.expanded.namespace.is_none() && names.resolve(attr.expanded.local) == local
                })
                .map(|attr| attr.value.as_str().to_string())
        };
        let attrs = IncludeAttrs {
            href: attr("href"),
            parse: attr("parse").unwrap_or_else(|| String::from("application/xml")),
            xpointer: attr("xpointer"),
            fragid: attr("fragid"),
            set_xml_id: attr("set-xml-id"),
            accept: attr("accept"),
            accept_language: attr("accept-language"),
        };
        let validation = xi_check_spec(&attrs.spec()).map(|(_, mode)| mode);
        let details = IncludeDetails {
            id: self.owner.with_index(
                u32::try_from(self.budget.expansions).expect("the expansion budget fits u32"),
            ),
            href: attrs.href.clone().unwrap_or_default(),
            base_uri: context.base.clone(),
            parse: if matches!(validation, Ok(ParseMode::Text)) {
                IncludeParseMode::Text
            } else {
                IncludeParseMode::Xml
            },
            xpointer: attrs.spec().effective_xpointer().map(String::from),
            accept: attrs.accept,
            accept_language: attrs.accept_language,
            set_xml_id: attrs.set_xml_id,
        };
        let copies = super::event_fixups::attribute_copies(attributes, names);
        let fallback = Self::take_fallback(frame, &context)?;
        let resolved = details.resolved_uri();
        let mut error = validation.err();
        if error.is_none()
            && (
                // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "xi_check_spec already accepted href and rejects all its control characters.")]
                details
                    .base_uri
                    .as_deref()
                    .is_some_and(crate::uri::has_control_characters)
                    || crate::uri::has_control_characters(&resolved)
            )
        {
            error = Some(xi_error("xi:include base URI contains control characters"));
        }
        let location = crate::uri::normalize_location(&resolved).into_owned();
        if error.is_none()
            && self
                .frames
                .iter()
                .chain(iter::once(&*frame))
                .filter(|frame| !frame.fallback)
                .filter_map(|frame| frame.site.as_ref())
                .any(|site| site.location == location && site.details.xpointer == details.xpointer)
        {
            return Err(xi_error("XInclude inclusion loop detected"));
        }
        Ok((
            Site {
                details,
                fallback,
                copies,
                resource_uri: resolved,
                location,
                clear_default_namespace: frame.contexts.last().is_some_and(|context| {
                    context
                        .namespaces
                        .iter()
                        .any(|(prefix, uri)| prefix.is_none() && !uri.is_empty())
                }),
            },
            error,
        ))
    }

    fn take_fallback(frame: &mut Frame, context: &Context) -> Result<Option<(EventTape, Context)>> {
        let names = &frame.input.names;
        let mut depth = 1usize;
        let mut fallback = None;
        while let Some(record) = frame.input.events.pop_front() {
            if depth == 1
                && fallback.is_none()
                && let Some((attributes, namespaces)) = xi_element(&record.event, names, "fallback")
            {
                let mut fallback_context =
                    context.enter(attributes, namespaces, names, record.origin.as_deref());
                let mut tape = EventTape::new();
                let mut nested = 1usize;
                while let Some(child) = frame.input.events.pop_front() {
                    match child.event {
                        XmlEvent::StartElement { .. } => nested += 1,
                        XmlEvent::EndElement { .. } => nested -= 1,
                        _ => {}
                    }
                    if nested == 0 {
                        break;
                    }
                    tape.push_record(child, names)?;
                }
                let enclosing = frame
                    .contexts
                    .last()
                    .map_or(&[][..], |enclosing| enclosing.namespaces.as_slice());
                super::event_fixups::inherit_namespaces(
                    &mut tape,
                    &fallback_context.namespaces,
                    enclosing,
                )?;
                // The content replaces the include, so its top level is in the enclosing scope,
                // and its top-level elements now declare the other bindings themselves.
                fallback_context.namespaces = enclosing.to_vec();
                fallback = Some((tape, fallback_context));
                continue;
            }
            match record.event {
                XmlEvent::StartElement { .. } => depth += 1,
                XmlEvent::EndElement { .. } => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        Ok(fallback)
    }
}

/// The attributes and namespace declarations of an `XInclude` element.
type XiElement<'e, 'a> = (&'e [Attribute<'a>], &'e [NamespaceBinding]);

/// The parts of `event` if it starts the `XInclude` element named `local`.
fn xi_element<'e, 'a>(
    event: &'e XmlEvent<'a>,
    names: &Interner,
    local: &str,
) -> Option<XiElement<'e, 'a>> {
    match event {
        XmlEvent::StartElement {
            expanded,
            attributes,
            namespaces,
            ..
        } if expanded
            .namespace
            .is_some_and(|uri| names.resolve(uri) == XINCLUDE_NS)
            && names.resolve(expanded.local) == local =>
        {
            Some((attributes, namespaces))
        }
        _ => None,
    }
}

impl<B: TreeBuilder> InclusionEngine for EventExpansion<B>
where
    B::Error: Into<Error>,
{
    type Output = B::Document;

    fn into_output(self) -> Result<Self::Output> {
        if let Some(structure) = &self.structure {
            structure.finish()?;
        }
        Ok(self.sink.into_inner().finish_tree(false))
    }

    fn set_base_uri(&mut self, uri: String) -> Result<()> {
        self.sink.inner_mut().set_base_uri(Some(uri.clone()));
        self.base_uri = Some(uri);
        Ok(())
    }

    fn set_resource_uri(&mut self, id: NodeHandle, uri: String) -> Result<()> {
        self.pending(id, IncludeParseMode::Xml, |_| true)?
            .site
            .resource_uri = uri;
        Ok(())
    }

    fn next_request(&mut self) -> Result<Option<(IncludeDetails, bool)>> {
        self.begin();
        loop {
            if let Some(pending) = &self.pending {
                return Ok(Some((
                    pending.site.details.clone(),
                    matches!(pending.input, Input::Xml { .. } | Input::Text(_)),
                )));
            }
            let Some(frame) = self.frames.last_mut() else {
                return Ok(None);
            };
            let Some(record) = frame.input.events.pop_front() else {
                let frame = self.frames.pop().expect("the last frame exists");
                if frame.site.is_some() {
                    self.finish_resource(frame)?;
                }
                continue;
            };
            if let Some(element) = xi_element(&record.event, &frame.input.names, "include") {
                let mut frame = self.frames.pop().expect("the last frame exists");
                self.budget.depth = self.frames.len();
                self.budget.enter()?;
                self.budget.leave();
                let (site, error) = self.discover(&mut frame, element, record.origin.as_deref())?;
                self.frames.push(frame);
                if let Some(error) = error {
                    self.fallback(site, error)?;
                } else {
                    self.pending = Some(Pending {
                        site,
                        input: Input::Waiting,
                    });
                }
                continue;
            }
            let resource = frame.site.is_some();
            if !resource {
                self.structure
                    .as_mut()
                    .expect("an inclusion starts the check")
                    .push(&record.event, &frame.input.names)?;
                self.sink
                    .push_event(&record.event, &frame.input.names)
                    .map_err(Into::into)?;
                Self::retain(&mut self.sink, &record);
            }
            match &record.event {
                XmlEvent::StartElement {
                    attributes,
                    namespaces,
                    ..
                } => {
                    let context = Context::child(
                        frame.contexts.last(),
                        attributes,
                        namespaces,
                        &frame.input.names,
                        record.origin.as_deref(),
                    );
                    frame.contexts.push(context);
                }
                XmlEvent::EndElement { .. } => {
                    frame.contexts.pop();
                }
                _ => {}
            }
            if resource
                && !matches!(
                    record.event,
                    XmlEvent::StartDocument { .. } | XmlEvent::EndDocument | XmlEvent::Doctype(_)
                )
            {
                frame.output.push_record(record, &frame.input.names)?;
            }
        }
    }

    fn selection(&self, id: NodeHandle) -> Option<IncludeSelection<'_>> {
        let (document, holder, expression, _) = self.pending_selection(id)?;
        let source: &(dyn Navigator + 'static) = document;
        Some(IncludeSelection::new(
            NodeRef::new(source, holder),
            expression,
        ))
    }

    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Without supplying the selection, inclusion remains pending indefinitely.")]
    fn supply_selection(&mut self, id: NodeHandle, nodes: Option<Vec<NodeHandle>>) -> Result<()> {
        // Only a selecting request, which owns this engine until it answers, calls this method.
        let (document, holder, _, error) = self
            .pending_selection(id)
            .expect("a selecting request answers the selection pending at its inclusion");
        let result = nodes.ok_or_else(|| error.clone()).and_then(|nodes| {
            let root =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The Selection state stores this same immutable ReadOnlyDocument's document-element handle, constructed together in finish_resource; no mutation or provider call can invalidate it while the selecting request owns the engine.")]
            Navigator::resolve(document, holder)?;
            super::selection::check(root, &nodes)?;
            super::event_fixups::selected_events(
                EventTape::new(),
                document,
                holder,
                &nodes,
                self.options.lang_fixup,
            )
        });
        let pending = self
            .pending
            .take()
            .expect("the pending request was checked");
        match result {
            Ok(mut tape) => {
                super::event_fixups::apply(
                    &mut tape,
                    &pending.site.resource_uri,
                    self.options,
                    pending.site.details.set_xml_id.as_deref(),
                    &pending.site.copies,
                    pending.site.clear_default_namespace,
                )?;
                self.append(tape)
            }
            Err(error) => self.fallback(pending.site, error),
        }
    }

    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Without supplying input, inclusion remains pending indefinitely.")]
    fn supply_xml_events<'e, R: EventReader<'e> + ?Sized>(
        &mut self,
        id: NodeHandle,
        reader: &mut R,
    ) -> Result<()> {
        let pending = self.pending(id, IncludeParseMode::Xml, |_| true)?;
        if !matches!(pending.input, Input::Waiting) {
            return Err(xi_error("XInclude request is not waiting for XML events"));
        }
        let pending = self
            .pending
            .take()
            .expect("the pending request was checked");
        let mut tape = EventTape::new();
        let mut exhausted = false;
        let result = drive_document_events(reader, |event, names, origin| {
            if let Err(error) = self.budget.charge(super::event_weight(event, names)) {
                exhausted = true;
                return Err(error);
            }
            tape.push(event, names, origin.map(|origin| origin.base_uri()))
        });
        match result {
            Ok(()) => {
                self.supplied(pending, tape);
                Ok(())
            }
            Err(error) if exhausted => Err(error),
            Err(error) => self.fallback(pending.site, error),
        }
    }

    fn supply_xml_str(&mut self, id: NodeHandle, xml: &str) -> Result<()> {
        self.start_xml(id)?;
        self.push_xml(id, xml, true)
    }

    fn start_xml(&mut self, id: NodeHandle) -> Result<()> {
        let reader = Box::new(PushReader::with_options(&self.options.reader_options()));
        self.pending(id, IncludeParseMode::Xml, |input| {
            matches!(input, Input::Waiting)
        })?
        .input = Input::Xml {
            reader,
            input: String::new(),
            tape: EventTape::new(),
            charge: ResourceCharge::default(),
        };
        Ok(())
    }

    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Without pushing XML, inclusion remains pending indefinitely.")]
    fn push_xml(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        let Some(Pending {
            input:
                Input::Xml {
                    reader,
                    input,
                    tape,
                    charge,
                },
            ..
        }) = self
            .pending
            .as_mut()
            .filter(|pending| pending.site.details.id == id)
        else {
            return Err(xi_error(
                "XInclude request is not waiting for this resource",
            ));
        };
        charge.input(&mut self.budget, chunk.len())?;
        input.push_str(chunk);
        let mut exhausted = false;
        let budget = &mut self.budget;
        let result = super::read_included_xml(reader, input, complete, |event, names| {
            if let Err(error) = charge.event(budget, event, names) {
                exhausted = true;
                return Err(error);
            }
            tape.push(event, names, None)
        });
        match result {
            Ok(true) => {
                let tape = mem::replace(tape, EventTape::new());
                let pending = self
                    .pending
                    .take()
                    .expect("the pending request was checked");
                self.supplied(pending, tape);
                Ok(())
            }
            Ok(false) => {
                let consumed = reader.consumed();
                reader.release_consumed(input, consumed);
                input.drain(..consumed);
                Ok(())
            }
            Err(error) => {
                let pending = self
                    .pending
                    .take()
                    .expect("the pending request was checked");
                if exhausted {
                    Err(error)
                } else {
                    self.fallback(pending.site, error)
                }
            }
        }
    }

    fn supply_text(&mut self, id: NodeHandle, text: &str) -> Result<()> {
        self.start_text(id)?;
        self.push_text(id, text, true)
    }

    fn start_text(&mut self, id: NodeHandle) -> Result<()> {
        self.pending(id, IncludeParseMode::Text, |input| {
            matches!(input, Input::Waiting)
        })?
        .input = Input::Text(EventTape::new());
        Ok(())
    }

    fn push_text(&mut self, id: NodeHandle, chunk: &str, complete: bool) -> Result<()> {
        let Some(Pending {
            input: Input::Text(tape),
            ..
        }) = self
            .pending
            .as_mut()
            .filter(|pending| pending.site.details.id == id)
        else {
            return Err(xi_error(
                "XInclude request is not waiting for this resource",
            ));
        };
        self.budget.charge(chunk.len())?;
        xi_check_text_chars(chunk, self.xml11)?;
        if !chunk.is_empty() {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This pushes only Text with no atoms; the empty name-import set cannot fail admission.")]
            tape.push(
                &XmlEvent::Text(crate::XmlText::from(chunk)),
                &Interner::new(),
                None,
            )?;
        }
        if complete {
            let tape = mem::replace(tape, EventTape::new());
            self.pending = None;
            self.append(tape)
        } else {
            Ok(())
        }
    }

    // #[gamma::skip(fn_value.ok, tag = "outofmem", reason = "Without recording failure, inclusion repeats and grows without bound.")]
    fn fail_include(&mut self, id: NodeHandle) -> Result<()> {
        // A selecting request answers through `supply_selection`, so only a resource request,
        // which owns this engine until it answers, calls this method.
        let pending = self
            .pending
            .take()
            .filter(|pending| {
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "The answer-once resource request retains this exact pending ID; selecting requests use supply_selection instead, as required by the sealed inclusion protocol.")]
                pending.site.details.id == id && !matches!(pending.input, Input::Selection { .. })
            })
            .expect("a resource request answers the resource pending at its inclusion");
        self.fallback(
            pending.site,
            xi_error("xi:include resource could not be resolved"),
        )
    }
}

#[cfg(all(test, feature = "std", feature = "readwrite-dom"))]
mod campaign_tests {
    #![expect(clippy::unwrap_used, reason = "regression assertions")]
    use super::*;
    use crate::dom::DocumentFilter;
    use crate::dom::document_sink::DocumentSink;
    use alloc::format;
    use alloc::vec;

    fn tape(xml: &str) -> EventTape {
        let mut reader = PushReader::with_options(&crate::stream::ReaderOptions::default());
        let mut tape = EventTape::new();
        super::super::read_included_xml(&mut reader, xml, true, |event, names| {
            tape.push(event, names, None)
        })
        .unwrap();
        tape
    }

    fn frame(xml: &str) -> (Frame, XmlEvent<'static>) {
        let mut input = tape(xml);
        let include = loop {
            let record = input.events.pop_front().unwrap();
            if xi_element(&record.event, &input.names, "include").is_some() {
                break record.event;
            }
        };
        (
            Frame {
                input,
                output: EventTape::new(),
                contexts: Vec::new(),
                site: None,
                fallback: false,
            },
            include,
        )
    }

    fn engine(xml: &str) -> EventExpansion<DocumentSink> {
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).unwrap();
        let mut reader = PushReader::with_options(&crate::stream::ReaderOptions::default());
        super::super::read_included_xml(&mut reader, xml, true, |event, names| {
            builder.push(event, names, None)
        })
        .unwrap();
        EventExpansion::new(builder, None, XIncludeOptions::default())
    }

    fn discover(
        engine: &EventExpansion<DocumentSink>,
        frame: &mut Frame,
        event: &XmlEvent<'_>,
        origin: Option<&str>,
    ) -> Result<(Site, Option<Error>)> {
        let element = xi_element(event, &frame.input.names, "include").unwrap();
        engine.discover(frame, element, origin)
    }

    fn empty_engine() -> EventExpansion<DocumentSink> {
        let mut result =
            engine("<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='seed'/></r>");
        result.frames.clear();
        result
    }

    #[test]
    fn event_budget_exhaustion_is_fatal_even_when_the_include_has_a_fallback() {
        let resource = format!(
            "<!DOCTYPE leaf [<!ENTITY a '{}'><!ENTITY b '{}'>]><leaf>&b;</leaf>",
            "x".repeat(32),
            "&a;".repeat(32),
        );
        assert!(resource.len() < 512);
        for event_input in [false, true] {
            let mut expansion = engine(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'><xi:fallback><backup/></xi:fallback></xi:include></r>",
            );
            let id = expansion.next_request().unwrap().unwrap().0.id;
            expansion.budget.charge(XiBudget::MAX_BYTES - 512).unwrap();
            let result = if event_input {
                let mut reader = crate::stream::adapters::StringEventReader::from_str(&resource);
                expansion.supply_xml_events(id, &mut reader)
            } else {
                expansion.start_xml(id).unwrap();
                expansion.push_xml(id, &resource, true)
            };
            assert_eq!(
                result
                    .expect_err("an expansion limit must not select fallback")
                    .context(),
                Some("XInclude expansion size budget exceeded")
            );
        }
    }

    #[test]
    fn incremental_xml_admits_the_exact_remaining_resource_budget_and_rejects_one_byte_less() {
        let resource = "<leaf></leaf>";
        for remaining in [resource.len() - 1, resource.len()] {
            let mut expansion = engine(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
            );
            let id = expansion.next_request().unwrap().unwrap().0.id;
            expansion
                .budget
                .charge(XiBudget::MAX_BYTES - remaining)
                .unwrap();
            expansion.start_xml(id).unwrap();
            let result = expansion.push_xml(id, resource, true);
            if remaining < resource.len() {
                assert_eq!(
                    result
                        .expect_err("the final byte exceeds the allowance")
                        .context(),
                    Some("XInclude expansion size budget exceeded")
                );
            } else {
                result.expect("the complete resource fits exactly");
                assert!(expansion.next_request().unwrap().is_none());
                let document = expansion.into_output().unwrap();
                assert_eq!(
                    document
                        .document_element()
                        .unwrap()
                        .as_node()
                        .child_elements()
                        .next()
                        .unwrap()
                        .local_name(),
                    "leaf"
                );
            }
        }
    }

    #[test]
    fn discovery_discriminates_qualified_attributes_and_both_control_sources() {
        let engine = empty_engine();
        let (mut frame, event) = frame(
            "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' xmlns:p='urn:p' p:href='wrong' href='right'/>",
        );
        let (site, error) = discover(&engine, &mut frame, &event, None).unwrap();
        assert_eq!(site.details.href, "right");
        assert!(error.is_none());
        for (href, origin) in [
            ("https://example.com/safe", Some("bad\nbase")),
            ("https://example.com/bad&#10;location", None),
        ] {
            let xml =
                format!("<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='{href}'/>");
            let (mut frame, event) = self::frame(&xml);
            let (_, error) = discover(&engine, &mut frame, &event, origin).unwrap();
            assert!(error.unwrap().to_string().contains("control characters"));
        }
    }

    #[test]
    fn validation_precedes_loops_and_different_pointers_do_not_loop() {
        let mut engine = empty_engine();
        let (mut previous, event) = frame(
            "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='same' xpointer='element(/1)'/>",
        );
        let (site, _) = discover(&engine, &mut previous, &event, None).unwrap();
        previous.site = Some(site);
        engine.frames.push(previous);
        let (mut current, event) = frame(
            "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='same' xpointer='element(/2)'/>",
        );
        let _site = discover(&engine, &mut current, &event, None).unwrap();
        let (mut current, event) = frame(
            "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='same' parse='unsupported' xpointer='element(/1)'/>",
        );
        let (_, error) = discover(&engine, &mut current, &event, None).unwrap();
        assert!(error.unwrap().to_string().contains("unsupported"));
    }

    #[test]
    fn only_the_first_direct_fallback_is_selected() {
        let engine = empty_engine();
        let (mut frame, event) = frame(
            "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='missing'><wrapper><xi:fallback><nested/></xi:fallback></wrapper><xi:fallback><first/></xi:fallback><xi:fallback><second/></xi:fallback></xi:include>",
        );
        let (site, error) = discover(&engine, &mut frame, &event, None).unwrap();
        assert!(error.is_none());
        let (fallback, _) = site.fallback.unwrap();
        let locals: Vec<_> = fallback
            .events
            .iter()
            .filter_map(|record| match &record.event {
                XmlEvent::StartElement { name, .. } => Some(fallback.names.resolve(name.local)),
                _ => None,
            })
            .collect();
        assert_eq!(locals, ["first"]);
    }

    #[test]
    fn fallback_recording_and_namespace_inheritance_propagate_name_capacity_errors() {
        let engine = empty_engine();
        for content in ["<fresh/>", "<xml/>"] {
            let xml = format!(
                "<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' xmlns:p='urn:p' href='missing'><xi:fallback>{content}</xi:fallback></xi:include>"
            );
            let (mut frame, event) = self::frame(&xml);
            let error = EventTape::with_campaign_name_limit(Interner::new().len(), || {
                discover(&engine, &mut frame, &event, None)
            })
            .err()
            .unwrap();
            assert!(error.is_capacity_exceeded(), "{content}: {error}");
        }
    }

    #[test]
    fn main_frame_does_not_retain_an_unused_output_tape_and_restores_budget_depth() {
        let mut engine = engine(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='first' parse='text'/><after/><xi:include href='second' parse='text'/></r>",
        );
        let (first, _) = engine.next_request().unwrap().unwrap();
        assert_eq!(engine.budget.depth, 0);
        engine.supply_text(first.id, "").unwrap();
        let (second, _) = engine.next_request().unwrap().unwrap();
        assert_eq!(second.href, "second");
        assert!(engine.frames[0].output.events.is_empty());
        assert_eq!(engine.budget.depth, 0);
    }

    #[test]
    fn main_frame_capacity_errors_and_origins_survive_the_resume_boundary() {
        let xml = "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='first' parse='text'/><after/></r>";
        let mut limited = engine(xml);
        let (first, _) = limited.next_request().unwrap().unwrap();
        limited.supply_text(first.id, "").unwrap();
        let doc = &mut limited.sink.inner_mut().doc;
        doc.limit_campaign_nodes(doc.nodes.len());
        assert!(limited.next_request().unwrap_err().is_capacity_exceeded());

        let mut retained = engine(xml);
        let frame = &mut retained.frames[0];
        let names = &frame.input.names;
        for record in &mut frame.input.events {
            if matches!(&record.event, XmlEvent::StartElement { name, .. } if names.resolve(name.local) == "after")
            {
                record.origin = Some(String::from("https://example.com/entity"));
            }
        }
        let (first, _) = retained.next_request().unwrap().unwrap();
        retained.supply_text(first.id, "").unwrap();
        assert!(retained.next_request().unwrap().is_none());
        let doc = retained.into_output().unwrap();
        let after = doc
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        assert_eq!(after.entity_origin(), Some("https://example.com/entity"));
    }

    #[test]
    fn resource_output_tapes_propagate_name_capacity_errors() {
        let mut engine = empty_engine();
        let (mut parent, event) =
            frame("<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='resource'/>");
        let (site, _) = discover(&engine, &mut parent, &event, None).unwrap();
        let mut output = EventTape::new();
        output
            .names
            .set_capacity_limits(output.names.len(), usize::MAX);
        engine.frames.push(Frame {
            input: tape("<fresh/>"),
            output,
            contexts: Vec::new(),
            site: Some(site),
            fallback: false,
        });
        engine.started = true;
        assert!(engine.next_request().unwrap_err().is_capacity_exceeded());
    }

    #[test]
    fn expansion_begins_once_and_root_includes_inherit_the_document_base() {
        let mut engine =
            engine("<xi:include xmlns:xi='http://www.w3.org/2001/XInclude' href='resource'/>");
        engine
            .set_base_uri(String::from("https://example.test/base/"))
            .unwrap();
        let (request, _) = engine.next_request().unwrap().unwrap();
        assert_eq!(request.resolved_uri(), "https://example.test/base/resource");
        assert!(format!("{engine:?}").contains("pending: true"));
        assert_eq!(engine.next_request().unwrap().unwrap().0.id, request.id);
        engine.supply_xml_str(request.id, "<included/>").unwrap();
        assert!(engine.next_request().unwrap().is_none());
        assert!(engine.next_request().unwrap().is_none());
        assert!(format!("{engine:?}").contains("pending: false"));
        let document = engine.into_output().unwrap();
        assert_eq!(
            document.base_uri.as_deref(),
            Some("https://example.test/base/")
        );
    }

    #[test]
    fn event_origins_are_base_boundaries_and_empty_defaults_do_not_need_another_undeclaration() {
        let mut engine = engine(
            "<r xmlns='' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
        );
        engine.frames[0].contexts[0].base = Some(String::from("entity/"));
        engine.frames[0].contexts[0].boundary = true;
        engine
            .set_base_uri(String::from("https://main.test/"))
            .unwrap();
        let (request, _) = engine.next_request().unwrap().unwrap();
        assert_eq!(request.base_uri.as_deref(), Some("entity/"));
        assert!(
            !engine
                .pending
                .as_ref()
                .unwrap()
                .site
                .clear_default_namespace
        );
    }

    #[test]
    fn pending_helpers_reject_other_identities_absent_selections_and_missing_resources() {
        let mut engine = engine(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
        );
        assert!(engine.pending_selection(engine.owner).is_none());
        let (request, _) = engine.next_request().unwrap().unwrap();
        let other = request
            .id
            .with_index(u32::try_from(request.id.index() + 1).unwrap());
        assert_eq!(
            engine
                .set_resource_uri(other, String::from("other"))
                .unwrap_err()
                .context(),
            Some("XInclude request is not waiting for this resource")
        );
        assert!(engine.pending_selection(other).is_none());
        assert_eq!(
            engine
                .supply_xml_events(
                    other,
                    &mut crate::stream::adapters::StringEventReader::from_str("<resource/>"),
                )
                .unwrap_err()
                .context(),
            Some("XInclude request is not waiting for this resource"),
        );
        assert_eq!(
            engine
                .pending(request.id, IncludeParseMode::Text, |_| true)
                .err()
                .unwrap()
                .context(),
            Some("XInclude request is not waiting for this resource")
        );
        engine
            .set_resource_uri(request.id, String::from("correct"))
            .unwrap();
    }

    #[test]
    fn a_started_xml_resource_cannot_be_started_again_or_lose_its_buffered_prefix() {
        let mut engine = engine(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
        );
        let id = engine.next_request().unwrap().unwrap().0.id;
        engine.start_xml(id).unwrap();
        engine.push_xml(id, "<included>", false).unwrap();
        assert_eq!(
            engine.start_xml(id).unwrap_err().context(),
            Some("XInclude request is not waiting for this resource")
        );
        engine.push_xml(id, "retained</included>", true).unwrap();
        assert!(engine.next_request().unwrap().is_none());
        let document = engine.into_output().unwrap();
        assert!(
            document
                .to_xml_string()
                .unwrap()
                .contains(">retained</included>")
        );
    }

    #[test]
    fn incomplete_main_event_prefix_is_rejected_when_expansion_output_is_finished() {
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).unwrap();
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
        );
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::EndElement { name, .. } if reader.interner().resolve(name.local) == "r")
            {
                break;
            }
            builder.push(&event, reader.interner(), None).unwrap();
        }
        let mut engine = builder
            .finish(None, None, XIncludeOptions::default())
            .unwrap();
        let id = engine.next_request().unwrap().unwrap().0.id;
        engine.supply_xml_str(id, "<included/>").unwrap();
        assert!(engine.next_request().unwrap().is_none());
        assert_eq!(
            engine.into_output().unwrap_err().category(),
            crate::Error::unexpected_eof(crate::Position::START).category()
        );
    }

    #[test]
    fn automatic_and_caller_selections_return_post_recording_base_fixup_failures() {
        for caller in [false, true] {
            let pointer = if caller {
                "xpointer(//included)"
            } else {
                "element(/1)"
            };
            let xml = format!(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' xpointer='{pointer}' set-xml-id='retained-id'/></r>"
            );
            let mut expansion = engine(&xml);
            let id = expansion.next_request().unwrap().unwrap().0.id;
            expansion.supply_xml_str(id, "<included/>").unwrap();
            let result = if caller {
                let id = expansion.next_request().unwrap().unwrap().0.id;
                let selection = expansion.selection(id).unwrap();
                assert_eq!(selection.holder().local_name(), Some("__xinclude__"));
                let node = selection.holder().first_child().unwrap().handle();
                EventTape::with_campaign_name_limit(6, || {
                    expansion.supply_selection(id, Some(vec![node]))
                })
            } else {
                EventTape::with_campaign_name_limit(6, || expansion.next_request().map(|_| ()))
            };
            assert!(result.unwrap_err().is_capacity_exceeded());
        }
    }

    #[test]
    fn selecting_resource_documents_propagates_identity_and_selected_name_admission_failures() {
        for identity in [false, true] {
            let mut engine = engine(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource' xpointer='element(/1)'/></r>",
            );
            let (request, _) = engine.next_request().unwrap().unwrap();
            engine.supply_xml_str(request.id, "<included/>").unwrap();
            let result = if identity {
                crate::dom::doc_tag::DocTag::with_identity_exhausted(|| engine.next_request())
            } else {
                EventTape::with_campaign_name_limit(Interner::new().len(), || engine.next_request())
            };
            assert!(result.unwrap_err().is_capacity_exceeded());
        }
    }

    #[test]
    fn appending_expanded_resources_returns_sink_errors_and_keeps_each_origin() {
        for limited in [false, true] {
            let mut engine = engine(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
            );
            let (request, _) = engine.next_request().unwrap().unwrap();
            engine
                .supply_xml_str(request.id, "<included/><?work data?>")
                .unwrap();
            let frame = engine.frames.last_mut().unwrap();
            for record in &mut frame.input.events {
                if matches!(
                    record.event,
                    XmlEvent::StartElement { .. } | XmlEvent::ProcessingInstruction { .. }
                ) {
                    record.origin = Some(String::from("https://entity.test/source"));
                }
            }
            if limited {
                let document = &mut engine.sink.inner_mut().doc;
                document.limit_campaign_nodes(document.nodes.len());
                assert!(engine.next_request().unwrap_err().is_capacity_exceeded());
            } else {
                assert!(engine.next_request().unwrap().is_none());
                let document = engine.into_output().unwrap();
                let included = document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .first_child()
                    .unwrap();
                assert_eq!(included.entity_origin(), Some("https://entity.test/source"));
                let instruction = included.next_sibling().unwrap();
                assert_eq!(instruction.kind(), crate::NodeKind::ProcessingInstruction);
                assert_eq!(
                    instruction.entity_origin(),
                    Some("https://entity.test/source")
                );
            }
        }
    }

    #[test]
    fn resumed_expansion_preserves_non_include_xinclude_names_and_unqualified_include_elements() {
        let mut engine = engine(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='real'/><xi:other/><include href='kept'/></r>",
        );
        let (request, _) = engine.next_request().unwrap().unwrap();
        assert_eq!(request.href, "real");
        engine.supply_xml_str(request.id, "<included/>").unwrap();
        assert!(engine.next_request().unwrap().is_none());
        let document = engine.into_output().unwrap();
        let children: Vec<_> = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| {
                (
                    node.namespace_uri().map(String::from),
                    String::from(node.local_name()),
                )
            })
            .collect();
        assert_eq!(
            children,
            [
                (None, String::from("included")),
                (Some(String::from(XINCLUDE_NS)), String::from("other")),
                (None, String::from("include")),
            ]
        );
    }
}
