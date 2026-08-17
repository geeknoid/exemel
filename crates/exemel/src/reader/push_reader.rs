//! Parse XML without performing input or output operations.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Error;
use crate::Interner;
use crate::Position;
use crate::{Attribute, NamespaceBinding, XmlEvent};

use super::{PushReaderStep, ResourceRequest};
use crate::reader::attribute_default_decl::AttributeDefaultDecl;
use crate::reader::declared_id_attribute::DeclaredIdAttribute;
use crate::reader::options::ReaderOptions;
use crate::reader::parser::Parser;
use crate::reader::step::Step;
use crate::reader::xml_space::XmlSpace;

/// An XML parser that is fed input instead of fetching it.
///
/// Every reader uses this parser.
/// Your application supplies a buffer and states whether more input can follow.
/// The parser returns an event, a request for input or a resource, the end of the document, or an error.
/// It performs no I/O.
/// Name-storage exhaustion returns [`Error::capacity_exceeded`] through the event result.
/// A name limit of the options returns [`Error::resource_limit`] instead.
///
/// [`StringEventReader`](crate::stream::adapters::StringEventReader) and [`IoEventReader`](crate::stream::adapters::IoEventReader) wrap this type.
/// They differ only in where their bytes come from.
///
/// # The buffer is a parameter, not a field
/// [`next_event`](Self::next_event) borrows your buffer and returns events that borrow from it.
/// This avoids copying input when a wrapper uses the parser.
/// For example, `StringEventReader<'a>` events borrow your `&'a str` for its lifetime without copies at chunk boundaries.
/// Letting the parser own the buffer requires a copy at each refill.
///
/// # Bounded memory
/// A caller feeding a document in chunks reclaims the parsed prefix with
/// [`consumed`](Self::consumed) and [`release_consumed`](Self::release_consumed), so peak memory
/// depends on the largest XML construct rather than the whole document.
/// The parser also keeps each distinct name for its whole life.
/// [`ReaderOptions::max_distinct_names`] and [`ReaderOptions::max_distinct_name_bytes`] limit that memory.
#[derive(Debug)]
pub(crate) struct PushReader {
    parser: Parser,
    failure: Option<Error>,
    failure_reported: bool,
    source_uri: Option<Box<str>>,
    resources_configured: bool,
    recover: bool,
}

impl Default for PushReader {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    #[test]
    fn zero_campaign_deferring_a_reported_failure_does_not_hide_the_next_failure() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        reader.cancel_pending_resource();
        assert!(matches!(reader.failure_step(), Some(Step::Error(_))));
        assert!(matches!(reader.failure_step(), Some(Step::Done)));
        reader.defer_resource();
        assert!(reader.failure_step().is_none());
        reader.fail_resource(Error::invalid_state(Position::START).with_context("next request"));
        assert!(matches!(
            reader.failure_step(),
            Some(Step::Error(error)) if error.context() == Some("next request")
        ));
        assert!(matches!(reader.failure_step(), Some(Step::Done)));
    }

    #[test]
    fn dec10_reported_failures_are_retained_without_being_reported_twice() {
        let mut reader = PushReader::new();
        let expected = Error::invalid_state(Position::START).with_context("reader failure");
        assert_eq!(reader.report_failure(expected.clone()), expected);
        assert_eq!(reader.failure(), Some(&expected));
        assert!(matches!(reader.failure_step(), Some(Step::Done)));
        reader
            .prepare_reusing("<?xml\0")
            .expect("an already failed reader must not prepare another input");
        assert_eq!(reader.failure(), Some(&expected));
    }

    #[test]
    fn dec10_complete_character_checks_reject_incomplete_declarations_with_illegal_characters() {
        let mut reader = PushReader::new();
        assert!(
            reader
                .check_chars("<?xml \0", true)
                .expect_err("complete input must not defer character checking")
                .is_well_formedness()
        );
    }

    #[test]
    fn dec10_zero_name_capacity_grows_and_preserves_id_default_declarations() {
        let mut reader = PushReader::with_name_capacity(&ReaderOptions::default(), 0);
        let xml = r#"<!DOCTYPE r [<!ATTLIST r code ID "entry">]><r/>"#;
        loop {
            let step = reader.next_owned_step(xml, true);
            if matches!(step, Step::Done) {
                break;
            }
            assert!(matches!(step, Step::Event(_)), "expected another XML event");
        }
        let defaults: Vec<_> = reader.attribute_defaults().collect();
        assert_eq!(defaults.len(), 1);
        assert!(defaults[0].is_id());
        assert!(!defaults[0].is_fixed());
    }

    #[test]
    fn resource_configuration_preserves_the_original_base_and_recovery_policy() {
        for recover in [false, true] {
            let mut reader =
                PushReader::with_resource_requests(&ReaderOptions::default().with_recover(recover));
            assert_eq!(reader.is_recovering(), recover);
            assert!(!reader.failure_reported);
            assert!(!reader.resources_configured);
            reader.enable_resource_requests(None);
            assert_eq!(reader.parser.resource_base_uri.as_deref(), Some(""));
            assert!(reader.resources_configured);
            reader.enable_resource_requests(Some("ignored.xml"));
            assert_eq!(reader.parser.resource_base_uri.as_deref(), Some(""));
            reader.set_resource_base_uri("original.xml");
            assert_eq!(
                reader.parser.resource_base_uri.as_deref(),
                Some("original.xml")
            );
        }
    }

    #[test]
    fn cancelling_or_failing_a_resource_reports_each_new_failure_once() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        reader.cancel_pending_resource();
        assert!(matches!(reader.failure_step(), Some(Step::Error(_))));
        assert!(matches!(reader.failure_step(), Some(Step::Done)));
        reader.cancel_pending_resource();
        assert!(matches!(reader.failure_step(), Some(Step::Error(_))));
        let expected = Error::invalid_state(Position::START).with_context("resource failure");
        reader.fail_resource(expected.clone());
        assert!(matches!(reader.failure_step(), Some(Step::Error(error)) if error == expected));
        assert!(matches!(reader.failure_step(), Some(Step::Done)));
        reader
            .prepare_reusing("<unclosed")
            .expect("campaign fixture must succeed");
        reader.answer_resource("unused.xml", None);
        assert!(reader.failure().is_none());
        assert!(!reader.failure_reported);
    }
}

impl PushReader {
    /// Create a push reader with default options.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_options(&ReaderOptions::default())
    }

    /// Create a push reader with custom options.
    ///
    /// Copies `options` without retaining the configuration borrow.
    #[must_use]
    pub(crate) fn with_options(options: &ReaderOptions) -> Self {
        Self::with_name_capacity(
            options,
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:ac918a022be1 The default name capacity is solely an allocation hint. The interner installs the same builtins and name limits, and grows for the same parsed names.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:a312d8d7d171 The default name capacity is solely an allocation hint. The interner installs the same builtins and name limits, and grows for the same parsed names.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:655d0aa27ad1 The default name capacity is solely an allocation hint. The interner installs the same builtins and name limits, and grows for the same parsed names.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:ffc12df1fcda The default name capacity is solely an allocation hint. The interner installs the same builtins and name limits, and grows for the same parsed names.")]
            64,
        )
    }
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "The extra builtin lookup or changed initial name allocation preserves every builtin/dynamic atom and resource limit; backing insertion recognizes the already-interned builtin. Campaign: 45a6187aa030.")]
    pub(super) fn with_name_capacity(options: &ReaderOptions, names: usize) -> Self {
        let interner = Parser::name_interner(
            // #[gamma::skip(expr.increment, tag="equivalent", reason="Production callers pass either 64 or an input-derived hint clamped to 64..=2048, so increment cannot overflow. The hint affects only allocation; configured name limits and actual atoms are installed independently.")]
            names,
        );
        Self {
            parser: Parser::with_interner(*options, interner),
            failure: None,
            failure_reported:
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:7137ba63b711 The initial failure-reported flag is unread while failure is absent. Every later transition that installs a failure explicitly sets this flag before the failure can be observed.")]
            false,
            source_uri: None,
            resources_configured: false,
            recover: options.recover(),
        }
    }

    /// Create a push reader that suspends on external references instead of skipping them.
    ///
    /// Copies `options` without retaining the configuration borrow.
    ///
    /// The reader stops and returns [`PushReaderStep::NeedResource`].
    /// Load the resource synchronously or asynchronously, then consume the request with its answer.
    ///
    /// Your application must restrict which resources it fetches.
    #[must_use]
    pub(crate) fn with_resource_requests(options: &ReaderOptions) -> Self {
        let mut parser = Parser::new(*options);
        parser.request_resources = true;
        Self {
            parser,
            failure: None,
            failure_reported: false,
            source_uri: None,
            resources_configured: false,
            recover: options.recover(),
        }
    }

    pub(crate) fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    pub(crate) fn with_source_size_checked_externally(mut self) -> Self {
        self.parser.document_size_limit = None;
        self
    }

    pub(super) fn set_resource_base_uri(&mut self, uri: &str) {
        self.source_uri = Some(uri.into());
        self.parser.resource_base_uri = Some(uri.into());
    }

    pub(crate) fn base_uri(&self) -> Option<&str> {
        self.source_uri.as_deref()
    }

    pub(crate) fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        self.parser
            .event_base_uri
            .as_deref()
            .map(crate::model::EventOrigin::new)
    }

    pub(super) const fn options(&self) -> &ReaderOptions {
        self.parser.options()
    }

    pub(crate) const fn is_recovering(&self) -> bool {
        self.recover
    }

    /// Whether events read so far satisfy the unchecked document writer.
    ///
    /// Recovery admits documents the writer rejects. XML 1.1 content can hold restricted
    /// characters and line-end characters that must be written as character references.
    pub(crate) const fn emits_writer_safe_events(&self) -> bool {
        self.parser.emits_writer_safe_events()
    }

    #[expect(
        clippy::inline_always,
        reason = "check resource configuration once in the prepared loop"
    )]
    #[inline(always)]
    pub(super) fn enable_resource_requests(&mut self, base_uri: Option<&str>) {
        if !self.resources_configured {
            self.configure_resources(base_uri);
        }
    }

    #[cold]
    fn configure_resources(&mut self, base_uri: Option<&str>) {
        self.parser.request_resources = true;
        self.resources_configured = true;
        self.parser.resource_base_uri =
            Some(self.source_uri.as_deref().or(base_uri).unwrap_or("").into());
    }

    pub(super) fn answer_resource(&mut self, system_id: &str, text: Option<&str>) {
        self.failure = None;
        self.failure_reported = false;
        self.parser.provide_resource(system_id, text);
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn defer_resource(&mut self) {
        self.failure = None;
    }

    pub(super) fn cancel_pending_resource(&mut self) {
        self.failure = Some(Error::cancelled(Position::START));
        self.failure_reported = false;
    }

    pub(super) fn fail_resource(&mut self, error: Error) {
        self.failure = Some(error);
        self.failure_reported = false;
    }

    pub(super) fn report_failure(&mut self, error: Error) -> Error {
        self.failure = Some(error.clone());
        self.failure_reported = true;
        error
    }

    fn failure_step(&mut self) -> Option<Step<'static>> {
        self.failure.as_ref().map(|error| {
            if self.failure_reported {
                Step::Done
            } else {
                self.failure_reported = true;
                Step::Error(error.clone())
            }
        })
    }

    /// Make progress against `input`.
    ///
    /// `input` contains all document text seen since the last offset passed to [`release_consumed`](Self::release_consumed).
    /// It is not just the newest chunk.
    /// While more input can arrive, pass `complete = false`.
    /// Input that ends inside an XML construct then produces [`PushReaderStep::NeedMore`] instead of an error.
    /// At end of input, pass `true` so the reader reports incomplete constructs as errors.
    pub(crate) fn next_event<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> PushReaderStep<'b, '_> {
        let step = self
            .failure_step()
            .unwrap_or_else(|| self.parser.next_event(input, complete));
        self.map_step(step)
    }

    /// Process `input` and return an owned event.
    ///
    /// Use this when you must refill or drop the buffer before the event is no longer needed.
    /// This copies the event's text.
    /// If the buffer outlives the event, prefer [`next_event`](Self::next_event).
    #[cfg(any(feature = "std", test))]
    pub(crate) fn next_owned_event(
        &mut self,
        input: impl AsRef<str>,
        complete: bool,
    ) -> PushReaderStep<'static, '_> {
        let step = self.next_owned_step(input.as_ref(), complete);
        self.map_step(step)
    }

    pub(super) fn next_owned_step(&mut self, input: &str, complete: bool) -> Step<'static> {
        self.failure_step()
            .unwrap_or_else(|| self.parser.next_event_owned(input, complete))
    }

    // #[gamma::skip(fn_value.bool_false, tag = "equivalent", reason = "Dec10:0d9768e2b4d3 A false lending preflight retains the owned/snapshot parse path, with identical events, limits, origins, errors, and terminal states. No parse effect is discarded.")]
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:7cf5268bf471 A false lending preflight retains the owned/snapshot parse path, with identical events, limits, origins, errors, and terminal states. No parse effect is discarded.")]
    #[inline]
    pub(super) fn can_lend_next(&self, input: &str, complete: bool) -> bool {
        self.parser.can_lend_next(input, complete)
    }

    /// The next event once [`can_lend_next`](Self::can_lend_next) has approved it.
    #[inline]
    pub(super) fn next_lending_event<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> Result<Option<XmlEvent<'b>>, Error> {
        let step = self
            .failure_step()
            .unwrap_or_else(|| self.parser.next_buffered_event(input, complete));
        step.into_event_result()
            .expect("buffer preflight rules out suspending for input or a resource")
    }

    /// Advance a reader that cannot supply external resources.
    ///
    /// `Ok(None)` means the reader needs more input or has reached the end of the document; with
    /// complete input, only the latter.
    #[cfg(any(
        test,
        feature = "readwrite-dom",
        feature = "readonly-dom",
        feature = "c14n",
        feature = "xsd"
    ))]
    pub(crate) fn next_event_without_resources<'b>(
        &mut self,
        input: &'b str,
        complete: bool,
    ) -> Result<Option<XmlEvent<'b>>, Error> {
        let step = self
            .failure_step()
            .unwrap_or_else(|| self.parser.next_event(input, complete));
        match step {
            Step::Event(event) => Ok(Some(event)),
            Step::Error(error) => Err(error),
            Step::Done | Step::NeedMore => Ok(None),
            Step::NeedResource { .. } => Err(resource_requests_unsupported()),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader event loop"
    )]
    #[inline(always)]
    #[cfg(any(test, feature = "readonly-dom", feature = "internal-bench"))]
    pub(super) fn next_event_prepared<'b>(
        &mut self,
        input: &'b str,
    ) -> Result<Option<XmlEvent<'b>>, Error> {
        if let Some(error) = &self.failure {
            if self.failure_reported {
                return Ok(None);
            }
            self.failure_reported = true;
            return Err(error.clone());
        }
        self.parser.next_event_prepared(input)
    }

    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader event loop"
    )]
    #[inline(always)]
    pub(super) fn next_event_prepared_reusing<'b>(
        &mut self,
        input: &'b str,
        attributes: &mut Option<Vec<Attribute<'b>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
    ) -> Option<Result<XmlEvent<'b>, Error>> {
        if let Some(error) = &self.failure {
            if self.failure_reported {
                return None;
            }
            self.failure_reported = true;
            return Some(Err(error.clone()));
        }
        self.parser
            .next_event_prepared_reusing(input, attributes, namespaces)
    }

    pub(super) fn prepare_reusing(&mut self, input: &str) -> Result<(), Error> {
        if self.failure.is_some() {
            return Ok(());
        }
        self.parser.prepare_reusing(input)
    }

    #[expect(
        clippy::inline_always,
        reason = "prepared resource-aware string-reader loop"
    )]
    #[inline(always)]
    pub(super) fn next_event_prepared_with_resources<'b>(
        &mut self,
        input: &'b str,
        attributes: &mut Option<Vec<Attribute<'b>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> Result<(), Error>,
    ) -> Option<Result<XmlEvent<'b>, Error>> {
        if self.parser.resource_requests_can_suspend(input) {
            return self
                .next_prepared_resource_event(input, on_resource)
                .transpose();
        }
        if let Some(error) = &self.failure {
            if self.failure_reported {
                return None;
            }
            self.failure_reported = true;
            return Some(Err(error.clone()));
        }
        self.parser
            .next_event_prepared_reusing(input, attributes, namespaces)
    }

    #[cold]
    fn next_prepared_resource_event<'b>(
        &mut self,
        input: &'b str,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> Result<(), Error>,
    ) -> Result<Option<XmlEvent<'b>>, Error> {
        loop {
            match self.next_event(input, true) {
                PushReaderStep::Event(event) => return Ok(Some(event)),
                PushReaderStep::Error(error) => return Err(error),
                PushReaderStep::NeedResource(request) => {
                    if let Err(error) = on_resource(request) {
                        self.fail_resource(error);
                    }
                }
                step => {
                    assert!(
                        matches!(step, PushReaderStep::Eof),
                        "complete input never suspends for more input"
                    );
                    return Ok(None);
                }
            }
        }
    }

    /// Check the legality of every character that `input` adds since the last check.
    ///
    /// Event steps run the same check, so calling it first changes only when its error appears.
    pub(super) fn check_chars(&mut self, input: &str, complete: bool) -> crate::Result<()> {
        self.parser.check_chars(input, complete)
    }

    /// How many leading bytes of the input have been fully parsed and can be discarded.
    #[must_use]
    pub(crate) fn consumed(&self) -> usize {
        self.parser.consumed_offset()
    }

    /// Tell the parser that `n` leading bytes are about to be dropped from the front of `input`.
    ///
    /// Get `n` from [`consumed`](Self::consumed), and pass the buffer of the last
    /// [`next_event`](Self::next_event) call while it still holds those bytes.
    /// Before the next call, remove those bytes from the buffer.
    /// Otherwise, parsing and reported positions will no longer match the buffer.
    /// Discarding consumed bytes limits memory use while parsing chunks.
    pub(crate) fn release_consumed(&mut self, input: &str, n: usize) {
        self.parser.compact(input, n);
    }

    /// The position up to which the parser has counted lines and columns, with the byte before
    /// it. After [`release_consumed`](Self::release_consumed) it is the start of the remaining
    /// input, which lets a decoder drop the same bytes without counting them again.
    pub(crate) const fn line_base(&self) -> (Position, u8) {
        self.parser.line_base_position()
    }

    /// The interner holding the names seen so far, shared with a DOM built from this parser.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        self.parser.interner()
    }

    #[cfg(test)]
    pub(super) fn set_name_capacity_limits(&mut self, names: usize, bytes: usize) {
        self.parser.set_name_capacity_limits(names, bytes);
    }

    /// Consume the reader and return its interner.
    #[cfg(any(feature = "readwrite-dom", feature = "internal-bench", test))]
    #[must_use]
    pub(crate) fn into_interner(self) -> Interner {
        self.parser.into_interner()
    }

    /// The in-scope `xml:space` policy after the most recent event.
    #[must_use]
    pub(crate) fn xml_space(&self) -> XmlSpace {
        self.parser.xml_space()
    }

    /// The ID-typed attributes declared so far in the internal subset.
    pub(crate) fn declared_id_attributes(&self) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.parser.declared_id_attributes()
    }

    /// The default attributes declared so far in the internal subset.
    pub(crate) fn attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.parser.attribute_defaults()
    }

    /// The unparsed (`NDATA`) general entities declared in the DTD, as `(name, system-id)` pairs.
    #[must_use]
    pub(crate) fn unparsed_entities(&self) -> &[(Box<str>, Box<str>)] {
        &self.parser.unparsed_entities
    }

    /// How many bytes have been dropped from the front of the caller's buffer, for the facades'
    /// compaction bookkeeping tests.
    #[cfg(all(test, feature = "std"))]
    pub(super) fn base_offset(&self) -> usize {
        self.parser.base_offset
    }

    /// The parser's offset within the current buffer, for the facades' compaction tests.
    #[cfg(all(test, feature = "std"))]
    pub(super) fn position_in_buffer(&self) -> usize {
        self.parser.pos
    }

    /// Force the in-buffer position, so a compaction test can set up a state that would otherwise
    /// need a multi-megabyte document to reach.
    ///
    /// The buffer must hold at least `pos` bytes when it is next compacted, because the
    /// compaction carries the line/column base across them.
    #[cfg(all(test, feature = "std"))]
    pub(super) const fn set_position_in_buffer(&mut self, pos: usize) {
        self.parser.pos = pos;
    }
    fn map_step<'b>(&mut self, step: Step<'b>) -> PushReaderStep<'b, '_> {
        match step {
            Step::Event(event) => PushReaderStep::Event(event),
            Step::Error(error) => PushReaderStep::Error(error),
            Step::Done => PushReaderStep::Eof,
            Step::NeedMore => PushReaderStep::NeedMore,
            Step::NeedResource {
                public_id,
                system_id,
            } => PushReaderStep::NeedResource(ResourceRequest::new(self, public_id, system_id)),
        }
    }
}

/// Report a resource request that a pull reader cannot answer.
pub(crate) fn resource_requests_unsupported() -> Error {
    Error::well_formedness(Position::START)
        .with_context("external resource requested by a reader that cannot supply one")
}

#[cfg(test)]
mod tests {
    use super::{PushReader, ResourceRequest};
    use crate::stream::ReaderOptions;

    #[test]
    fn prepared_entry_points_report_a_resource_failure_once_without_parsing() {
        let error = crate::Error::well_formedness(crate::Position::START)
            .with_context("resource callback failed");
        for entry_point in 0..3 {
            let mut reader = PushReader::new();
            reader.fail_resource(error.clone());
            assert_eq!(reader.prepare_reusing("<"), Ok(()));
            let mut attributes = None;
            let mut namespaces = None;
            let mut requests = 0;
            let mut on_resource = |_: ResourceRequest<'_>| {
                requests += 1;
                Ok(())
            };
            for attempt in 0..2 {
                let actual = match entry_point {
                    0 => reader.next_event_prepared("<valid/>").transpose(),
                    1 => reader.next_event_prepared_reusing(
                        "<valid/>",
                        &mut attributes,
                        &mut namespaces,
                    ),
                    _ => reader.next_event_prepared_with_resources(
                        "<valid/>",
                        &mut attributes,
                        &mut namespaces,
                        &mut on_resource,
                    ),
                };
                assert_eq!(actual, (attempt == 0).then(|| Err(error.clone())));
            }
            assert_eq!(requests, 0);
        }
    }

    #[test]
    fn draining_without_resources_rejects_a_resource_request() {
        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        let xml = "<!DOCTYPE r SYSTEM 'x.dtd'><r/>";
        let mut events = 0;
        let error = loop {
            match reader.next_event_without_resources(xml, true) {
                Ok(Some(_)) => events += 1,
                Ok(None) => break None,
                Err(error) => break Some(error),
            }
        };
        assert!(events > 0);
        assert_eq!(error, Some(super::resource_requests_unsupported()));
    }

    #[test]
    #[expect(clippy::panic, reason = "unexpected test protocol step")]
    fn name_capacity_error_reaches_the_push_reader() {
        let mut reader = PushReader::new();
        let names = reader.interner().len();
        reader.set_name_capacity_limits(names, usize::MAX);
        assert!(matches!(
            reader.next_event("<new/>", false),
            super::PushReaderStep::Event(_)
        ));
        let super::PushReaderStep::Error(error) = reader.next_event("<new/>", false) else {
            panic!("full name storage must report an error");
        };
        assert!(error.is_capacity_exceeded());
        assert_eq!(reader.interner().len(), names);
        assert!(matches!(
            reader.next_event("<new/>", true),
            super::PushReaderStep::Eof
        ));

        let mut lending = PushReader::new();
        assert!(
            lending
                .next_lending_event("<", true)
                .expect("start document precedes tag error")
                .is_some()
        );
        let err = lending
            .next_lending_event("<", true)
            .expect_err("truncated start tag fails");
        lending.failure = Some(err);
        lending.failure_reported = false;
        let _ = lending
            .next_lending_event("<r/>", true)
            .expect_err("poisoned reader replays stored failure");
        assert!(
            lending
                .next_lending_event("<r/>", true)
                .expect("after failure is reported reader yields EOF")
                .is_none()
        );
    }

    // coverage:off -- this test asserts that the unresolved entity emits no text equal to its name.
    #[test]
    fn unavailable_external_subset_cannot_define_entities() {
        use super::PushReaderStep;

        let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
        let xml = "<!DOCTYPE r SYSTEM 'missing.dtd'><r>&absent;</r>";
        let mut completed = false;
        let mut requests = 0;
        for _ in 0..10 {
            let step = reader.next_event(xml, true);
            if let PushReaderStep::NeedResource(request) = step {
                assert_eq!(request.system_id(), "missing.dtd");
                requests += 1;
                request.unavailable();
            } else if let PushReaderStep::Event(event) = step {
                assert!(
                    !matches!(event, crate::XmlEvent::Text(ref text) if text.as_str() == "absent")
                );
                completed |= matches!(event, crate::XmlEvent::EndDocument);
            } else {
                assert!(
                    matches!(step, PushReaderStep::Eof),
                    "complete input must finish"
                );
                break;
            }
        }
        assert_eq!(requests, 1);
        assert!(completed);
    }
    // coverage:on

    /// The push reader reports an illegal character at the same line and column after the caller
    /// has released more than `COMPACT_THRESHOLD` bytes as it does when it keeps the whole document.
    #[test]
    #[expect(clippy::panic, reason = "unexpected test protocol step")]
    fn illegal_character_position_survives_released_input() {
        use super::PushReaderStep;
        use crate::reader::decode_buffer::COMPACT_THRESHOLD;
        use alloc::string::String;
        use core::fmt::Write as _;

        fn first_error(doc: &str, chunk: usize, release: bool) -> (crate::Position, usize) {
            let boundary = |mut at: usize| {
                at = at.min(doc.len());
                while !doc.is_char_boundary(at) {
                    at += 1;
                }
                at
            };
            let mut reader = PushReader::new();
            let mut fed = boundary(chunk);
            let mut buf = String::from(&doc[..fed]);
            let mut released = 0;
            loop {
                match reader.next_event(&buf, fed == doc.len()) {
                    PushReaderStep::Event(_) => {
                        let n = reader.consumed();
                        if release && n >= COMPACT_THRESHOLD {
                            reader.release_consumed(&buf, n);
                            buf.drain(..n);
                            released += n;
                        }
                    }
                    PushReaderStep::NeedMore => {
                        let next = boundary(fed + chunk);
                        buf.push_str(&doc[fed..next]);
                        fed = next;
                    }
                    PushReaderStep::Error(error) => return (error.position(), released),
                    PushReaderStep::Eof | PushReaderStep::NeedResource(_) => {
                        panic!("the illegal character was not reported")
                    }
                }
            }
        }

        let mut doc = String::from("<r>\n");
        for i in 0..3_000 {
            let _ = write!(doc, "<i>line {i} \u{e9}</i>\r\n");
        }
        doc.push_str("<i>bad \u{e9}\u{1}</i></r>");
        let (expected, _) = first_error(&doc, doc.len(), false);
        assert_eq!((expected.line, expected.column), (3_002, 9));
        for chunk in [1_000, 20_000] {
            let (actual, released) = first_error(&doc, chunk, true);
            assert!(
                released >= COMPACT_THRESHOLD,
                "chunk {chunk} released nothing"
            );
            assert_eq!(actual, expected, "chunk {chunk}");
        }
    }
}
