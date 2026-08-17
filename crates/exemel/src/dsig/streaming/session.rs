use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};
use bytesbuf::mem::Memory;
use core::borrow::Borrow;

use super::{
    StreamReference,
    context::{self, Frame, StartTag},
    context_scratch::ContextScratch,
    event_name_cache::EventNameCache,
    operation::{Crypto, settle},
    profile::{self, Reference},
};
use crate::c14n::{CanonicalizationEngine, EventCanonicalizer, SignatureEventValidator};
use crate::dsig::SignatureStep;
use crate::dsig::model::err;
use crate::{Atom, Error, Interner, NamespaceBinding, Position, Result, XmlEvent};
use core::iter;
use core::mem;

/// Canonical output smaller than this is held per reference and sent as one digest update.
const COALESCE: usize = 4096;

/// Canonical output of one reference that is not yet sent as a digest update.
#[derive(Debug)]
struct PendingUpdate {
    bytes: Vec<u8>,
    limit: usize,
}

#[derive(Debug)]
struct RunningReference<'a> {
    profile: Reference,
    canonicalizer: Option<Box<EventCanonicalizer<'a>>>,
    pending: PendingUpdate,
    depth: Option<usize>,
    start: Option<u64>,
    end: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Session<'a> {
    references: Vec<RunningReference<'a>>,
    targets: BTreeMap<String, u64>,
    whole: u64,
    active: u64,
    memory: &'a (dyn Memory + Sync),
    validator: SignatureEventValidator,
    pub(super) crypto: Crypto,
    frames: Vec<Frame>,
    bindings: BTreeMap<Option<Atom>, Atom>,
    ids: BTreeMap<String, u64>,
    names: Option<Interner>,
    name_bytes: usize,
    name_cache: EventNameCache,
    namespace_scratch: Vec<NamespaceBinding>,
    context_scratch: ContextScratch,
    context_size: usize,
    id_size: usize,
    event: u64,
    work: u64,
    ended: bool,
    ready: bool,
    failure: Option<Error>,
}

impl<'a> Session<'a> {
    pub(super) fn check_failure(&self) -> Result<()> {
        match self.failure.clone().or_else(|| self.crypto.failure()) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(super) fn new(references: Vec<Reference>, memory: &'a (dyn Memory + Sync)) -> Self {
        const { assert!(profile::MAX_REFERENCES <= u64::BITS as usize) };
        assert!(
            references.len() <= profile::MAX_REFERENCES,
            "streaming reference profiles are validated before creating a session"
        );
        let mut targets = BTreeMap::new();
        let mut whole = 0;
        for (id, reference) in references.iter().enumerate() {
            let mask = 1u64 << id;
            if reference.uri.is_empty() {
                whole |= mask;
            } else {
                let target = &reference.uri[1..];
                if let Some(existing) = targets.get_mut(target) {
                    *existing |= mask;
                } else {
                    targets.insert(String::from(target), mask);
                }
            }
        }
        Self {
            references: references
                .into_iter()
                .map(|profile| RunningReference {
                    canonicalizer: None,
                    pending: PendingUpdate {
                        bytes: Vec::new(),
                        limit: profile
                            .canonicalization
                            .output_chunk_size()
                            .get()
                            .min(COALESCE),
                    },
                    profile,
                    // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "depth is only read while a non-whole reference is active, and activating a targeted reference unconditionally overwrites depth with Some(frames.len() + 1)")]
                    depth: None,
                    start: None,
                    end: None,
                })
                .collect(),
            targets,
            whole,
            active: 0,
            memory,
            validator: SignatureEventValidator::new(&CanonicalizationEngine::builder().build()),
            crypto: Crypto::default(),
            frames: Vec::new(),
            bindings: BTreeMap::new(),
            ids: BTreeMap::new(),
            names: Some(Interner::new()),
            name_bytes: 0,
            name_cache: EventNameCache::default(),
            namespace_scratch: Vec::new(),
            context_scratch: ContextScratch::default(),
            context_size: 0,
            id_size: 0,
            event: 0,
            work: 0,
            ended: false,
            ready: true,
            failure: None,
        }
    }

    #[cfg(test)]
    pub(super) fn push<'s>(
        &'s mut self,
        event: &'s XmlEvent<'_>,
        names: &'s Interner,
    ) -> Result<SignatureStep<'s, ()>> {
        self.crypto.clone().run(self.push_event(event, names))
    }

    pub(super) fn push_public<'s>(
        &'s mut self,
        event: &'s crate::model::XmlEvent<'_, '_>,
    ) -> Result<SignatureStep<'s, ()>> {
        self.check_ready()?;
        let settled = self.begin_public(event).and_then(|(translated, names)| {
            let raw = translated.as_raw();
            if self.settles(raw, &names) {
                let crypto = self.crypto.clone();
                let result = settle(self.process(raw, &names, &crypto));
                self.complete(translated.into_owned(), names, result)
                    .map(Some)
            } else {
                // Undo the translation so the suspending path repeats it.
                self.complete(translated.into_owned(), names, Ok(()))
                    .map(|()| None)
            }
        });
        match settled? {
            Some(()) => Ok(SignatureStep::Complete(())),
            None => self.push_many_public(iter::once(event)),
        }
    }

    pub(super) fn push_many_public<'s, 'e: 's, I, E>(
        &'s mut self,
        events: I,
    ) -> Result<SignatureStep<'s, ()>>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 's,
        E: Borrow<crate::model::XmlEvent<'e, 'e>> + Send + 's,
    {
        self.check_ready()?;
        let events = events.into_iter();
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::SignatureAsyncDispatch);
        self.crypto.clone().run(async move {
            let result: Result<()> = async {
                for event in events {
                    self.push_public_event(event.borrow()).await?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = &result {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "push_public_event stores the same sticky failure before returning Err.")]
                self.failure = Some(error.clone());
            }
            result
        })
    }

    async fn push_public_event(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        let (translated, owned_names) = self.begin_public(event)?;
        let crypto = self.crypto.clone();
        let result = self
            .process(translated.as_raw(), &owned_names, &crypto)
            .await;
        self.complete(translated.into_owned(), owned_names, result)
    }

    #[cfg(any(test, feature = "std"))]
    pub(super) async fn push_event(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
    ) -> Result<()> {
        let (translated, owned_names) = self.begin(event, names)?;
        let crypto = self.crypto.clone();
        let result = self
            .process(translated.as_ref().unwrap_or(event), &owned_names, &crypto)
            .await;
        self.complete(translated, owned_names, result)
    }

    /// Start one event transaction by translating a public event's names directly into the
    /// session interner under the session's attribute/namespace and name-table ceilings.
    fn begin_public<'e>(
        &mut self,
        event: &'e crate::model::XmlEvent<'_, '_>,
    ) -> Result<(super::event_names::TranslatedEvent<'e>, Interner)> {
        self.check_ready()?;
        self.ready = false;
        let mut owned_names = self
            .names
            .take()
            .expect("a ready session holds its interner between events");
        match super::event_names::translate_public(
            event,
            &mut owned_names,
            &mut self.name_bytes,
            &mut self.name_cache,
            &mut self.namespace_scratch,
        ) {
            Ok(translated) => Ok((translated, owned_names)),
            Err(error) => {
                self.names = Some(owned_names);
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Start one event transaction by translating its names into the session interner.
    #[cfg(any(test, feature = "std"))]
    fn begin<'e>(
        &mut self,
        event: &'e XmlEvent<'_>,
        names: &Interner,
    ) -> Result<(Option<XmlEvent<'e>>, Interner)> {
        self.check_ready()?;
        self.ready = false;
        let mut owned_names = self
            .names
            .take()
            .expect("a ready session holds its interner between events");
        match super::event_names::translate_cached(
            event,
            names,
            &mut owned_names,
            &mut self.name_bytes,
            &mut self.name_cache,
            &mut self.namespace_scratch,
        ) {
            Ok(translated) => Ok((translated, owned_names)),
            Err(error) => {
                self.names = Some(owned_names);
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// End one event transaction, restoring the session interner and recording any failure.
    fn complete(
        &mut self,
        translated: Option<XmlEvent<'_>>,
        names: Interner,
        result: Result<()>,
    ) -> Result<()> {
        if let Some(XmlEvent::StartElement { namespaces, .. }) = translated {
            self.namespace_scratch = namespaces;
        }
        self.names = Some(names);
        if let Err(error) = result {
            self.failure = Some(error.clone());
            return Err(error);
        }
        self.ready = true;
        Ok(())
    }

    /// Whether processing this translated event cannot request crypto: it starts and ends
    /// no digest, and every active reference holds room for its canonical bytes.
    // #[gamma::skip(fn_value.bool_false, tag = "equivalent", reason = "false selects push_many_public for the same single event; Crypto::run polls that transaction to Complete unless the same crypto request suspends it, and repeated translation reuses interned names")]
    fn settles(&self, event: &XmlEvent<'_>, names: &Interner) -> bool {
        match event {
            XmlEvent::StartDocument { .. } | XmlEvent::EndDocument => return false,
            XmlEvent::StartElement { attributes, .. }
                if attributes.iter().any(|attribute| {
                    names
                        .resolve(attribute.expanded.local)
                        .eq_ignore_ascii_case("id")
                        && self.targets.contains_key(attribute.value.as_str())
                }) =>
            {
                return false;
            }
            _ => {}
        }
        let closing = matches!(event, XmlEvent::EndElement { .. });
        let mut pending = self.active;
        while pending != 0 {
            let id = pending.trailing_zeros() as usize;
            // #[gamma::skip(arith.sub_to_div, assign.and_to_or, literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            pending &= pending - 1;
            let reference = &self.references[id];
            let whole = reference.profile.uri.is_empty();
            if (
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "whole-document references never set depth, so depth == Some(frames.len()) is already false when whole is true")]
                !whole && closing
            ) && reference.depth == Some(self.frames.len())
            {
                return false;
            }
            if !reference
                .canonicalizer
                .as_ref()
                .and_then(|canonicalizer| canonicalizer.work_bound(event, names))
                .is_some_and(|bound| {
                    (reference.pending.bytes.len() as u64).saturating_add(bound)
                        < reference.pending.limit as u64
                })
            {
                return false;
            }
        }
        true
    }

    fn check_ready(&mut self) -> Result<()> {
        self.check_failure()?;
        if !self.ready || self.ended {
            let error = if self.ended {
                Error::invalid_state(Position::START)
                    .with_context("event signature session has ended")
            } else {
                Error::cancelled(Position::START)
                    .with_context("event signature session is cancelled")
            };
            self.failure = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one event transaction validates context before advancing all reference digests"
    )]
    async fn process(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        crypto: &Crypto,
    ) -> Result<()> {
        if matches!(event, XmlEvent::Doctype(_)) {
            return Err(Error::unsupported_feature(Position::START)
                .with_context("signature readers require DTD prohibition"));
        }
        self.event = self.event.checked_add(1).ok_or_else(|| {
            crate::Error::resource_limit(crate::Position::START)
                .with_context("event counter exhausted")
        })?;
        let start = StartTag::of(event);
        let frame = if let Some(tag) = start {
            if self.frames.len() >= profile::MAX_DEPTH {
                return Err(crate::Error::resource_limit(crate::Position::START)
                    .with_context("streaming signature depth limit exceeded"));
            }
            Some(context::frame(
                tag,
                names,
                &mut self.bindings,
                self.context_size,
                &mut self.context_scratch,
            )?)
        } else {
            None
        };
        let bytes = self
            .validator
            .validate_event(event, names)
            .map_err(c14n_error)?;
        charge_work(&mut self.work, bytes, profile::MAX_WORK)?;
        let mut targets = 0;
        if let Some(tag) = start {
            for attribute in tag.attributes {
                if names
                    .resolve(attribute.expanded.local)
                    .eq_ignore_ascii_case("id")
                {
                    let value = attribute.value.as_str();
                    match self.ids.get(value) {
                        Some(previous) if *previous != self.event => {
                            return Err(err("duplicate element ID in event signature payload"));
                        }
                        Some(_) => {}
                        None => {
                            self.id_size = self.id_size.saturating_add(value.len());
                            if self.ids.len() >= profile::MAX_IDS
                                || self.id_size > profile::MAX_CONTEXT
                            {
                                return Err(crate::Error::resource_limit(crate::Position::START)
                                    .with_context(
                                        "streaming signature ID metadata limit exceeded",
                                    ));
                            }
                            self.ids.insert(value.into(), self.event);
                        }
                    }
                    targets |= self.targets.get(value).copied().unwrap_or(0);
                }
            }
        }
        let mut pending = targets | self.active | self.whole;
        while pending != 0 {
            let id = pending.trailing_zeros() as usize;
            pending &= pending - 1;
            let reference = &mut self.references[id];
            if reference.profile.uri.is_empty() {
                if matches!(event, XmlEvent::StartDocument { .. }) {
                    reference.canonicalizer = Some(Box::new(
                        reference
                            .profile
                            .canonicalization
                            .canonicalize_events(self.memory),
                    ));
                    crypto.start(reference.profile.algorithm.clone(), id).await;
                    reference.start = Some(self.event);
                    self.active |= 1u64 << id;
                }
                emit(
                    live(&mut reference.canonicalizer),
                    event,
                    names,
                    crypto,
                    id,
                    &mut self.work,
                    &mut reference.pending,
                )
                .await?;
                if matches!(event, XmlEvent::EndDocument) {
                    flush(crypto, id, &mut reference.pending).await;
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Successful EndDocument emission exhausts every output chunk and leaves this reference canonicalizer complete.")]
                    reference
                        .canonicalizer
                        .take()
                        .expect("the preceding emit used this canonicalizer")
                        .finish()
                        .map_err(c14n_error)?;
                    reference.end = Some(self.event);
                    self.active &= !(1u64 << id);
                }
                // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "A whole-document reference already has its start set, never acquires a target depth, and cannot enter either targeted-reference branch.")]
                continue;
            }
            // Only a start tag carries IDs, so only a start tag can start a targeted reference.
            let apex_tag = start.filter(|_| {
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, bitwise.and_to_or, tag = "equivalent", reason = "For a non-whole reference in pending (targets | active), reference.start.is_none() and targets & (1 << id) != 0 are biconditionally equivalent because duplicate target IDs are rejected before this loop and active references already have start set.")]
                reference.start.is_none() && targets & (1u64 << id) != 0
            });
            if let Some(tag) = apex_tag {
                reference.canonicalizer = Some(Box::new(
                    reference
                        .profile
                        .canonicalization
                        .canonicalize_events(self.memory),
                ));
                crypto.start(reference.profile.algorithm.clone(), id).await;
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The fresh canonicalizer accepts its first StartDocument without producing output, allocating output chunks, or charging work.")]
                emit(
                    live(&mut reference.canonicalizer),
                    &XmlEvent::StartDocument { declaration: None },
                    names,
                    crypto,
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "StartDocument produces no canonical bytes, so emit never uses this digest ID.")]
                    id,
                    &mut self.work,
                    &mut reference.pending,
                )
                .await?;
                let work = &mut self.work;
                let apex = context::apex(
                    tag,
                    &mut self.frames,
                    reference.profile.canonicalization.mode(),
                    names,
                    &self.bindings,
                    &mut |bytes| charge_work(work, bytes, profile::MAX_WORK),
                )?;
                emit(
                    live(&mut reference.canonicalizer),
                    &apex,
                    names,
                    crypto,
                    id,
                    &mut self.work,
                    &mut reference.pending,
                )
                .await?;
                reference.depth = Some(self.frames.len() + 1);
                reference.start = Some(self.event);
                self.active |= 1u64 << id;
            } else {
                emit(
                    live(&mut reference.canonicalizer),
                    event,
                    names,
                    crypto,
                    id,
                    &mut self.work,
                    &mut reference.pending,
                )
                .await?;
            }
            if matches!(event, XmlEvent::EndElement { .. })
                && reference.depth == Some(self.frames.len())
            {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The balanced subtree has just emitted its closing tag; synthetic EndDocument produces no output and only completes that canonicalizer.")]
                emit(
                    live(&mut reference.canonicalizer),
                    &XmlEvent::EndDocument,
                    names,
                    crypto,
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "EndDocument produces no canonical bytes, so emit never uses this digest ID.")]
                    id,
                    &mut self.work,
                    &mut reference.pending,
                )
                .await?;
                flush(crypto, id, &mut reference.pending).await;
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Successful synthetic EndDocument emission exhausts all output and leaves the reference canonicalizer complete.")]
                reference
                    .canonicalizer
                    .take()
                    .expect("the preceding emit used this canonicalizer")
                    .finish()
                    .map_err(c14n_error)?;
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "the reference is immediately removed from active and cannot restart because duplicate target IDs are rejected before this loop, so depth is never read again")]
                reference.depth = None;
                reference.end = Some(self.event);
                self.active &= !(1u64 << id);
            }
        }
        if let Some(frame) = frame {
            self.context_size += frame.size;
            self.frames.push(frame);
        } else if matches!(event, XmlEvent::EndElement { .. }) {
            let mut frame = self
                .frames
                .pop()
                .expect("the validator rejects an end element outside the root");
            self.context_size -= frame.size;
            // #[gamma::skip(iter.remove_rev, tag = "equivalent", reason = "The validator rejects duplicate namespace prefixes on one start tag, so this frame restores distinct map keys and their order cannot matter.")]
            for (prefix, previous) in frame.bindings.drain(..).rev() {
                if let Some(uri) = previous {
                    self.bindings.insert(prefix, uri);
                } else {
                    self.bindings.remove(&prefix);
                }
            }
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Recycling only clears and retains private scratch-vector capacity; dropping the frame instead preserves namespace state and all resource charges.")]
            self.context_scratch.recycle(frame);
        }
        if matches!(event, XmlEvent::EndDocument) {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The validator accepted this EndDocument above and is already in its complete phase.")]
            self.validator.finish().map_err(c14n_error)?;
            self.ended = true;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "No name-cache lookup occurs after EndDocument; later pushes fail and finish does not inspect this discarded scratch state.")]
            self.name_cache = EventNameCache::default();
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "No namespace-scratch use occurs after EndDocument; later pushes fail and finish does not inspect retained scratch capacity.")]
            self.namespace_scratch = Vec::new();
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "No context-scratch use occurs after EndDocument; later pushes fail and finish does not inspect retained scratch capacity.")]
            self.context_scratch = ContextScratch::default();
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<SignatureStep<'a, Finished>> {
        self.check_failure()?;
        if !self.ready {
            return Err(Error::cancelled(Position::START)
                .with_context("event signature session is cancelled"));
        }
        if !self.ended {
            return Err(Error::unexpected_eof(Position::START)
                .with_context("event signature session is incomplete"));
        }
        let mut coverage = Vec::with_capacity(self.references.len());
        for reference in &mut self.references {
            let (Some(start), Some(end)) = (reference.start, reference.end) else {
                return Err(err(
                    "event signature reference did not match a complete payload subtree",
                ));
            };
            coverage.push(StreamReference {
                uri: mem::take(&mut reference.profile.uri),
                start,
                end,
            });
        }
        let crypto = Crypto::default();
        crypto.clone().run(async move {
            let mut digests = Vec::with_capacity(self.references.len());
            let mut matched = true;
            let mut digest_bytes = 0usize;
            for (id, reference) in self.references.into_iter().enumerate() {
                let digest = crypto.finish(id).await;
                digest_bytes = digest_bytes.saturating_add(digest.len());
                if digest.is_empty() || digest_bytes > profile::MAX_METADATA {
                    return Err(err("invalid or oversized incremental digest response"));
                }
                matched &= digest == reference.profile.expected;
                digests.push(digest);
            }
            Ok(Finished {
                digests,
                coverage,
                matched,
            })
        })
    }
}

pub(super) struct Finished {
    pub(super) digests: Vec<Vec<u8>>,
    pub(super) coverage: Vec<StreamReference>,
    pub(super) matched: bool,
}

fn c14n_error(error: crate::c14n::CanonicalizerError) -> crate::Error {
    error.into()
}

/// The canonicalizer of a reference whose digest is active.
fn live<'r, 'a>(
    canonicalizer: &'r mut Option<Box<EventCanonicalizer<'a>>>,
) -> &'r mut EventCanonicalizer<'a> {
    canonicalizer
        .as_deref_mut()
        .expect("a reference keeps its canonicalizer until its digest ends")
}

fn charge_work(work: &mut u64, bytes: u64, limit: u64) -> Result<()> {
    *work = work.saturating_add(bytes);
    if *work > limit {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature canonicalization work limit exceeded"));
    }
    Ok(())
}

async fn emit(
    canonicalizer: &mut EventCanonicalizer<'_>,
    event: &XmlEvent<'_>,
    names: &Interner,
    crypto: &Crypto,
    id: usize,
    work: &mut u64,
    pending: &mut PendingUpdate,
) -> Result<()> {
    let event = crate::model::XmlEvent::borrow_raw(event, names);
    for chunk in canonicalizer.push(&event).map_err(c14n_error)? {
        let mut chunk = chunk.map_err(c14n_error)?;
        charge_work(work, chunk.len() as u64, profile::MAX_WORK)?;
        let limit = pending.limit;
        if pending.bytes.len() + chunk.len() > limit {
            flush(crypto, id, pending).await;
        }
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, tag = "equivalent", reason = "this branch only reserves pending bytes; extend_from_slice preserves content and flush thresholds independently of capacity")]
        pending.bytes.capacity() ==
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "this comparison only selects a reservation; append and flushing use length, never capacity")]
            0
        {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "extend_from_slice grows pending bytes as needed; flushing uses unchanged lengths")]
            pending.bytes.reserve_exact(limit.max(chunk.len()));
        }
        #[cfg(all(test, feature = "std"))]
        if pending.bytes.capacity() < pending.bytes.len() + chunk.len() {
            crate::dom::campaign_work::record(
                crate::dom::campaign_work::Work::SignatureBufferGrowth,
            );
        }
        chunk.consume_all_slices(|slice| pending.bytes.extend_from_slice(slice));
        if pending.bytes.len() >= limit {
            flush(crypto, id, pending).await;
        }
    }
    Ok(())
}

async fn flush(crypto: &Crypto, id: usize, pending: &mut PendingUpdate) {
    if !pending.bytes.is_empty() {
        crypto.update(id, mem::take(&mut pending.bytes)).await;
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]
    use super::*;
    use crate::c14n::CanonicalizationMode;
    use crate::dsig::CryptoRequest;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::ToString as _;
    use alloc::vec;
    use bytesbuf::mem::GlobalPool;
    use core::fmt::Write as _;
    use core::num::NonZeroUsize;

    #[test]
    fn indexed_dispatch_preserves_order_for_all_64_slots_and_duplicate_targets() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder().build();
        let references = (0..64)
            .map(|id| {
                let uri = match id {
                    31 => "#root".to_string(),
                    32 => String::new(),
                    63 => "#r0".to_string(),
                    _ => format!("#r{id}"),
                };
                profile::reference(&uri, &format!("urn:digest:{id}"), &engine, vec![1; 8]).unwrap()
            })
            .collect();
        let mut session = Session::new(references, &memory);
        assert!(session.references.iter().all(|r| r.canonicalizer.is_none()));
        let mut xml = String::from("<root Id='root'>");
        for id in (0..64).rev() {
            write!(xml, "<v Id='r{id}'/>").unwrap();
        }
        xml.push_str("</root>");
        let mut reader = StringEventReader::from_str(&xml);
        let mut starts = Vec::new();
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            let mut step = session.push(&event, reader.interner()).unwrap();
            loop {
                step = match step {
                    SignatureStep::Complete(()) => break,
                    SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                        starts.push(request.algorithm().to_string());
                        request.provide(()).unwrap()
                    }
                    SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                        request.provide(()).unwrap()
                    }
                    SignatureStep::Crypto(_) => {
                        panic!("unexpected crypto request while processing payload events")
                    }
                };
            }
        }
        let expected = [32, 31]
            .into_iter()
            .chain((0..63).rev().filter(|id| ![31, 32].contains(id)))
            .chain([63])
            .map(|id| format!("urn:digest:{id}"))
            .collect::<Vec<_>>();
        assert_eq!(starts, expected);
        assert_eq!(session.active, 0);
        assert!(session.references.iter().all(|r| r.canonicalizer.is_none()));
        let finished = drive(session.finish().unwrap(), &mut 0);
        assert!(finished.matched);
        assert_eq!(finished.coverage.len(), 64);
        assert_eq!(finished.coverage[0].start, finished.coverage[63].start);
        assert_eq!(finished.coverage[0].end, finished.coverage[63].end);
        assert!(finished.coverage[32].start < finished.coverage[31].start);
        assert!(finished.coverage[31].start < finished.coverage[0].start);
        assert!(finished.coverage[0].end < finished.coverage[31].end);
        assert!(finished.coverage[31].end < finished.coverage[32].end);
    }

    #[test]
    fn apex_work_exhaustion_propagates_resource_limit() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml11)
            .build();
        let mut saw_apex_err = false;
        let mut saw_ok = false;
        for remaining in 0..=512 {
            let apex_ref = profile::reference("#t", "urn:digest:t", &engine, vec![1; 8]).unwrap();
            let mut apex_session = Session::new(vec![apex_ref], &memory);
            let mut apex_reader = StringEventReader::from_str(
                "<r xml:base='http://example.com/a/'><t Id='t' xml:base='b/'/></r>",
            );
            let mut seen_start = 0usize;
            let mut failed = false;
            while let Some(event) = apex_reader.next_raw_event() {
                let event = event.unwrap();
                if matches!(event, XmlEvent::StartElement { .. }) {
                    seen_start += 1;
                    if seen_start == 2 {
                        apex_session.work = profile::MAX_WORK - remaining;
                    }
                }
                match apex_session
                    .push(&event, apex_reader.interner())
                    .and_then(|s| {
                        let mut step = s;
                        loop {
                            step = match step {
                                SignatureStep::Complete(()) => return Ok(()),
                                SignatureStep::Crypto(CryptoRequest::DigestStart(req)) => {
                                    req.provide(())?
                                }
                                SignatureStep::Crypto(CryptoRequest::DigestUpdate(req)) => {
                                    req.provide(())?
                                }
                                SignatureStep::Crypto(_) => {
                                    unreachable!("unexpected crypto request")
                                }
                            };
                        }
                    }) {
                    Ok(()) => {}
                    Err(err) => {
                        assert_eq!(
                            err.context(),
                            Some("streaming signature canonicalization work limit exceeded")
                        );
                        saw_apex_err = true;
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                saw_ok = true;
                break;
            }
        }
        assert!(saw_apex_err && saw_ok);
    }

    #[test]
    fn a_fresh_session_can_spend_its_entire_work_budget_including_zero() {
        let memory = GlobalPool::new();
        for limit in [0, 3] {
            let mut session = Session::new(Vec::new(), &memory);
            charge_work(&mut session.work, limit, limit).unwrap();
            charge_work(&mut session.work, 0, limit).unwrap();
            let error = charge_work(&mut session.work, 1, limit).unwrap_err();
            assert_eq!(
                error.context(),
                Some("streaming signature canonicalization work limit exceeded")
            );
        }
        let work = [0, 1, 2].map(|count| {
            let references = (0..count)
                .map(|_| {
                    profile::reference(
                        "",
                        "urn:digest",
                        &CanonicalizationEngine::builder().build(),
                        vec![1; 8],
                    )
                })
                .collect::<Result<Vec<_>>>()
                .unwrap();
            let mut session = Session::new(references, &memory);
            let mut reader = StringEventReader::from_str("<r/>");
            while let Some(event) = reader.next_raw_event() {
                drive(
                    session.push(&event.unwrap(), reader.interner()).unwrap(),
                    &mut 0,
                );
            }
            let work = session.work;
            drive(session.finish().unwrap(), &mut 0);
            work
        });
        assert!(work[0] > 0, "input validation must charge work");
        assert_eq!(work[1] - work[0], 7, "one canonical <r></r>");
        assert_eq!(work[2] - work[0], 14, "two canonical <r></r> streams");
    }

    #[test]
    fn payload_coverage_reports_reader_event_positions_not_shifted_session_counters() {
        let memory = GlobalPool::new();
        let reference = profile::reference(
            "#target",
            "urn:digest",
            &CanonicalizationEngine::builder().build(),
            vec![1; 8],
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        assert!(format!("{session:?}").contains("start: None, end: None"));
        let mut reader = StringEventReader::from_str("<r><target Id='target'/></r>");
        let mut positions = Vec::new();
        let mut count = 0;
        while let Some(event) = reader.next_raw_event() {
            count += 1;
            let event = event.unwrap();
            if matches!(&event, XmlEvent::StartElement { name, .. } | XmlEvent::EndElement { name, .. } if reader.interner().resolve(name.local) == "target")
            {
                positions.push(count);
            }
            drive(session.push(&event, reader.interner()).unwrap(), &mut 0);
        }
        let result = drive(session.finish().unwrap(), &mut 0);
        assert_eq!(result.coverage.len(), 1);
        assert_eq!(
            (result.coverage[0].start, result.coverage[0].end),
            (positions[0], positions[1])
        );
    }

    #[test]
    fn conservative_work_equal_to_the_actual_chunk_limit_must_use_async_dispatch() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(9).unwrap())
            .build();
        let reference = profile::reference("", "urn:digest", &engine, vec![1; 8]).unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let mut reader = StringEventReader::from_str("<r>x</r>");
        for _ in 0..2 {
            let event = reader.next_raw_event().unwrap().unwrap();
            drive(session.push(&event, reader.interner()).unwrap(), &mut 0);
        }
        let event = reader.next_raw_event().unwrap().unwrap();
        assert_eq!(session.references[0].pending.bytes, b"<r>");
        assert_eq!(session.references[0].pending.limit, 9);
        assert_eq!(
            session.references[0]
                .canonicalizer
                .as_ref()
                .unwrap()
                .work_bound(&event, reader.interner()),
            Some(6),
        );
        assert!(!session.settles(&event, reader.interner()));
        drive(session.push(&event, reader.interner()).unwrap(), &mut 0);
        while let Some(event) = reader.next_raw_event() {
            drive(
                session.push(&event.unwrap(), reader.interner()).unwrap(),
                &mut 0,
            );
        }
        drive(session.finish().unwrap(), &mut 0);
    }

    #[test]
    fn coalescing_flushes_at_the_exact_cross_event_boundary() {
        let memory = GlobalPool::new();
        let reference = profile::reference(
            "",
            "urn:digest",
            &CanonicalizationEngine::builder().build(),
            vec![1; 8],
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let input = format!("<r>{}</r>", "x".repeat(4093));
        let mut reader = StringEventReader::from_str(&input);
        for _ in 0..2 {
            let event = reader.next_raw_event().unwrap().unwrap();
            drive(session.push(&event, reader.interner()).unwrap(), &mut 0);
        }
        let event = reader.next_raw_event().unwrap().unwrap();
        let SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) =
            session.push(&event, reader.interner()).unwrap()
        else {
            panic!("exactly 4096 canonical bytes must flush immediately")
        };
        assert_eq!(request.data().len(), 4096);
        assert!(request.data().starts_with(b"<r>"));
        drive(request.provide(()).unwrap(), &mut 0);
    }

    #[test]
    fn empty_pending_digest_data_never_requests_an_update() {
        let crypto = Crypto::default();
        let mut pending = PendingUpdate {
            bytes: Vec::new(),
            limit: 16,
        };
        assert!(matches!(
            crypto
                .clone()
                .run(async {
                    flush(&crypto, 0, &mut pending).await;
                    Ok(())
                })
                .unwrap(),
            SignatureStep::Complete(())
        ));
    }

    #[test]
    fn failed_name_translation_restores_the_session_interner_and_sticky_error() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        session.name_bytes = profile::MAX_CONTEXT;
        let mut reader = StringEventReader::from_str("<novel/>");
        reader.next_raw_event().unwrap().unwrap();
        let event = reader.next_raw_event().unwrap().unwrap();
        let error = session.begin(&event, reader.interner()).unwrap_err();
        assert!(
            session
                .names
                .as_ref()
                .is_some_and(|names| names.get("xml").is_some())
        );
        assert_eq!(
            session.check_failure().unwrap_err().to_string(),
            error.to_string()
        );
        assert_eq!(
            session
                .begin(&event, reader.interner())
                .unwrap_err()
                .to_string(),
            error.to_string()
        );
    }

    #[test]
    fn a_fresh_session_admits_the_full_new_name_byte_budget() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let mut source = Interner::new();
        let local = source.intern("n".repeat(profile::MAX_CONTEXT));
        let event = XmlEvent::StartElement {
            name: crate::QName {
                prefix: None,
                local,
            },
            expanded: crate::ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let (translated, names) = session.begin(&event, &source).unwrap();
        session.complete(translated, names, Ok(())).unwrap();
        assert_eq!(session.name_bytes, profile::MAX_CONTEXT);
    }

    #[test]
    fn completed_name_translation_reuses_the_owned_namespace_buffer() {
        use core::fmt::Write as _;
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let mut input = String::from("<r");
        for n in 0..128 {
            write!(&mut input, " xmlns:p{n}='urn:{n}'").unwrap();
        }
        input.push_str("/>");
        let mut reader = StringEventReader::from_str(&input);
        reader.next_raw_event().unwrap().unwrap();
        let event = reader.next_raw_event().unwrap().unwrap();
        let (translated, names) = session.begin(&event, reader.interner()).unwrap();
        let Some(XmlEvent::StartElement { namespaces, .. }) = &translated else {
            panic!("namespace translation")
        };
        assert_eq!(namespaces.len(), 128);
        let pointer = namespaces.as_ptr();
        session.complete(translated, names, Ok(())).unwrap();
        assert_eq!(session.namespace_scratch.as_ptr(), pointer);
        assert_eq!(session.namespace_scratch.len(), 128);
        let (translated, names) = session.begin(&event, reader.interner()).unwrap();
        let Some(XmlEvent::StartElement { namespaces, .. }) = &translated else {
            panic!("cached namespace translation")
        };
        assert_eq!(namespaces.as_ptr(), pointer);
        session.complete(translated, names, Ok(())).unwrap();
    }

    #[cfg(feature = "std")]
    #[test]
    fn public_name_normalization_retains_its_domain_and_eager_events_avoid_async_dispatch() {
        use crate::dom::campaign_work::{self, Work};
        use crate::model::{EventKind, XmlEvent as Event, XmlName};
        let memory = GlobalPool::new();
        let start = Event::new(EventKind::StartDocument { declaration: None });
        let element = Event::start_element(XmlName::new("root"));
        let end = Event::end_element(XmlName::new("root"));
        for batch in [false, true] {
            let reference = profile::reference(
                "#target",
                "urn:digest",
                &CanonicalizationEngine::builder().build(),
                Vec::new(),
            )
            .unwrap();
            let mut session = Session::new(vec![reference], &memory);
            drive(session.push_public(&start).unwrap(), &mut 0);
            let ((), work) = campaign_work::observe(|| {
                if batch {
                    drive(
                        session.push_many_public(iter::once(&element)).unwrap(),
                        &mut 0,
                    );
                } else {
                    drive(session.push_public(&element).unwrap(), &mut 0);
                }
            });
            assert_eq!(
                work.get(&Work::SignatureAsyncDispatch)
                    .copied()
                    .unwrap_or_default(),
                usize::from(batch)
            );
            let names = session
                .names
                .as_ref()
                .expect("session interner remains present between events");
            assert!(names.get("root").is_some());
            let bytes_after_start = session.name_bytes;
            if batch {
                drive(session.push_many_public(iter::once(&end)).unwrap(), &mut 0);
            } else {
                drive(session.push_public(&end).unwrap(), &mut 0);
            }
            assert_eq!(session.name_bytes, bytes_after_start);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn large_canonical_chunks_are_reserved_without_a_second_growth() {
        use crate::dom::campaign_work::{self, Work};
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(8192).unwrap())
            .build();
        let reference = profile::reference("", "urn:digest", &engine, vec![1; 8]).unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let input = format!("<r>{}</r>", "x".repeat(8192));
        let mut reader = StringEventReader::from_str(&input);
        let ((), work) = campaign_work::observe(|| {
            while let Some(event) = reader.next_raw_event() {
                drive(
                    session.push(&event.unwrap(), reader.interner()).unwrap(),
                    &mut 0,
                );
            }
        });
        assert!(!work.contains_key(&Work::SignatureBufferGrowth));
    }

    #[test]
    fn eager_dispatch_covers_unselected_active_and_nested_reference_events() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder().build();
        for uri in ["#target", ""] {
            let reference =
                profile::reference(uri, "urn:test", &engine, vec![1; 8]).expect("reference");
            let mut session = Session::new(vec![reference], &memory);
            let mut reader = StringEventReader::from_str(
                "<r>before<target Id='target'>inside<nested Id='other'>nested</nested></target>after</r>",
            );
            let targeted = [
                false, true, true, false, true, true, true, true, false, true, true, false,
            ];
            let mut count = 0;
            let mut maximum = 0;
            while let Some(event) = reader.next_raw_event() {
                let event = event.expect("event");
                let expected = if uri.is_empty() {
                    !matches!(
                        event,
                        XmlEvent::StartDocument { .. } | XmlEvent::EndDocument
                    )
                } else {
                    targeted[count]
                };
                assert_eq!(
                    session.settles(&event, reader.interner()),
                    expected,
                    "{uri:?} event {count}: {event:?}"
                );
                drive(
                    session
                        .push(&event, reader.interner())
                        .expect("signature event"),
                    &mut maximum,
                );
                count += 1;
            }
            assert_eq!(count, targeted.len());
            assert!(drive(session.finish().expect("finished payload"), &mut maximum).matched);
        }
    }

    #[test]
    fn an_invalid_first_identified_element_can_fail_without_suspending() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder().build();
        let reference = profile::reference("", "urn:test", &engine, Vec::new())
            .expect("whole-document reference");
        let mut session = Session::new(vec![reference], &memory);
        let mut reader = StringEventReader::from_str("<r Id='target'/>");
        reader
            .next_raw_event()
            .expect("start event")
            .expect("start document");
        let root = reader.next_raw_event().expect("root event").expect("root");
        assert!(session.settles(&root, reader.interner()));
        session
            .push(&root, reader.interner())
            .map(|_step| ())
            .expect_err("missing StartDocument is rejected before crypto");
    }

    #[test]
    fn emit_returns_chunk_errors_and_remembers_the_failure_on_the_next_push() {
        let memory = GlobalPool::new();
        let options = CanonicalizationEngine::builder().build();
        let mut canonicalizer = options.canonicalize_events(&memory);
        let names = Interner::new();
        let crypto = Crypto::default();
        let mut work = 0;
        let mut pending = PendingUpdate {
            bytes: Vec::new(),
            limit: 16,
        };
        let event = XmlEvent::EndDocument;
        for _ in 0..2 {
            let result = crypto.clone().run(emit(
                &mut canonicalizer,
                &event,
                &names,
                &crypto,
                0,
                &mut work,
                &mut pending,
            ));
            assert_eq!(
                result.err().unwrap().category(),
                crate::ErrorCategory::InvalidInput
            );
        }
        assert_eq!(work, 0);
        assert_eq!(pending.bytes.as_slice(), &[] as &[u8]);
    }

    #[test]
    fn emit_coalesces_an_exactly_full_update_before_flushing() {
        let memory = GlobalPool::new();
        let options = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(7).unwrap())
            .build();
        let mut canonicalizer = options.canonicalize_events(&memory);
        let crypto = Crypto::default();
        let mut reader = StringEventReader::from_str("<r>abcd</r>");
        let mut pending = PendingUpdate {
            bytes: Vec::new(),
            limit: 7,
        };
        let mut work = 0;
        let mut updates = Vec::new();
        for _ in 0..3 {
            let event = reader.next_raw_event().unwrap().unwrap();
            let mut step = crypto
                .clone()
                .run(emit(
                    &mut canonicalizer,
                    &event,
                    reader.interner(),
                    &crypto,
                    0,
                    &mut work,
                    &mut pending,
                ))
                .unwrap();
            loop {
                step = match step {
                    SignatureStep::Complete(()) => break,
                    SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                        updates.push(request.data().to_vec());
                        request.provide(()).unwrap()
                    }
                    SignatureStep::Crypto(_) => panic!("unexpected request"),
                };
            }
        }
        assert_eq!(updates, vec![b"<r>abcd".to_vec()]);
        assert_eq!(pending.bytes.as_slice(), &[] as &[u8]);
    }

    #[test]
    fn dropped_digest_start_makes_finishing_report_cancellation() {
        let memory = GlobalPool::new();
        let reference = profile::reference(
            "",
            "urn:digest",
            &CanonicalizationEngine::builder().build(),
            Vec::new(),
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let names = Interner::new();
        let event = XmlEvent::StartDocument { declaration: None };
        let step = session.push(&event, &names).unwrap();
        assert!(matches!(
            &step,
            SignatureStep::Crypto(CryptoRequest::DigestStart(_))
        ));
        drop(step);
        assert_eq!(
            session.finish().err().unwrap().context(),
            Some("event signature session is cancelled")
        );
    }

    #[test]
    fn c14n11_apex_xml_base_charge_overflow_propagates_resource_limit() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder()
            .mode(crate::c14n::CanonicalizationMode::InclusiveXml11)
            .build();
        let reference = profile::reference("#target", "urn:digest", &engine, Vec::new()).unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let mut reader = StringEventReader::from_str(
            r#"<outer xml:base="http://example.test/dir/"><target Id="target" xml:base="sub/"/></outer>"#,
        );
        let start_doc = reader.next_raw_event().unwrap().unwrap();
        drive(session.push(&start_doc, reader.interner()).unwrap(), &mut 0);
        let outer = reader.next_raw_event().unwrap().unwrap();
        drive(session.push(&outer, reader.interner()).unwrap(), &mut 0);
        session.work = profile::MAX_WORK;
        let target = reader.next_raw_event().unwrap().unwrap();
        let error = match session.push(&target, reader.interner()) {
            Err(error) => error,
            Ok(mut step) => loop {
                match step {
                    SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                        match request.provide(()) {
                            Ok(next) => step = next,
                            Err(error) => break error,
                        }
                    }
                    SignatureStep::Crypto(_) | SignatureStep::Complete(()) => {
                        panic!("expected apex work-limit error")
                    }
                }
            },
        };
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }

    fn drive<'a, T: 'a>(mut step: SignatureStep<'a, T>, max_update: &mut usize) -> T {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return value,
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    *max_update = (*max_update).max(request.data().len());
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    request.provide(vec![1; 8]).unwrap()
                }
                SignatureStep::Crypto(_) => panic!("unexpected whole-value crypto request"),
            };
        }
    }

    fn snapshot(session: &Session<'_>) -> (usize, usize, usize, usize, usize, usize, usize, usize) {
        (
            session.frames.len(),
            session.frames.capacity(),
            session
                .frames
                .iter()
                .flat_map(|f| &f.attributes)
                .map(|a| a.value.as_str().len())
                .sum(),
            session.ids.keys().map(String::len).sum(),
            session.context_size,
            session.references.capacity(),
            session.names.as_ref().map_or(0, Interner::len),
            session.name_bytes,
        )
    }

    #[test]
    fn retained_session_metadata_is_independent_of_text_payload_size() {
        let memory = GlobalPool::new();
        let reference = profile::reference(
            "",
            "urn:test:digest",
            &CanonicalizationEngine::builder().build(),
            Vec::new(),
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let mut reader = StringEventReader::from_str("<r Id='r' xml:lang='en'/>");
        let mut maximum = 0;
        for _ in 0..2 {
            let event = reader.next_raw_event().unwrap().unwrap();
            drive(
                session.push(&event, reader.interner()).unwrap(),
                &mut maximum,
            );
        }
        let baseline = snapshot(&session);
        for length in [8, 64 * 1024] {
            let value = "x&".repeat(length);
            drive(
                session
                    .push(&XmlEvent::Text(value.as_str().into()), reader.interner())
                    .unwrap(),
                &mut maximum,
            );
            assert_eq!(snapshot(&session), baseline);
        }
        assert_eq!(maximum, 65_536);
        while let Some(event) = reader.next_raw_event() {
            drive(
                session.push(&event.unwrap(), reader.interner()).unwrap(),
                &mut maximum,
            );
        }
        assert!(session.frames.is_empty());
        drive(session.finish().unwrap(), &mut maximum);
    }
}

#[cfg(test)]
mod limits {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use super::*;
    use crate::dsig::CryptoRequest;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;
    use bytesbuf::mem::GlobalPool;

    fn drive<'a, T: 'a>(mut step: SignatureStep<'a, T>) -> Result<T> {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return Ok(value),
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => request.provide(())?,
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    request.provide(())?
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    request.provide(vec![1])?
                }
                SignatureStep::Crypto(_) => panic!("unexpected crypto"),
            };
        }
    }

    fn failure<T>(result: Result<T>, context: &str) {
        match result {
            Ok(_) => panic!("expected {context}"),
            Err(error) => assert_eq!(error.context(), Some(context)),
        }
    }

    #[test]
    fn only_id_attributes_contribute_to_target_metadata() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let mut reader = StringEventReader::from_str(
            "<r Id='root' code='ignored' xmlns:p='urn:p' p:id='qualified'/>",
        );
        while let Some(event) = reader.next_raw_event() {
            drive(session.push(&event.unwrap(), reader.interner()).unwrap()).unwrap();
        }
        assert_eq!(
            session.ids.keys().map(String::as_str).collect::<Vec<_>>(),
            ["qualified", "root"]
        );
        assert_eq!(session.id_size, "qualified".len() + "root".len());
        drive(session.finish().unwrap()).unwrap();
    }

    #[test]
    fn targeted_reference_emit_failures_follow_successful_global_validation() {
        let memory = GlobalPool::new();
        for apex in [false, true] {
            let reference = profile::reference(
                "#target",
                "urn:test",
                &CanonicalizationEngine::builder().build(),
                Vec::new(),
            )
            .unwrap();
            let mut session = Session::new(vec![reference], &memory);
            let mut reader = StringEventReader::from_str("<r Id='target'/>");
            let document = reader.next_raw_event().unwrap().unwrap();
            let mut probe =
                SignatureEventValidator::new(&CanonicalizationEngine::builder().build());
            probe.validate_event(&document, reader.interner()).unwrap();
            drive(session.push(&document, reader.interner()).unwrap()).unwrap();
            let root = reader.next_raw_event().unwrap().unwrap();
            let root_charge = probe.validate_event(&root, reader.interner()).unwrap();
            let (event, charge) = if apex {
                (root, root_charge)
            } else {
                drive(session.push(&root, reader.interner()).unwrap()).unwrap();
                let end = reader.next_raw_event().unwrap().unwrap();
                let charge = probe.validate_event(&end, reader.interner()).unwrap();
                (end, charge)
            };
            session.work = profile::MAX_WORK - charge;
            failure(
                session.push(&event, reader.interner()).and_then(drive),
                "streaming signature canonicalization work limit exceeded",
            );
            assert_eq!(session.work, profile::MAX_WORK + if apex { 15 } else { 4 });
            failure(
                session.finish(),
                "streaming signature canonicalization work limit exceeded",
            );
        }
    }

    #[test]
    fn a_finished_sibling_cannot_leak_namespace_bindings_into_a_target() {
        let memory = GlobalPool::new();
        let reference = profile::reference(
            "#t",
            "urn:test",
            &CanonicalizationEngine::builder().build(),
            Vec::new(),
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let mut reader =
            StringEventReader::from_str("<r><a xmlns:p='urn:leak'/><target Id='t'/></r>");
        let mut checked_target = false;
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            drive(session.push(&event, reader.interner()).unwrap()).unwrap();
            if matches!(&event, XmlEvent::StartElement { name, .. } if reader.interner().resolve(name.local) == "target")
            {
                let names = session.names.as_ref().unwrap();
                assert!(
                    session
                        .bindings
                        .values()
                        .all(|uri| names.resolve(*uri) != "urn:leak")
                );
                assert_eq!(session.references[0].pending.bytes, b"<target Id=\"t\">");
                checked_target = true;
            }
        }
        assert!(checked_target);
        drive(session.finish().unwrap()).unwrap();
    }

    #[test]
    fn work_equality_and_one_over_cover_validator_and_reference_emit() {
        let memory = GlobalPool::new();
        for reference_count in [0, 1] {
            for extra in [0, 1] {
                let references = (0..reference_count)
                    .map(|_| {
                        profile::reference(
                            "",
                            "urn:test",
                            &CanonicalizationEngine::builder().build(),
                            Vec::new(),
                        )
                        .unwrap()
                    })
                    .collect();
                let mut session = Session::new(references, &memory);
                let mut reader = StringEventReader::from_str("<r/>");
                drive(
                    session
                        .push(
                            &reader.next_raw_event().unwrap().unwrap(),
                            reader.interner(),
                        )
                        .unwrap(),
                )
                .unwrap();
                let root = reader.next_raw_event().unwrap().unwrap();
                session.work = profile::MAX_WORK - 3 * (reference_count + 1) + extra;
                let result = session.push(&root, reader.interner()).and_then(drive);
                if extra == 0 {
                    result.unwrap();
                    assert_eq!(session.work, profile::MAX_WORK);
                    assert!(session.ready);
                    // Empty text costs nothing at equality; the first actual byte must fail.
                    drive(
                        session
                            .push(&XmlEvent::Text("".into()), reader.interner())
                            .unwrap(),
                    )
                    .unwrap();
                    failure(
                        session
                            .push(&XmlEvent::Text("x".into()), reader.interner())
                            .and_then(drive),
                        "streaming signature canonicalization work limit exceeded",
                    );
                } else {
                    failure(
                        result,
                        "streaming signature canonicalization work limit exceeded",
                    );
                }
                failure(
                    session.push(&XmlEvent::EndDocument, reader.interner()),
                    "streaming signature canonicalization work limit exceeded",
                );
                failure(
                    session.finish(),
                    "streaming signature canonicalization work limit exceeded",
                );
            }
        }
    }

    #[test]
    fn event_counter_overflow_is_terminal() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        session.event = u64::MAX;
        let names = Interner::new();
        failure(
            session.push(&XmlEvent::StartDocument { declaration: None }, &names),
            "event counter exhausted",
        );
        failure(session.finish(), "event counter exhausted");
    }

    #[test]
    fn completed_payload_rejects_later_events_and_retains_the_error() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let mut reader = StringEventReader::from_str("<r/>");
        while let Some(event) = reader.next_raw_event() {
            drive(session.push(&event.unwrap(), reader.interner()).unwrap()).unwrap();
        }
        failure(
            session.push(&XmlEvent::EndDocument, reader.interner()),
            "event signature session has ended",
        );
        failure(session.finish(), "event signature session has ended");
    }

    #[test]
    fn id_aliases_on_one_element_do_not_look_like_distinct_payload_targets() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let mut reader = StringEventReader::from_str("<r Id='same' ID='same' id='same'/>");
        while let Some(event) = reader.next_raw_event() {
            drive(session.push(&event.unwrap(), reader.interner()).unwrap()).unwrap();
        }
        assert_eq!(session.ids.len(), 1);
        assert_eq!(session.id_size, "same".len());
        drive(session.finish().unwrap()).unwrap();
    }

    #[test]
    fn public_event_over_attribute_limit_fails_before_interning_any_names() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let start_doc = crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
            declaration: None,
        });
        drive(session.push_public(&start_doc).unwrap()).unwrap();
        assert_eq!(session.name_bytes, 0);

        let attr_names: Vec<String> = (0..4097).map(|i| format!("excess_attr_{i}")).collect();
        let attrs: Vec<_> = attr_names
            .iter()
            .map(|name| crate::model::Attribute {
                name: crate::model::XmlName::new(name),
                value: "v",
            })
            .collect();
        let wide = crate::model::XmlEvent::start_element(crate::model::XmlName::new("excess_root"))
            .with_attributes(&attrs)
            .unwrap();
        let err = session
            .push_public(&wide)
            .expect_err("constructed event over attribute limit must fail");
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            session.name_bytes, 0,
            "oversized constructed event must not intern any names before failing"
        );
        let names = session.names.as_ref().unwrap();
        assert!(names.get("excess_root").is_none());
        assert!(names.get("excess_attr_0").is_none());
    }

    #[test]
    fn id_count_and_bytes_exact_and_one_over() {
        let memory = GlobalPool::new();
        for count_limit in [false, true] {
            for extra in [0, 1] {
                let mut session = Session::new(Vec::new(), &memory);
                let mut reader = StringEventReader::from_str("<r Id='x'/>");
                drive(
                    session
                        .push(
                            &reader.next_raw_event().unwrap().unwrap(),
                            reader.interner(),
                        )
                        .unwrap(),
                )
                .unwrap();
                if count_limit {
                    for id in 0..profile::MAX_IDS - 1 + extra {
                        session.ids.insert(format!("id{id}"), 1);
                    }
                } else {
                    session.id_size = profile::MAX_CONTEXT - 1 + extra;
                }
                let event = reader.next_raw_event().unwrap().unwrap();
                let result = session.push(&event, reader.interner()).and_then(drive);
                if extra == 0 {
                    result.unwrap();
                    assert!(session.ids.contains_key("x"));
                    if count_limit {
                        assert_eq!(session.ids.len(), 65_536);
                    } else {
                        assert_eq!(session.id_size, 4 * 1024 * 1024);
                    }
                    while let Some(event) = reader.next_raw_event() {
                        drive(session.push(&event.unwrap(), reader.interner()).unwrap()).unwrap();
                    }
                    drive(session.finish().unwrap()).unwrap();
                } else {
                    failure(result, "streaming signature ID metadata limit exceeded");
                    assert!(!session.ids.contains_key("x"));
                    failure(
                        session.finish(),
                        "streaming signature ID metadata limit exceeded",
                    );
                }
            }
        }
    }

    #[test]
    fn push_many_public_propagates_post_end_ready_and_begin_public_errors() {
        let memory = GlobalPool::new();
        let mut session = Session::new(Vec::new(), &memory);
        let events = [
            crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
                declaration: None,
            }),
            crate::model::XmlEvent::start_element(crate::model::XmlName::new("r")),
            crate::model::XmlEvent::new(crate::model::EventKind::EndElement {
                name: crate::model::XmlName::new("r"),
            }),
            crate::model::XmlEvent::new(crate::model::EventKind::EndDocument),
            crate::model::XmlEvent::new(crate::model::EventKind::Text("after")),
        ];
        let result = session.push_many_public(events.iter()).and_then(drive);
        failure(result, "event signature session has ended");
    }

    #[cfg(feature = "std")]
    #[test]
    fn non_id_attribute_matching_target_value_still_settles_synchronously() {
        use crate::dom::campaign_work::{self, Work};

        let memory = GlobalPool::new();
        let reference = profile::reference(
            "#target",
            "urn:digest",
            &CanonicalizationEngine::builder().build(),
            Vec::new(),
        )
        .unwrap();
        let mut session = Session::new(vec![reference], &memory);
        let start = crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
            declaration: None,
        });
        drive(session.push_public(&start).unwrap()).unwrap();
        let attrs = [crate::model::Attribute {
            name: crate::model::XmlName::new("label"),
            value: "target",
        }];
        let element = crate::model::XmlEvent::start_element(crate::model::XmlName::new("root"))
            .with_attributes(&attrs)
            .unwrap();
        let ((), work) = campaign_work::observe(|| {
            drive(session.push_public(&element).unwrap()).unwrap();
        });
        assert_eq!(
            work.get(&Work::SignatureAsyncDispatch)
                .copied()
                .unwrap_or_default(),
            0
        );
    }

    #[test]
    fn second_whole_document_reference_marks_its_own_active_bit_for_chunk_flushing() {
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder().build();
        let references = vec![
            profile::reference("#target", "urn:digest", &engine, Vec::new()).unwrap(),
            profile::reference("", "urn:digest", &engine, Vec::new()).unwrap(),
        ];
        let mut session = Session::new(references, &memory);
        let id_attrs = [crate::model::Attribute {
            name: crate::model::XmlName::new("Id"),
            value: "target",
        }];
        let large_text = "a".repeat(COALESCE + 512);
        let events = [
            crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
                declaration: None,
            }),
            crate::model::XmlEvent::start_element(crate::model::XmlName::new("r")),
            crate::model::XmlEvent::new(crate::model::EventKind::Text(&large_text)),
            crate::model::XmlEvent::start_element(crate::model::XmlName::new("t"))
                .with_attributes(&id_attrs)
                .unwrap(),
            crate::model::XmlEvent::new(crate::model::EventKind::EndElement {
                name: crate::model::XmlName::new("t"),
            }),
            crate::model::XmlEvent::new(crate::model::EventKind::EndElement {
                name: crate::model::XmlName::new("r"),
            }),
            crate::model::XmlEvent::new(crate::model::EventKind::EndDocument),
        ];
        for event in &events {
            drive(session.push_public(event).unwrap()).unwrap();
        }
        drive(session.finish().unwrap()).unwrap();
    }
}
