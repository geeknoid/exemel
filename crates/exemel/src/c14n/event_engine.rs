//! Internal whole-document canonicalization from XML events.

use alloc::vec::Vec;
use core::num::NonZeroUsize;

use super::chunk_output::{Buffer, ChunkOutput};
use crate::c14n::namespace_scope::{NamespaceStack, should_render};
use crate::c14n::serializer::{self, Escape, Token, Tokens};
use crate::c14n::{CanonicalizationEngine, CanonicalizerError};
use crate::{Atom, ExpandedName, Interner, QName, XmlEvent};
use core::mem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Start,
    BeforeRoot,
    InRoot,
    AfterRoot,
    Done,
}

#[derive(Debug)]
struct Frame {
    name: QName,
    expanded: ExpandedName,
    scope_mark: usize,
    rendered_mark: usize,
}

#[derive(Debug)]
enum Source {
    Atom(Atom),
    Attribute(usize),
    NamespaceUri(Atom),
    Text,
    Comment,
    PiTarget,
    PiData,
}

impl Source {
    fn text<'a>(&self, event: &'a XmlEvent<'_>, interner: &'a Interner) -> Option<&'a str> {
        match self {
            Self::Atom(atom) | Self::NamespaceUri(atom) => Some(interner.resolve(*atom)),
            Self::Attribute(index) => match event {
                XmlEvent::StartElement { attributes, .. } => attributes
                    .get(*index)
                    .map(|attribute| attribute.value.as_str()),
                _ => None,
            },
            Self::Text => match event {
                XmlEvent::Text(value) | XmlEvent::CData(value) => Some(value.as_str()),
                _ => None,
            },
            Self::Comment => match event {
                XmlEvent::Comment(value) => Some(value.as_str()),
                _ => None,
            },
            Self::PiTarget => match event {
                XmlEvent::ProcessingInstruction { target, .. } => Some(target.as_str()),
                _ => None,
            },
            Self::PiData => match event {
                XmlEvent::ProcessingInstruction { data, .. } => Some(data.as_str()),
                _ => None,
            },
        }
    }
}

/// Event serialization state, resumed only inside a future retaining its input.
#[derive(Debug)]
pub(crate) struct EventEngine {
    options: CanonicalizationEngine,
    phase: Phase,
    frames: Vec<Frame>,
    scope: NamespaceStack,
    /// Whether each `scope` binding has an inclusive prefix, kept only when `lists_prefixes`.
    listed: Vec<bool>,
    lists_prefixes: bool,
    rendered: NamespaceStack,
    tokens: Vec<Token<Source>>,
    attribute_indices: Vec<usize>,
    candidates: Vec<Option<Atom>>,
    declarations: Vec<(Option<Atom>, Atom)>,
    name_source: Option<NonZeroUsize>,
}

impl EventEngine {
    /// Construct a canonicalizer using the same modes and comment setting as the tree API.
    #[must_use]
    pub(crate) fn new(options: &CanonicalizationEngine) -> Self {
        Self {
            options: options.clone(),
            phase: Phase::Start,
            frames: Vec::new(),
            scope: NamespaceStack::new(),
            listed: Vec::new(),
            lists_prefixes: options.mode().is_exclusive() && options.has_inclusive_prefixes(),
            rendered: NamespaceStack::new(),
            tokens: Vec::new(),
            attribute_indices: Vec::new(),
            candidates: Vec::new(),
            declarations: Vec::new(),
            name_source: None,
        }
    }

    /// Validate an event and emit its tokens directly into the destination buffer.
    #[expect(
        clippy::iter_with_drain,
        reason = "retain staging capacity after draining the event"
    )]
    pub(super) async fn write_event<M: Copy>(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
        output: &ChunkOutput<impl Buffer<M>, M>,
    ) -> Result<(), CanonicalizerError> {
        let mut tokens = self.prepare::<true>(event, interner)?;
        for part in tokens.drain(..) {
            match part {
                Token::Literal(text) =>
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal only appends, optionally awaits unit-returning split_pieces, and returns Ok")]
                {
                    output.literal(text).await?;
                }
                Token::Value(source, escape) => {
                    let text = source
                        .text(event, interner)
                        .expect("prepare emits only sources present in this event");
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::write dispatches to literal or write_from, both of which can return only Ok")]
                    output.write(text, escape).await?;
                }
            }
        }
        self.tokens = tokens;
        Ok(())
    }

    /// Make sure that the reader supplied an end-document event.
    ///
    /// # Errors
    /// Returns an error on incomplete input or undelivered output.
    pub(crate) fn finish(&self) -> Result<(), CanonicalizerError> {
        if self.phase != Phase::Done {
            return Err(CanonicalizerError::invalid_event("incomplete XML document"));
        }
        Ok(())
    }

    #[cfg(all(test, feature = "dsig"))]
    #[expect(
        clippy::iter_with_drain,
        reason = "retain staging capacity after counting the event"
    )]
    pub(super) fn count_event(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
    ) -> Result<u64, CanonicalizerError> {
        let overflow = || CanonicalizerError::invalid_event("canonical event byte count overflow");
        let mut tokens = self.prepare::<true>(event, interner)?;
        let result = tokens.drain(..).try_fold(0u64, |count, token| {
            let bytes = match token {
                Token::Literal(text) => u64::try_from(text.len()).map_err(|_error| overflow())?,
                Token::Value(source, escape) => {
                    let text = source.text(event, interner).ok_or_else(|| {
                        // coverage:off -- prepare emits sources for this immutable event kind and attribute indices from this event's attribute slice.
                        CanonicalizerError::invalid_event("invalid event token source")
                    })?;
                    // coverage:on
                    super::chunk_output::canonical_length(text, escape).ok_or_else(overflow)?
                }
            };
            count.checked_add(bytes).ok_or_else(overflow)
        });
        self.tokens = tokens;
        result
    }

    #[cfg(feature = "dsig")]
    pub(crate) fn validate_event(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
    ) -> Result<u64, CanonicalizerError> {
        self.validate_event_with_bound(event, interner, |engine| engine.work_bound(event, interner))
    }

    #[cfg(feature = "dsig")]
    fn validate_event_with_bound(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
        bound: impl FnOnce(&Self) -> Option<u64>,
    ) -> Result<u64, CanonicalizerError> {
        self.tokens = self.prepare::<false>(event, interner)?;
        // A bound beyond `u64` exceeds every work limit.
        Ok(bound(self).unwrap_or(u64::MAX))
    }

    pub(super) fn work_bound(&self, event: &XmlEvent<'_>, names: &Interner) -> Option<u64> {
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalBoundScan);
        self.work_bound_with_lengths(event, names, |text| u64::try_from(text.len()).ok())
    }

    fn work_bound_with_lengths(
        &self,
        event: &XmlEvent<'_>,
        names: &Interner,
        length: impl Fn(&str) -> Option<u64>,
    ) -> Option<u64> {
        let qname = |name: QName| {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "a str byte length fits u64 on every supported pointer width")]
            let local = length(names.resolve(name.local))?;
            name.prefix.map_or(Some(local), |prefix| {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "two str lengths are each at most isize::MAX, so their sum fits u64; each length conversion also fits")]
                local
                    .checked_add(length(names.resolve(prefix))?)?
                    .checked_add(1)
            })
        };
        let binding = |prefix: Option<Atom>, uri: Atom| {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "an optional prefix length plus its colon fits u64; absent prefixes produce Some(0)")]
            let prefix = prefix.map_or(Some(0), |prefix| {
                length(names.resolve(prefix))?.checked_add(1)
            })?;
            (
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "prefix is zero or a str length plus one, at most isize::MAX+1; adding nine fits u64 on supported pointer widths")]
                prefix.checked_add(9)?
            )
            .checked_add(
                (
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "a str byte length fits u64 on all supported pointer widths; this annotation does not cover multiplying that length")]
                    length(names.resolve(uri))?
                )
                .checked_mul(6)?,
            )
        };
        match event {
            XmlEvent::StartElement {
                name,
                attributes,
                namespaces,
                ..
            } => {
                let mut bytes = qname(*name)?.checked_add(2)?;
                let inherited = if
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "lists_prefixes is initialized as exclusive mode AND a nonempty prefix list and never changes")]
                self.options.mode().is_exclusive() && self.lists_prefixes {
                    &*self.scope
                } else {
                    &[]
                };
                for (prefix, uri) in inherited.iter().copied().chain(
                    namespaces
                        .iter()
                        .map(|binding| (binding.prefix, binding.uri)),
                ) {
                    bytes = bytes.checked_add(binding(prefix, uri)?)?;
                }
                let visible_only = self.options.mode().is_exclusive() && !self.lists_prefixes;
                if visible_only && let Some(uri) = self.scope.nearest(name.prefix) {
                    bytes = bytes.checked_add(binding(name.prefix, uri)?)?;
                }
                for attribute in attributes {
                    bytes = bytes
                        .checked_add(qname(attribute.name)?)?
                        .checked_add(4)?
                        .checked_add(length(attribute.value.as_str())?.checked_mul(6)?)?;
                    if visible_only
                        && let Some(prefix) = attribute.name.prefix
                        && let Some(uri) = self.scope.nearest(Some(prefix))
                    {
                        bytes = bytes.checked_add(binding(Some(prefix), uri)?)?;
                    }
                }
                Some(bytes)
            }
            XmlEvent::EndElement { name, .. } => qname(*name)?.checked_add(
                // #[gamma::skip(literal.int_increment, tag="equivalent", reason="Adding one to the closing-tag upper bound remains conservative; the bound only selects when to flush, not the charged byte count.")]
                3,
            ),
            XmlEvent::Text(value) | XmlEvent::CData(value) => {
                (
                    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The production length callback converts a real str length to u64, which fits on supported pointer widths.")]
                    length(value.as_str())?
                )
                .checked_mul(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag="equivalent", reason="Canonical text escapes consume at most five bytes per input byte; both five and seven remain conservative flush bounds, and actual bytes are charged separately.")]
                    6,
                )
            }
            // #[gamma::skip(match_guard.always_true, tag="equivalent", reason="Counting a discarded comment only overestimates output for a flush decision; it does not charge work or emit the comment.")]
            XmlEvent::Comment(value) if self.options.comments() => {
                (
                    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The production callback converts a real str length to u64, which cannot fail on supported pointer widths.")]
                    length(value.as_str())?
                )
                .checked_add(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag="equivalent", reason="Comment delimiters take seven bytes and at most one exterior newline, so eight and ten are both safe flush bounds; charging uses actual output.")]
                    9,
                )
            }
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Each real str length is at most isize::MAX; both conversions and their u64 sum fit. Only adding markup below can overflow.")]
            XmlEvent::ProcessingInstruction { target, data } => length(target.as_str())?
                .checked_add(length(data.as_str())?)?
                .checked_add(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag="equivalent", reason="PI delimiters, separator, and at most one exterior newline need at most six bytes; six and eight both remain conservative flush bounds, not budget charges.")]
                    7,
                ),
            _ => Some(0),
        }
    }

    fn prepare<const RENDER: bool>(
        &mut self,
        event: &XmlEvent<'_>,
        interner: &Interner,
    ) -> Result<Vec<Token<Source>>, CanonicalizerError> {
        let mut parts = mem::take(&mut self.tokens);
        match event {
            XmlEvent::StartDocument { .. } if self.phase == Phase::Start => {
                self.phase = Phase::BeforeRoot;
            }
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } if matches!(self.phase, Phase::BeforeRoot | Phase::InRoot) => {
                self.check_name_source(interner)?;
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "the previous event drained this vector; returning its empty capacity to prepare_start only reuses an allocation")]
                self.tokens = parts;
                parts = self
                    .prepare_start::<RENDER>(*name, *expanded, attributes, namespaces, interner);
            }
            XmlEvent::EndElement { name, expanded } if self.phase == Phase::InRoot => {
                self.check_end_element(*name, *expanded, interner)?;
                if RENDER {
                    serializer::close(
                        &mut parts,
                        name.prefix.map(Source::Atom),
                        Source::Atom(name.local),
                    );
                }
                let frame = self.frames.pop().expect("the frame was checked above");
                self.scope.truncate(frame.scope_mark);
                self.listed.truncate(frame.scope_mark);
                self.rendered.truncate(frame.rendered_mark);
                if self.frames.is_empty() {
                    self.phase = Phase::AfterRoot;
                }
            }
            XmlEvent::Text(value) | XmlEvent::CData(value) if self.phase == Phase::InRoot => {
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "rendering an empty text token writes zero bytes; validation still stages no token")]
                RENDER && !value.as_str().is_empty() {
                    parts.value(Source::Text, Escape::Text);
                }
            }
            XmlEvent::Text(value)
                if matches!(self.phase, Phase::BeforeRoot | Phase::AfterRoot)
                    && value
                        .as_str()
                        .chars()
                        .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')) => {}
            XmlEvent::Comment(_)
                if matches!(
                    self.phase,
                    Phase::BeforeRoot | Phase::InRoot | Phase::AfterRoot
                ) =>
            {
                if !RENDER || !self.options.comments() {
                    return Ok(parts);
                }
                if self.phase == Phase::AfterRoot {
                    serializer::newline(&mut parts);
                }
                serializer::comment(&mut parts, Source::Comment);
                if self.phase == Phase::BeforeRoot {
                    serializer::newline(&mut parts);
                }
            }
            XmlEvent::ProcessingInstruction { data, .. }
                if matches!(
                    self.phase,
                    Phase::BeforeRoot | Phase::InRoot | Phase::AfterRoot
                ) =>
            {
                if !RENDER {
                    return Ok(parts);
                }
                if self.phase == Phase::AfterRoot {
                    serializer::newline(&mut parts);
                }
                serializer::pi(
                    &mut parts,
                    Source::PiTarget,
                    (!data.as_str().is_empty()).then_some(Source::PiData),
                );
                if self.phase == Phase::BeforeRoot {
                    serializer::newline(&mut parts);
                }
            }
            XmlEvent::Doctype(_) if self.phase == Phase::BeforeRoot => {}
            XmlEvent::EndDocument if self.phase == Phase::AfterRoot => {
                self.phase = Phase::Done;
            }
            XmlEvent::EntityReference(_) => {
                return Err(CanonicalizerError::invalid_event(
                    "unexpanded entity reference",
                ));
            }
            _ => return Err(CanonicalizerError::invalid_event("unexpected XML event")),
        }
        Ok(parts)
    }

    fn check_end_element(
        &mut self,
        name: QName,
        expanded: ExpandedName,
        names: &Interner,
    ) -> Result<(), CanonicalizerError> {
        self.check_name_source(names)?;
        let frame = self
            .frames
            .last()
            .expect("in-root phase has an open element");
        if frame.name != name || frame.expanded != expanded {
            return Err(CanonicalizerError::invalid_event("mismatched end element"));
        }
        Ok(())
    }

    fn check_name_source(&mut self, names: &Interner) -> Result<(), CanonicalizerError> {
        let Some(source) = names.identity() else {
            return Err(CanonicalizerError::invalid_event(
                "event name source has no identity",
            ));
        };
        if self.name_source.is_some_and(|expected| expected != source) {
            return Err(CanonicalizerError::invalid_event(
                "incompatible event name source",
            ));
        }
        self.name_source = Some(source);
        Ok(())
    }

    fn prepare_start<const RENDER: bool>(
        &mut self,
        name: QName,
        expanded: ExpandedName,
        attributes: &[crate::Attribute<'_>],
        namespaces: &[crate::NamespaceBinding],
        interner: &Interner,
    ) -> Vec<Token<Source>> {
        let root = self.phase == Phase::BeforeRoot;
        let scope_mark = self.scope.len();
        let rendered_mark = self.rendered.len();
        if !RENDER {
            self.frames.push(Frame {
                name,
                expanded,
                scope_mark,
                rendered_mark,
            });
            self.phase = Phase::InRoot;
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "RENDER=false is used only by validation, whose new and previous validation token buffers are empty; count_event uses RENDER=true")]
                mem::take(&mut self.tokens);
        }
        self.scope
            .extend(namespaces.iter().map(|ns| (ns.prefix, ns.uri)));
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "listed flags are read only in the exclusive lists_prefixes branch; computing unused flags when that flag is false cannot change declarations")]
        self.lists_prefixes {
            let options = &self.options;
            self.listed.extend(namespaces.iter().map(|ns| {
                #[cfg(all(test, feature = "std"))]
                crate::dom::campaign_work::record(
                    crate::dom::campaign_work::Work::CanonicalListedCheck,
                );
                options.includes_prefix(ns.prefix.map(|prefix| interner.resolve(prefix)))
            }));
        }
        let mut parts = mem::take(&mut self.tokens);
        serializer::open(
            &mut parts,
            name.prefix.map(Source::Atom),
            Source::Atom(name.local),
        );
        let mut declarations = mem::take(&mut self.declarations);
        self.collect_declarations(name, attributes, namespaces, root, &mut declarations);
        declarations.retain(|(prefix, _)| *prefix != Some(Atom::XML));
        self.rendered.extend_from_slice(&declarations);
        serializer::sort_namespaces(&mut declarations, interner);
        for &(prefix, uri) in &declarations {
            serializer::namespace(
                &mut parts,
                prefix.map(Source::Atom),
                Source::NamespaceUri(uri),
            );
        }
        declarations.clear();
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "declarations is cleared before storing and taken only as reusable scratch on the next start tag")]
        self.declarations = declarations;
        let sorted = &mut self.attribute_indices;
        sorted.clear();
        sorted.extend(0..attributes.len());
        #[cfg(all(test, feature = "std"))]
        if !attributes.is_empty() {
            serializer::record_sort_allocation();
        }
        serializer::sort_attributes(sorted, |&index| {
            let expanded = attributes[index].expanded;
            (
                expanded.namespace.map_or("", |atom| interner.resolve(atom)),
                interner.resolve(expanded.local),
            )
        });
        for &index in sorted.iter() {
            let name = attributes[index].name;
            serializer::attribute(
                &mut parts,
                name.prefix.map(Source::Atom),
                Source::Atom(name.local),
                Source::Attribute(index),
            );
        }
        serializer::finish_open(&mut parts);
        self.frames.push(Frame {
            name,
            expanded,
            scope_mark,
            rendered_mark,
        });
        self.phase = Phase::InRoot;
        parts
    }

    /// Append the namespace declarations this start element renders to `output`.
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "this operator defaults only root: the event root has no inherited scope, so its full scope equals local namespaces; an empty local suffix contributes no listed bindings")]
    fn collect_declarations(
        &mut self,
        name: QName,
        attributes: &[crate::Attribute<'_>],
        namespaces: &[crate::NamespaceBinding],
        root: bool,
        output: &mut Vec<(Option<Atom>, Atom)>,
    ) {
        if self.options.mode().is_exclusive() {
            let mut candidates = mem::take(&mut self.candidates);
            candidates.push(name.prefix);
            candidates.extend(
                attributes
                    .iter()
                    .filter(|attr| attr.name.prefix.is_some())
                    .map(|attr| attr.name.prefix),
            );
            // Every element of an event stream is output. When this element declares nothing, its
            // scope is its parent's, and the parent already rendered every listed binding.
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "when root is false and namespaces is empty, scope[local_start..] is empty")]
            self.lists_prefixes
                && (
                    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "when namespaces is empty the local scope slice is empty even at the root")]
                    root || !namespaces.is_empty()
                )
            {
                let local_start = self.scope.len() - namespaces.len();
                for (&(prefix, _), &listed) in self.scope[local_start..]
                    .iter()
                    .zip(&self.listed[local_start..])
                {
                    #[cfg(all(test, feature = "std"))]
                    tests::record_scope_visit(true);
                    if listed {
                        candidates.push(prefix);
                    }
                }
            }
            // The declarations are sorted before output, so the candidate order is free.
            candidates.sort_unstable();
            candidates.dedup();
            for &prefix in &candidates {
                if let Some(uri) = self.scope.nearest(prefix)
                    && !(prefix.is_none() && uri == Atom::EMPTY)
                    && should_render(prefix, uri, &self.rendered)
                {
                    output.push((prefix, uri));
                }
            }
            candidates.clear();
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "candidates is cleared before storing and taken only as reusable scratch on the next start tag")]
            self.candidates = candidates;
            let default_inclusive = self.options.inclusive_default;
            if (name.prefix.is_none() || default_inclusive)
                && self
                    .scope
                    .nearest(None)
                    .is_none_or(|uri| uri == Atom::EMPTY)
                && should_render(None, Atom::EMPTY, &self.rendered)
            {
                output.push((None, Atom::EMPTY));
            }
        } else {
            let bindings = if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "the root has no inherited event scope, so scope and its local namespace suffix are identical")]
            root {
                &*self.scope
            } else {
                // `scope` already includes the current event's declarations.
                &self.scope[self.scope.len() - namespaces.len()..]
            };
            for &(prefix, uri) in bindings {
                if should_render(prefix, uri, &self.rendered) {
                    output.push((prefix, uri));
                }
            }
        }
    }
}

#[cfg(all(test, feature = "dsig"))]
mod count_tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::c14n::CanonicalizationMode;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;
    use bytesbuf::mem::GlobalPool;

    #[test]
    fn listed_prefix_undeclarations_remain_distinct_from_empty_default_namespaces() {
        use crate::c14n::test_support::CollectCanonicalization as _;
        let xml = "<?xml version='1.1'?><r xmlns:p='urn:p'><child xmlns:p=''/></r>";
        let doc = crate::dom::Document::parse(StringEventReader::from_str(xml)).unwrap();
        let engine = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(["p"])
            .build();
        let expected = "<r xmlns:p=\"urn:p\"><child xmlns:p=\"\"></child></r>";
        assert_eq!(engine.collect_document(&doc), expected);
        let memory = GlobalPool::new();
        let mut reader = StringEventReader::from_str(xml);
        let mut output = engine.canonicalize_events(&memory);
        let mut bytes = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            for chunk in output
                .push(&crate::model::XmlEvent::borrow_raw(
                    &event,
                    reader.interner(),
                ))
                .unwrap()
            {
                chunk
                    .unwrap()
                    .consume_all_slices(|slice| bytes.extend_from_slice(slice));
            }
        }
        output.finish().unwrap();
        assert_eq!(bytes, expected.as_bytes());
    }

    #[test]
    fn work_estimation_propagates_overflow_at_each_namespace_and_name_stage() {
        let options = CanonicalizationEngine::builder().build();
        let engine = EventEngine::new(&options);
        for (xml, local_length, prefix_length, uri_length) in [
            ("<p:r xmlns:p='urn:p'/>", u64::MAX, 1, 1),
            ("<r/>", u64::MAX, 0, 0),
            ("<r xmlns='urn:p'/>", 1, 0, u64::MAX / 6 + 1),
            ("<r xmlns='urn:p'/>", u64::MAX - 11, 0, 1),
        ] {
            let mut reader = StringEventReader::from_str(xml);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if matches!(event, XmlEvent::StartElement { .. }) {
                    let result =
                        engine.work_bound_with_lengths(&event, reader.interner(), |text| {
                            Some(match text {
                                "r" => local_length,
                                "p" => prefix_length,
                                "urn:p" => uri_length,
                                _ => 0,
                            })
                        });
                    assert_eq!(result, None, "{xml}");
                }
            }
        }
    }

    #[test]
    fn unrepresentable_event_work_cannot_fit_a_finite_max_minus_one_budget() {
        let options = CanonicalizationEngine::builder().build();
        let mut engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<r>escaped</r>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::Text(_)) {
                let work = engine
                    .validate_event_with_bound(&event, reader.interner(), |engine| {
                        engine
                            .work_bound_with_lengths(&event, reader.interner(), |_| Some(u64::MAX))
                    })
                    .unwrap();
                assert_eq!((u64::MAX - 1).checked_sub(work), None);
                assert!(engine.tokens.is_empty());
            } else {
                engine.validate_event(&event, reader.interner()).unwrap();
            }
        }
        engine.finish().unwrap();
    }

    #[test]
    fn inherited_namespace_work_bounds_follow_exclusive_prefix_configuration() {
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::Exclusive,
        ] {
            for listed in [false, true] {
                let prefixes = if listed { vec!["p"] } else { Vec::new() };
                let options = CanonicalizationEngine::builder()
                    .mode(mode)
                    .inclusive_prefixes(prefixes)
                    .build();
                let mut engine = EventEngine::new(&options);
                let mut reader =
                    StringEventReader::from_str("<r xmlns:p='urn:p' xmlns:q='urn:q'><p:c/></r>");
                while let Some(event) = reader.next_raw_event() {
                    let event = event.unwrap();
                    if let XmlEvent::StartElement { name, .. } = &event
                        && reader.interner().resolve(name.local) == "c"
                    {
                        let expected = if mode != CanonicalizationMode::Exclusive {
                            5
                        } else if listed {
                            5 + 2 * (1 + 1 + 9 + 6 * 5)
                        } else {
                            5 + 1 + 1 + 9 + 6 * 5
                        };
                        assert_eq!(engine.work_bound(&event, reader.interner()), Some(expected));
                    }
                    engine.count_event(&event, reader.interner()).unwrap();
                }
            }
        }
    }

    #[test]
    fn attribute_work_bounds_include_markup_escaping_and_inherited_bindings() {
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let mut engine = EventEngine::new(&options);
        let mut reader =
            StringEventReader::from_str("<r xmlns:p='urn:p'><c a='&amp;' p:b='&lt;'/></r>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if let XmlEvent::StartElement { name, .. } = &event
                && reader.interner().resolve(name.local) == "c"
            {
                // <c, two attribute names, two ="", two escaped values, and xmlns:p.
                assert_eq!(
                    engine.work_bound(&event, reader.interner()),
                    Some(3 + 1 + 4 + 6 + 3 + 4 + 6 + 1 + 1 + 9 + 6 * 5)
                );
            }
            engine.count_event(&event, reader.interner()).unwrap();
        }
    }

    #[test]
    fn attribute_work_estimation_rejects_each_independent_overflow() {
        let options = CanonicalizationEngine::builder().build();
        let engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<r a='value'/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if !matches!(event, XmlEvent::StartElement { .. }) {
                continue;
            }
            for (name_length, value_length) in [
                (Some(u64::MAX), Some(1)),
                (Some(u64::MAX - 6), Some(1)),
                (Some(1), Some(u64::MAX / 6)),
                (Some(1), Some(u64::MAX / 6 + 1)),
                (None, Some(1)),
                (Some(1), None),
            ] {
                assert_eq!(
                    engine.work_bound_with_lengths(&event, reader.interner(), |text| {
                        match text {
                            "a" => name_length,
                            "value" => value_length,
                            _ => Some(1),
                        }
                    }),
                    None,
                    "attribute name {name_length:?}, value {value_length:?}"
                );
            }
        }
    }

    #[test]
    fn inherited_attribute_binding_overflow_is_not_ignored() {
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        for xml in [
            "<r xmlns:p='urn:p'><c p:a='value'/></r>",
            "<r xmlns:p='urn:p'><p:c/></r>",
        ] {
            let mut engine = EventEngine::new(&options);
            let mut reader = StringEventReader::from_str(xml);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if let XmlEvent::StartElement { name, .. } = &event
                    && reader.interner().resolve(name.local) == "c"
                {
                    for uri_length in [u64::MAX / 6 + 1, (u64::MAX - 14) / 6] {
                        assert_eq!(
                            engine.work_bound_with_lengths(&event, reader.interner(), |text| {
                                Some(if text == "urn:p" { uri_length } else { 1 })
                            }),
                            None,
                        );
                    }
                }
                engine.count_event(&event, reader.interner()).unwrap();
            }
        }
    }

    #[test]
    fn end_element_work_estimation_propagates_unrepresentable_names() {
        let options = CanonicalizationEngine::builder().build();
        let engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<r/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::EndElement { .. }) {
                assert_eq!(
                    engine.work_bound_with_lengths(&event, reader.interner(), |_| None),
                    None,
                );
            }
        }
    }

    #[test]
    fn closing_tags_must_match_both_lexical_and_expanded_names() {
        let options = CanonicalizationEngine::builder().build();
        let mut engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<p:r xmlns:p='urn:p' xmlns:q='urn:p'/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            engine.count_event(&event, reader.interner()).unwrap();
            if let XmlEvent::StartElement {
                name,
                expanded,
                namespaces,
                ..
            } = &event
            {
                let alias = namespaces
                    .iter()
                    .find_map(|ns| {
                        ns.prefix
                            .filter(|&prefix| reader.interner().resolve(prefix) == "q")
                    })
                    .expect("alias declaration");
                let mut alias_name = *name;
                alias_name.prefix = Some(alias);
                let mut wrong_expanded = *expanded;
                wrong_expanded.namespace = None;
                for (end_name, end_expanded) in [(alias_name, *expanded), (*name, wrong_expanded)] {
                    assert_eq!(
                        engine
                            .check_end_element(end_name, end_expanded, reader.interner())
                            .unwrap_err()
                            .invalid_event_message(),
                        Some("mismatched end element"),
                    );
                }
                engine
                    .check_end_element(*name, *expanded, reader.interner())
                    .expect("matching end tag");
            }
        }
    }

    #[test]
    fn doctypes_are_admitted_only_before_the_document_element() {
        let options = CanonicalizationEngine::builder().build();
        let mut declaration_reader = StringEventReader::from_str("<!DOCTYPE root><root/>");
        let doctype = loop {
            let event = declaration_reader.next_raw_event().unwrap().unwrap();
            if matches!(event, XmlEvent::Doctype(_)) {
                break event;
            }
        };
        let mut engine = EventEngine::new(&options);
        assert_eq!(
            engine
                .count_event(&doctype, declaration_reader.interner())
                .unwrap_err()
                .invalid_event_message(),
            Some("unexpected XML event")
        );
        let mut reader = StringEventReader::from_str("<root/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            engine.count_event(&event, reader.interner()).unwrap();
            if matches!(event, XmlEvent::StartDocument { .. }) {
                assert_eq!(
                    engine
                        .count_event(&doctype, declaration_reader.interner())
                        .unwrap(),
                    0
                );
            } else {
                assert_eq!(
                    engine
                        .count_event(&doctype, declaration_reader.interner())
                        .unwrap_err()
                        .invalid_event_message(),
                    Some("unexpected XML event")
                );
            }
        }
    }

    #[test]
    fn validation_does_not_retain_output_tokens_across_events() {
        let options = CanonicalizationEngine::builder().comments(true).build();
        let mut validator = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str(
            "<?before data?><root>text<!--comment--><?inside data?><child/></root><?after data?>",
        );
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            validator.validate_event(&event, reader.interner()).unwrap();
            assert!(
                validator.tokens.is_empty(),
                "validation retained output for {event:?}"
            );
            if matches!(event, XmlEvent::Text(_)) {
                for empty in [XmlEvent::Text("".into()), XmlEvent::CData("".into())] {
                    validator.validate_event(&empty, reader.interner()).unwrap();
                    assert!(validator.tokens.is_empty(), "empty text retained output");
                }
            }
        }
        validator.finish().unwrap();
    }

    #[test]
    fn canonical_event_protocol_rejects_document_restarts_and_outside_non_whitespace() {
        let options = CanonicalizationEngine::builder().build();
        let names = Interner::new();
        for text in ["", " \t", " x "] {
            let mut engine = EventEngine::new(&options);
            assert_eq!(
                engine
                    .count_event(&XmlEvent::Text(text.into()), &names)
                    .unwrap_err()
                    .invalid_event_message(),
                Some("unexpected XML event")
            );
        }
        let mut engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<root/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            engine.count_event(&event, reader.interner()).unwrap();
            if matches!(
                event,
                XmlEvent::StartDocument { .. } | XmlEvent::EndElement { .. }
            ) {
                assert_eq!(
                    engine
                        .count_event(&XmlEvent::Text(" x ".into()), reader.interner())
                        .unwrap_err()
                        .invalid_event_message(),
                    Some("unexpected XML event")
                );
            }
            if matches!(event, XmlEvent::StartElement { .. } | XmlEvent::EndDocument) {
                assert_eq!(
                    engine
                        .count_event(
                            &XmlEvent::StartDocument { declaration: None },
                            reader.interner()
                        )
                        .unwrap_err()
                        .invalid_event_message(),
                    Some("unexpected XML event")
                );
            }
        }
        assert_eq!(
            engine
                .count_event(&XmlEvent::Text(" ".into()), reader.interner())
                .unwrap_err()
                .invalid_event_message(),
            Some("unexpected XML event")
        );
    }

    #[test]
    fn listed_namespace_flags_are_restored_before_the_next_sibling() {
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(["p"])
            .build();
        let memory = GlobalPool::new();
        let mut output = options.canonicalize_events(&memory);
        let mut reader = StringEventReader::from_str(
            "<root xmlns:a='urn:a'><first xmlns:p='urn:p'/><second xmlns:q='urn:q'/></root>",
        );
        let mut bytes = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            for chunk in output
                .push(&crate::model::XmlEvent::borrow_raw(
                    &event,
                    reader.interner(),
                ))
                .unwrap()
            {
                let mut chunk = chunk.unwrap();
                chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            }
        }
        output.finish().unwrap();
        assert_eq!(
            bytes,
            b"<root><first xmlns:p=\"urn:p\"></first><second></second></root>"
        );
    }

    #[test]
    fn namespace_work_charges_include_exact_prefix_delimiters_and_uri_expansion() {
        let options = CanonicalizationEngine::builder().build();
        for prefix in ["", "p", "prefix"] {
            let xml = if prefix.is_empty() {
                "<r xmlns='urn:p'/>".into()
            } else {
                format!("<{prefix}:r xmlns:{prefix}='urn:p'/>")
            };
            let mut reader = StringEventReader::from_str(&xml);
            let engine = EventEngine::new(&options);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                if matches!(event, XmlEvent::StartElement { .. }) {
                    let framing = if prefix.is_empty() {
                        "<r>".len() + " xmlns=\"\"".len()
                    } else {
                        format!("<{prefix}:r>").len() + format!(" xmlns:{prefix}=\"\"").len()
                    };
                    let expected = (framing + 6 * "urn:p".len()) as u64;
                    assert_eq!(engine.work_bound(&event, reader.interner()), Some(expected));
                }
            }
        }
    }

    #[test]
    fn validate_only_work_bounds_cover_inclusive_canonical_bytes() {
        let input = " \n<?before value?><r xmlns='urn:r' xmlns:p='urn:p' a='&quot;&amp;&#xD;&#x9;'>\
                     <p:item xmlns:p='urn:p' p:b='&lt;&#xA;'>escaped &amp;&lt;&#xD;</p:item>\
                     <!--kept--><plain xmlns=''/></r><?after value?>\n";
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder().comments(comments).build();
            let mut counter = EventEngine::new(&options);
            let mut validator = EventEngine::new(&options);
            let mut reader = StringEventReader::from_str(input);
            while let Some(event) = reader.next_raw_event() {
                let event = event.unwrap();
                let exact = counter.count_event(&event, reader.interner()).unwrap();
                let bound = validator.validate_event(&event, reader.interner()).unwrap();
                assert!(bound >= exact, "{event:?}: {bound} < {exact}");
            }
            counter.finish().unwrap();
            validator.finish().unwrap();
        }
    }

    #[test]
    fn repeated_escapes_with_and_without_carriage_returns_have_exact_output() {
        let memory = GlobalPool::new();
        for (source, escaped) in [
            ("&<>é", "&amp;&lt;&gt;é"),
            ("\r&<>\ré\r", "&#xD;&amp;&lt;&gt;&#xD;é&#xD;"),
        ] {
            let text = source.repeat(4096);
            let expected = format!("<r>{}</r>", escaped.repeat(4096));
            for mode in [
                CanonicalizationMode::InclusiveXml10,
                CanonicalizationMode::InclusiveXml11,
                CanonicalizationMode::Exclusive,
            ] {
                for comments in [false, true] {
                    let options = CanonicalizationEngine::builder()
                        .mode(mode)
                        .comments(comments)
                        .build();
                    let mut canonicalizer = options.canonicalize_events(&memory);
                    let mut counter = EventEngine::new(&options);
                    let mut reader = StringEventReader::from_str("<r/>");
                    let mut output = Vec::new();
                    let mut total = 0;
                    for index in 0..5 {
                        let event = if index == 2 {
                            XmlEvent::Text(text.as_str().into())
                        } else {
                            reader.next_raw_event().unwrap().unwrap()
                        };
                        total += counter.count_event(&event, reader.interner()).unwrap();
                        for chunk in canonicalizer
                            .push(&crate::model::XmlEvent::borrow_raw(
                                &event,
                                reader.interner(),
                            ))
                            .unwrap()
                        {
                            chunk
                                .unwrap()
                                .consume_all_slices(|bytes| output.extend_from_slice(bytes));
                        }
                    }
                    canonicalizer.finish().unwrap();
                    counter.finish().unwrap();
                    assert_eq!(output, expected.as_bytes(), "{mode:?} comments={comments}");
                    assert_eq!(total, expected.len() as u64);
                }
            }
        }
    }

    #[test]
    fn canonical_text_escape_scan_matches_scalar_for_cr_and_markup_orderings() {
        for length in [0, 1, 16, 33, 65] {
            for carriage_return in 0..=length {
                for markup in 0..=length {
                    for &marker in b"&<>" {
                        let mut input = vec![b'x'; length];
                        if carriage_return < length {
                            input[carriage_return] = b'\r';
                        }
                        if markup < length {
                            input[markup] = marker;
                        }
                        let expected = input
                            .iter()
                            .position(|byte| matches!(byte, b'&' | b'<' | b'>' | b'\r'));
                        assert_eq!(
                            crate::c14n::escape::first_c14n_text_escape(&input),
                            expected
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn counting_matches_every_emitted_event_in_all_six_modes() {
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            for comments in [false, true] {
                let options = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(comments)
                    .inclusive_prefixes(["p"])
                    .build();
                let memory = GlobalPool::new();
                let mut output = options.canonicalize_events(&memory);
                let mut counter = EventEngine::new(&options);
                let mut reader = StringEventReader::from_str(
                    "<?before data?><!--before--><r xmlns='urn:one' xmlns:p='urn:p' xml:lang='en' a='&amp;&lt;&quot;&#x9;&#xA;&#xD;é'><p:x xmlns='urn:two' xml:base='../x/'><!--inside--><![CDATA[content]]></p:x><z xmlns=''/></r><!--after--><?after data?>",
                );
                let mut total = 0;
                while let Some(event) = reader.next_raw_event() {
                    let mut event = event.unwrap();
                    if matches!(event, XmlEvent::CData(_)) {
                        event = XmlEvent::Text("a&<>\r\t\né".into());
                    }
                    let byte_count = counter.count_event(&event, reader.interner()).unwrap();
                    let emitted: usize = output
                        .push(&crate::model::XmlEvent::borrow_raw(
                            &event,
                            reader.interner(),
                        ))
                        .unwrap()
                        .map(|chunk| chunk.unwrap().len())
                        .sum();
                    assert_eq!(
                        byte_count, emitted as u64,
                        "{mode:?} comments={comments} event={event:?}"
                    );
                    total += byte_count;
                }
                assert!(total > 0);
                output.finish().unwrap();
                counter.finish().unwrap();
            }
        }
    }

    #[test]
    fn work_bounds_cover_emitted_bytes_in_all_six_modes_with_and_without_prefix_lists() {
        let memory = GlobalPool::new();
        for input in [
            r#"<a xmlns:p="urn:p" xmlns:q="urn:q"><p:b q:c="v"/></a>"#,
            r#"<a xmlns:p="urn:p" xmlns:q="urn:q"><p:b q:c="v"/><p:d/></a>"#,
        ] {
            for mode in [
                CanonicalizationMode::InclusiveXml10,
                CanonicalizationMode::InclusiveXml11,
                CanonicalizationMode::Exclusive,
            ] {
                for comments in [false, true] {
                    for prefixes in [&[][..], &["p"][..]] {
                        let options = CanonicalizationEngine::builder()
                            .mode(mode)
                            .comments(comments)
                            .inclusive_prefixes(prefixes)
                            .build();
                        let mut output = options.canonicalize_events(&memory);
                        let mut engine = EventEngine::new(&options);
                        let mut reader = StringEventReader::from_str(input);
                        while let Some(event) = reader.next_raw_event() {
                            let event = event.unwrap();
                            let bound = engine.work_bound(&event, reader.interner()).unwrap();
                            let counted = engine.count_event(&event, reader.interner()).unwrap();
                            let emitted: usize = output
                                .push(&crate::model::XmlEvent::borrow_raw(
                                    &event,
                                    reader.interner(),
                                ))
                                .unwrap()
                                .map(|chunk| chunk.unwrap().len())
                                .sum();
                            let case = format!(
                                "{mode:?} comments={comments} prefixes={prefixes:?} event={event:?}"
                            );
                            assert_eq!(counted, emitted as u64, "{case}");
                            assert!(bound >= counted, "{case}: {bound} < {counted}");
                        }
                        output.finish().unwrap();
                        engine.finish().unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn counting_and_emitting_agree_on_order_mismatches_and_incomplete_inputs() {
        let names = Interner::new();
        let options = CanonicalizationEngine::builder().build();
        let memory = GlobalPool::new();
        for document_started in [false, true] {
            let mut output = options.canonicalize_events(&memory);
            let mut counter = EventEngine::new(&options);
            if document_started {
                let event = XmlEvent::StartDocument { declaration: None };
                assert_eq!(counter.count_event(&event, &names).unwrap(), 0);
                assert_eq!(
                    output
                        .push(&crate::model::XmlEvent::borrow_raw(&event, &names))
                        .unwrap()
                        .count(),
                    0
                );
            }
            let expected = counter
                .count_event(&XmlEvent::EndDocument, &names)
                .unwrap_err();
            let actual = output
                .push(&crate::model::XmlEvent::borrow_raw(
                    &XmlEvent::EndDocument,
                    &names,
                ))
                .unwrap()
                .next()
                .unwrap()
                .unwrap_err();
            assert_eq!(
                expected.invalid_event_message(),
                actual.invalid_event_message()
            );
        }
        assert_eq!(
            EventEngine::new(&options)
                .finish()
                .unwrap_err()
                .invalid_event_message(),
            options
                .canonicalize_events(&memory)
                .finish()
                .unwrap_err()
                .invalid_event_message()
        );
        let mut reader = StringEventReader::from_str("<r/>");
        let mut output = options.canonicalize_events(&memory);
        let mut counter = EventEngine::new(&options);
        for _ in 0..2 {
            let event = reader.next_raw_event().unwrap().unwrap();
            let byte_count = counter.count_event(&event, reader.interner()).unwrap();
            let emitted: usize = output
                .push(&crate::model::XmlEvent::borrow_raw(
                    &event,
                    reader.interner(),
                ))
                .unwrap()
                .map(|chunk| chunk.unwrap().len())
                .sum();
            assert_eq!(byte_count, emitted as u64);
        }
        let wrong = XmlEvent::EndElement {
            name: QName::local(Atom::XML),
            expanded: ExpandedName::new(None, Atom::XML),
        };
        let expected = counter.count_event(&wrong, reader.interner()).unwrap_err();
        let actual = output
            .push(&crate::model::XmlEvent::borrow_raw(
                &wrong,
                reader.interner(),
            ))
            .unwrap()
            .next()
            .unwrap()
            .unwrap_err();
        assert_eq!(
            expected.invalid_event_message(),
            Some("mismatched end element")
        );
        assert_eq!(
            expected.invalid_event_message(),
            actual.invalid_event_message()
        );
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::boxed::Box;
    #[cfg(feature = "std")]
    use core::cell::Cell;

    #[test]
    fn event_tokens_reuse_the_staging_allocation_across_wide_headers() {
        let mut engine = EventEngine::new(&CanonicalizationEngine::builder().build());
        let mut reader =
            StringEventReader::from_str("<r a='1' b='2' c='3' d='4'><child a='5' b='6'/></r>");
        let mut first = None;
        let mut output = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            let buffer = ChunkOutput::new(Vec::new(), (), NonZeroUsize::new(4096).unwrap());
            let sink = buffer.clone();
            {
                let future = Box::pin(engine.write_event(&event, reader.interner(), &sink));
                for chunk in crate::c14n::chunk_driver::Driver::new(future, buffer) {
                    output.extend_from_slice(&chunk.unwrap());
                }
            }
            if matches!(event, XmlEvent::StartElement { .. }) {
                assert!(
                    engine.tokens.capacity() >= 8,
                    "wide-header token staging survives the output transaction"
                );
                if let Some(pointer) = first {
                    assert_eq!(engine.tokens.as_ptr(), pointer);
                } else {
                    first = Some(engine.tokens.as_ptr());
                }
            }
        }
        assert_eq!(
            output,
            b"<r a=\"1\" b=\"2\" c=\"3\" d=\"4\"><child a=\"5\" b=\"6\"></child></r>"
        );
    }

    #[cfg(all(feature = "std", feature = "dsig"))]
    #[test]
    fn inclusive_event_rendering_does_not_build_exclusive_prefix_membership_flags() {
        use crate::dom::campaign_work::{self, Work};
        let options = CanonicalizationEngine::builder()
            .inclusive_prefixes(["p"])
            .build();
        let mut engine = EventEngine::new(&options);
        let mut reader = StringEventReader::from_str("<r xmlns:p='urn:p'><p:a/></r>");
        let (bytes, work) = campaign_work::observe(|| {
            let mut bytes = 0;
            while let Some(event) = reader.next_raw_event() {
                bytes += engine
                    .count_event(&event.unwrap(), reader.interner())
                    .unwrap();
            }
            engine.finish().unwrap();
            bytes
        });
        assert_eq!(bytes, "<r xmlns:p=\"urn:p\"><p:a></p:a></r>".len() as u64);
        assert!(!work.contains_key(&Work::CanonicalListedCheck));
    }

    #[cfg(feature = "std")]
    std::thread_local! {
        static SCOPE_VISITS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    #[cfg(feature = "std")]
    pub(super) fn record_scope_visit(inclusive: bool) {
        SCOPE_VISITS.with(|visits| {
            let (scope, listed) = visits.get();
            visits.set((scope + 1, listed + usize::from(inclusive)));
        });
    }

    #[cfg(feature = "std")]
    #[test]
    fn namespace_scope_visit_budgets() {
        use crate::c14n::{CanonicalizationEngine, CanonicalizationMode};
        use alloc::format;
        use alloc::string::String;
        use core::fmt::Write as _;

        for (depth, bindings, inclusive) in [
            (8, 4, 0),
            (64, 4, 0),
            (256, 4, 0),
            (8, 0, 0),
            (8, 32, 0),
            (8, 128, 0),
            (8, 32, 1),
            (8, 32, 16),
        ] {
            let mut xml = String::new();
            for level in 0..depth {
                xml.push_str("<e");
                for index in 0..bindings {
                    write!(xml, " xmlns:p{index}=\"urn:{level}:{index}\"").unwrap();
                }
                xml.push('>');
            }
            for _ in 0..depth {
                xml.push_str("</e>");
            }
            let options = CanonicalizationEngine::builder()
                .mode(CanonicalizationMode::Exclusive)
                .inclusive_prefixes((0..inclusive).map(|index| format!("p{index}")))
                .build();
            let mut engine = EventEngine::new(&options);
            let mut reader = StringEventReader::from_str(&xml);
            SCOPE_VISITS.with(|visits| visits.set((0, 0)));
            while let Some(event) = reader.next_raw_event() {
                engine
                    .prepare::<true>(&event.unwrap(), reader.interner())
                    .unwrap();
            }
            engine.finish().unwrap();
            let (visits, listed) = SCOPE_VISITS.with(Cell::get);
            let expected = if inclusive == 0 { 0 } else { bindings * depth };
            assert_eq!(
                visits, expected,
                "depth={depth}, bindings={bindings}, inclusive={inclusive}"
            );
            assert_eq!(listed, expected);
            std::println!(
                "c14n_scope depth={depth} bindings={bindings} inclusive={inclusive} visits={visits} inclusive_visits={listed}"
            );
        }
    }

    #[test]
    fn event_parts_reject_incompatible_events_and_missing_attributes() {
        let interner = Interner::new();
        let end = XmlEvent::EndDocument;
        for part in [
            Source::Attribute(0),
            Source::Text,
            Source::Comment,
            Source::PiTarget,
            Source::PiData,
        ] {
            assert!(part.text(&end, &interner).is_none());
        }

        let mut reader = StringEventReader::from_str("<r a='value'/>");
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            if matches!(event, XmlEvent::StartElement { .. }) {
                assert_eq!(
                    Source::Attribute(0).text(&event, reader.interner()),
                    Some("value")
                );
                assert!(
                    Source::Attribute(1)
                        .text(&event, reader.interner())
                        .is_none()
                );
                return;
            }
        }
        panic!("reader did not yield a start element");
    }

    #[cfg(feature = "std")]
    #[test]
    fn token_and_attribute_index_allocation_budgets() {
        use crate::c14n::CanonicalizationEngine;
        use alloc::string::String;
        use core::fmt::Write as _;

        for attributes in [0, 4, 64, 256] {
            let depth = 8;
            let mut xml = String::new();
            for _ in 0..depth {
                xml.push_str("<e");
                for index in 0..attributes {
                    write!(xml, " a{index}=\"v\"").unwrap();
                }
                xml.push('>');
            }
            xml.push('t');
            for _ in 0..depth {
                xml.push_str("</e>");
            }
            let mut reader = StringEventReader::from_str(&xml);
            let mut engine = EventEngine::new(&CanonicalizationEngine::builder().build());
            serializer::staging_allocations(true);
            while let Some(event) = reader.next_raw_event() {
                engine
                    .prepare::<true>(&event.unwrap(), reader.interner())
                    .unwrap();
            }
            engine.finish().unwrap();
            let (tokens, sorts) = serializer::staging_allocations(false);
            let mut capacity = 4;
            let mut growths = 1;
            while capacity < 3 + 5 * attributes {
                capacity *= 2;
                growths += 1;
            }
            assert_eq!(tokens, depth * (growths + 1) + 1);
            assert_eq!(sorts, if attributes == 0 { 0 } else { depth });
            std::println!(
                "c14n_staging depth={depth} attributes={attributes} token_allocations={tokens} sort_index_allocations={sorts}"
            );
        }
    }
}
