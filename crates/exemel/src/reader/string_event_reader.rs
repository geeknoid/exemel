//! Pull XML events from borrowed UTF-8 input.

use crate::Interner;
use crate::Result;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
use crate::reader::DriveError;
use crate::reader::PushReader;
use crate::reader::attribute_default_decl::AttributeDefaultDecl;
use crate::reader::declared_id_attribute::DeclaredIdAttribute;
use crate::reader::options::ReaderOptions;
use crate::reader::xml_space::XmlSpace;
use crate::stream::{ResourceRequest, adapters::EventReader};
use crate::{Attribute, NamespaceBinding, XmlEvent, XmlText};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem;
#[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
use core::result;
use core::str;

/// A reader that lends events one at a time from a document in a string.
///
/// The reader borrows the string and does not copy it. Event text borrows the string when the
/// text needs no change. Text with an escape such as `&amp;`, or text that needs normalization,
/// is an owned copy. Each text run arrives as one `Text` event.
///
/// The reader starts to parse on the first call to `next_event`. Read through `None` to make
/// sure that the whole document is well-formed. An error appears once and ends the reading.
///
/// The reader reads the internal DTD subset, but it loads no external resources. To load them,
/// call [`EventReader::next_event_with_resources`] for every event, starting with the first.
/// The reader works without the `std` feature.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str(r#"<item id="7">book</item>"#);
/// let _ = reader.next_event().ok_or("missing start document")??;
/// let event = reader.next_event().ok_or("missing start element")??;
///
/// match event.kind() {
///     EventKind::StartElement { name, attributes, .. } => {
///         assert_eq!(name.local, "item");
///         let id = attributes.iter().next().ok_or("missing id attribute")?;
///         assert_eq!(id.value, "7");
///     }
///     _ => return Err("expected start element".into()),
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "consume the reader through None to validate the complete document"]
pub struct StringEventReader<'a> {
    parser: PushReader,
    input: &'a str,
    prepared: bool,
    done: bool,
    attributes: Option<Vec<Attribute<'a>>>,
    namespaces: Option<Vec<NamespaceBinding>>,
    current: Option<XmlEvent<'a>>,
    #[cfg(test)]
    preparation_calls: u8,
}

impl<'a> EventReader<'a> for StringEventReader<'a> {
    fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'a>>> {
        self.next_event()
    }

    #[expect(
        clippy::inline_always,
        reason = "keep decoded events in the consuming document loop"
    )]
    #[inline(always)]
    fn next_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> Result<()>,
    ) -> Option<Result<crate::model::XmlEvent<'_, 'a>>> {
        self.next_raw_event_with_resources(base_uri, on_resource)
            .map(|event| {
                event.map(|event| {
                    let event = &*self.current.insert(event);
                    crate::model::XmlEvent::borrow_parsed_in_memory(
                        event,
                        self.parser.interner(),
                        self.parser.event_origin(),
                        self.parser.emits_writer_safe_events(),
                        self.input,
                        self.parser.options(),
                    )
                })
            })
    }

    fn declared_id_attributes(&self) -> Vec<crate::model::DeclaredIdAttribute<'_>> {
        self.declared_id_attributes().collect()
    }

    fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        self.for_each_unparsed_entity(visit);
    }

    fn base_uri(&self) -> Option<&str> {
        self.base_uri()
    }

    fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        self.parser.event_origin()
    }

    fn is_recovering(&self) -> bool {
        self.parser.is_recovering()
    }
}

impl<'a> StringEventReader<'a> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) const fn emits_writer_safe_events(&self) -> bool {
        self.parser.emits_writer_safe_events()
    }

    #[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
    pub(crate) fn drive_raw_events<E>(
        &mut self,
        consume: impl FnMut(&XmlEvent<'a>, &Interner) -> result::Result<(), E>,
    ) -> result::Result<(), DriveError<E>> {
        if self.done {
            return Ok(());
        }
        let result = super::drive::drive_str_events(self, consume);
        self.done =
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "A successful drive consumes the parser through its terminal phase. Leaving done false only asks that already-finished parser for None on the next operation. Campaign: b71820b53d4f.")]
        result.is_ok() || result.as_ref().is_err_and(DriveError::is_parse);
        result
    }

    #[expect(
        clippy::inline_always,
        reason = "preserve parser and consumer fusion through the lending event facade"
    )]
    #[inline(always)]
    fn next_raw_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> Result<()>,
    ) -> Option<Result<XmlEvent<'a>>> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:2f5e07030db6 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
        self.done {
            return None;
        }
        self.parser.enable_resource_requests(base_uri);
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:ed4d62c37df1 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
        !self.prepared {
            if let Err(error) = self.parser.prepare_reusing(self.input) {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:e27b405bf574 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:71232924bbe8 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                return Some(Err(self.parser.report_failure(error)));
            }
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:d8046c3a5d00 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            self.prepared =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:1ff6bbe392ba Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            true;
        }
        self.reuse_current_buffers();
        match self.parser.next_event_prepared_with_resources(
            self.input,
            &mut self.attributes,
            &mut self.namespaces,
            on_resource,
        ) {
            Some(Ok(event)) => Some(Ok(event)),
            None => {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:9f2f2926d776 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:c824be7b946e Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                None
            }
            Some(Err(error)) => {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:8ba70f57d9d4 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:eef2127ccbbf Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                Some(Err(self.parser.report_failure(error)))
            }
        }
    }

    /// Returns the reader with its source URI set to `uri`.
    ///
    /// The reader resolves a relative system identifier in a resource request against this URI.
    /// Set the URI before you read the first event. It takes precedence over the `base_uri`
    /// argument of [`EventReader::next_event_with_resources`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ResourceRequest;
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let xml = r#"<!DOCTYPE note SYSTEM "../dtd/note.dtd"><note/>"#;
    /// let base = "https://example.org/docs/a.xml";
    /// let mut reader = StringEventReader::from_str(xml).with_base_uri(base);
    /// let mut requested = Vec::new();
    /// let mut answer = |request: ResourceRequest<'_>| {
    ///     requested.push(request.system_id().to_owned());
    ///     request.unavailable();
    ///     Ok(())
    /// };
    /// while let Some(event) = reader.next_event_with_resources(None, &mut answer) {
    ///     event?;
    /// }
    /// assert_eq!(requested, ["https://example.org/dtd/note.dtd"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_base_uri(mut self, uri: impl AsRef<str>) -> Self {
        self.parser.set_resource_base_uri(uri.as_ref());
        self
    }

    /// Returns the source URI that [`Self::with_base_uri`] set, or `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// assert_eq!(StringEventReader::from_str("<a/>").base_uri(), None);
    /// let reader = StringEventReader::from_str("<a/>").with_base_uri("https://example.org/a.xml");
    /// assert_eq!(reader.base_uri(), Some("https://example.org/a.xml"));
    /// ```
    #[must_use]
    pub fn base_uri(&self) -> Option<&str> {
        self.parser.base_uri()
    }

    /// Creates a reader with the default configuration over a string.
    ///
    /// One leading U+FEFF byte-order mark is removed, because it is not content. A later
    /// U+FEFF stays in the text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str("\u{FEFF}<note>Hi</note>");
    /// let mut text = String::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::Text(part) = event?.kind() {
    ///         text.push_str(part);
    ///     }
    /// }
    /// assert_eq!(text, "Hi");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[expect(
        clippy::should_implement_trait,
        reason = "inherent zero-copy constructor mirroring the std naming"
    )]
    pub fn from_str(input: &'a str) -> Self {
        Self::from_str_with_options(input, &ReaderOptions::default())
    }

    /// Creates a reader with the given configuration over a string.
    ///
    /// The reader copies `options` and borrows only `input`. One leading U+FEFF byte-order mark
    /// is removed.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let options = ReaderOptions::hardened();
    /// let mut reader = StringEventReader::from_str_with_options("<!DOCTYPE a><a/>", &options);
    /// let mut failure = None;
    /// while let Some(event) = reader.next_event() {
    ///     failure = event.err().or(failure);
    /// }
    /// assert!(failure.is_some_and(|error| error.is_dtd_prohibited()));
    /// ```
    pub fn from_str_with_options(input: &'a str, options: &ReaderOptions) -> Self {
        // Strip a single leading U+FEFF byte-order mark: `StringEventReader::from_str` receives already-decoded
        // text, and a `String` read from a BOM-prefixed UTF-8 file (e.g. via `String::from_utf8`)
        // retains the BOM as a leading U+FEFF. The byte-oriented decode path strips it upstream; do
        // the same here for parity, so the BOM is not mistaken for content before the root element.
        // Only the *leading* mark is removed — a later U+FEFF is a legitimate zero-width no-break
        // space and is left intact.
        let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
        let names = (
            // #[gamma::skip(arith.div_to_mul, arith.div_to_rem, tag = "equivalent", reason = "The quotient sizes the initial name interner; parse limits and every emitted name/event are independent of its initial allocation. Campaign: c2630ab74f68 2028c49e8599.")]
            input.len() /
        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The quotient sizes the initial name interner; parse limits and every emitted name/event are independent of its initial allocation. Campaign: 56c701219416 c4bce76060c8.")]
        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:1278526b6734 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
        48
        )
        .clamp(
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:a46b6d7d1bfb Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:68a68ccb77f0 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:6ce28b1fc51e Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:efea7ad50b24 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            64,
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:245986afce13 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:f2246836368d Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            2048,
        );
        Self::with_parser(input, PushReader::with_name_capacity(options, names))
    }

    fn with_parser(input: &'a str, parser: PushReader) -> Self {
        StringEventReader {
            parser,
            input,
            prepared: false,
            done: false,
            attributes:
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec10:001d6ed457f1 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            None,
            namespaces:
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec10:131846dff4fb Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
            None,
            current: None,
            #[cfg(test)]
            preparation_calls: 0,
        }
    }

    /// Creates a reader with the default configuration over UTF-8 bytes.
    ///
    /// The reader borrows the bytes and does not copy them. It does not detect other encodings.
    /// For other encodings, use [`ByteReader`](crate::stream::ByteReader), or `IoEventReader`
    /// with the `std` feature.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_utf8(b"<root/>")?;
    /// let _ = reader.next_event().ok_or("missing start document")??;
    /// let event = reader.next_event().ok_or("missing root element")??;
    ///
    /// match event.kind() {
    ///     EventKind::StartElement { name, empty, .. } => {
    ///         assert_eq!(name.local, "root");
    ///         assert!(empty);
    ///     }
    ///     _ => return Err("expected root element".into()),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the bytes are not valid UTF-8. For this error,
    /// [`Error::is_invalid_encoding`](crate::Error::is_invalid_encoding) is `true`.
    pub fn from_utf8(input: &'a [u8]) -> Result<Self> {
        let s = str::from_utf8(input)?;
        Ok(Self::from_str(s))
    }

    /// Access the name table for this reader's events.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        self.parser.interner()
    }

    /// Consume the reader and return its interner.
    #[cfg(any(feature = "readwrite-dom", feature = "internal-bench", test))]
    #[must_use]
    pub(crate) fn into_interner(self) -> Interner {
        self.parser.into_interner()
    }

    /// Returns the `xml:space` setting in scope after the last event.
    ///
    /// An `xml:space="preserve"` attribute asks applications to keep all whitespace in the
    /// element and its descendants.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlSpace};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<doc><code xml:space="preserve"> x </code></doc>"#;
    /// let mut reader = StringEventReader::from_str(xml);
    /// let mut preserved = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if matches!(event?.kind(), EventKind::Text(_)) {
    ///         preserved.push(reader.xml_space() == XmlSpace::Preserve);
    ///     }
    /// }
    /// assert_eq!(preserved, [true]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn xml_space(&self) -> XmlSpace {
        self.parser.xml_space()
    }

    /// Return the ID-typed attributes declared so far in the internal subset.
    pub(crate) fn raw_declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.parser.declared_id_attributes()
    }

    /// Return default attributes declared so far in the internal subset.
    pub(super) fn raw_attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.parser.attribute_defaults()
    }

    /// Returns the `ID` attribute declarations that the reader found in the DTD so far.
    ///
    /// The items borrow their names from the reader, so nothing is copied. See
    /// [`DeclaredIdAttribute`](crate::model::DeclaredIdAttribute) for an example.
    pub fn declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = crate::model::DeclaredIdAttribute<'_>> {
        self.raw_declared_id_attributes()
            .map(|decl| crate::model::DeclaredIdAttribute::from_raw(decl, self.interner()))
    }

    /// Returns the default attribute values that the reader found in the DTD so far.
    ///
    /// The items borrow their names and values from the reader, so nothing is copied. See
    /// [`AttributeDefaultDecl`](crate::model::AttributeDefaultDecl) for an example.
    pub fn attribute_defaults(
        &self,
    ) -> impl Iterator<Item = crate::model::AttributeDefaultDecl<'_>> {
        self.raw_attribute_defaults()
            .map(|decl| crate::model::AttributeDefaultDecl::from_raw(decl, self.interner()))
    }

    /// Calls `visit` with the name and the system identifier of each unparsed entity, in order.
    ///
    /// An unparsed entity is a DTD entity with an `NDATA` notation. The strings borrow the
    /// reader. See [`EventReader::for_each_unparsed_entity`] for an example.
    pub fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        for (name, system_id) in self.parser.unparsed_entities() {
            visit(name, system_id);
        }
    }

    /// Returns the names of the unparsed (`NDATA`) entities that the DTD declares.
    ///
    /// Schema validation checks `xs:ENTITY` and `xs:ENTITIES` values against these names
    /// (XSD Datatypes §3.4.11).
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<!DOCTYPE doc [
    ///     <!NOTATION png SYSTEM "image/png">
    ///     <!ENTITY logo SYSTEM "logo.png" NDATA png>
    /// ]><doc/>"#;
    /// let mut reader = StringEventReader::from_str(xml);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// assert_eq!(reader.unparsed_entity_names(), [Box::from("logo")]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn unparsed_entity_names(&self) -> Vec<Box<str>> {
        self.parser
            .unparsed_entities()
            .iter()
            .map(|(name, _sys)| name.clone())
            .collect()
    }

    /// Returns the next event, or `None` at the end of the document.
    ///
    /// The event borrows the reader, so use it before you call this method again. After an
    /// error or the end of the input, every read method returns `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str("<list><item/><item/></list>");
    /// let mut items = 0;
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::StartElement { name, .. } = event?.kind() {
    ///         items += usize::from(name.local == "item");
    ///     }
    /// }
    /// assert_eq!(items, 2);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `Some(Err(_))` for malformed XML, a feature that the configuration rejects, or
    /// a limit that the input exceeds. The error ends the reading, so later calls return
    /// `None`.
    #[cfg_attr(
        test,
        expect(
            clippy::semicolon_outside_block,
            reason = "the preparation counter exists only in native tests"
        )
    )]
    #[expect(
        clippy::inline_always,
        reason = "measured public pull-reader event loop"
    )]
    #[inline(always)]
    pub fn next_event(&mut self) -> Option<Result<crate::model::XmlEvent<'_, 'a>>> {
        if self.done {
            return None;
        }
        if !self.prepared {
            self.prepared = true;
            #[cfg(test)]
            {
                self.preparation_calls += 1;
            }
            if let Err(error) = self.parser.prepare_reusing(self.input) {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:d27203ef0c21 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:aca014193021 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                return Some(Err(error));
            }
        }
        self.reuse_current_buffers();
        match self.parser.next_event_prepared_reusing(
            self.input,
            &mut self.attributes,
            &mut self.namespaces,
        ) {
            Some(Ok(event)) => {
                let event = &*self.current.insert(event);
                Some(Ok(crate::model::XmlEvent::borrow_parsed_in_memory(
                    event,
                    self.parser.interner(),
                    self.parser.event_origin(),
                    self.parser.emits_writer_safe_events(),
                    self.input,
                    self.parser.options(),
                )))
            }
            None => {
                self.done = true;
                None
            }
            Some(Err(error)) => {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:8bac1c52fff9 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:f84955d91d22 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                Some(Err(error))
            }
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "reuse lending-event buffers in both prepared reader loops"
    )]
    #[inline(always)]
    fn reuse_current_buffers(&mut self) {
        // These common variants own no heap data; forgetting them avoids out-of-line drop glue.
        match self.current.take() {
            Some(XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            }) => {
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:f162e9ef370a Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                attributes.capacity() !=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:70dc2de43bd9 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                0
                {
                    self.attributes = Some(attributes);
                }
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:50abdc74d36e Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:d808528c3512 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:492945053ff9 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                // #[gamma::skip(relational.ne_to_eq, tag = "equivalent", reason = "Dec10:0e36bd3e2947 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                namespaces.capacity() !=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:b8fb1b0513d2 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                0
                {
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:cd79b253fddc Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                    self.namespaces =
                    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:75bc35855d2f Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                    Some(namespaces);
                }
            }
            Some(
                event @ (XmlEvent::EndElement { .. }
                | XmlEvent::Text(XmlText::Borrowed(_))
                | XmlEvent::EndDocument),
            ) => mem::forget(event),
            None => {}
            Some(event) => drop(event),
        }
    }

    #[cfg_attr(
        test,
        expect(
            clippy::semicolon_outside_block,
            reason = "the preparation counter exists only in native tests"
        )
    )]
    #[expect(
        clippy::inline_always,
        reason = "preserve the prepared pull-reader loop through the lending event facade"
    )]
    #[cfg(any(test, feature = "readonly-dom", feature = "internal-bench"))]
    #[inline(always)]
    pub(crate) fn next_raw_event(&mut self) -> Option<Result<XmlEvent<'a>>> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:55cddea20743 Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
        self.done {
            return None;
        }
        if !self.prepared {
            self.prepared = true;
            #[cfg(test)]
            {
                self.preparation_calls += 1;
            }
            if let Err(error) = self.parser.prepare_reusing(self.input) {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:ff29b318298d Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                self.done =
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:2ecc36e8152b Constructor constants and Option<Vec> states only provision reusable empty buffers; reuse predicates only retain/drop allocations. Preparation repeats immutable size/character checks already completed, without consuming input or resetting budgets. Redundant done flags/guards merely ask the underlying terminal or fused-failure PushReader for None again; preparation failures put its parser in Phase::Done, resource failures are recorded/reported once, and resource configuration is one-shot. No event or failure is changed.")]
                true;
                return Some(Err(error));
            }
        }
        let event = self.parser.next_event_prepared(self.input).transpose();
        self.done = !matches!(event, Some(Ok(_)));
        event
    }

    #[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
    pub(super) fn next_reusing(
        &mut self,
        attributes: &mut Option<Vec<Attribute<'a>>>,
        namespaces: &mut Option<Vec<NamespaceBinding>>,
    ) -> Option<Result<XmlEvent<'a>>> {
        self.parser
            .next_event_prepared_reusing(self.input, attributes, namespaces)
    }

    #[cfg(any(test, feature = "readwrite-dom", feature = "catalog"))]
    pub(super) fn prepare_reusing(&mut self) -> Result<()> {
        self.parser.prepare_reusing(self.input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::push_reader::resource_requests_unsupported;
    use crate::{Error, Position};
    use alloc::string::String;
    use alloc::vec;
    use core::convert::Infallible;

    #[test]
    fn interrupted_campaign_all_pull_interfaces_stop_after_preparation_and_parse_errors() {
        for xml in ["\0", "<r><", "<r>", "<?xml version='1.0'"] {
            for interface in 0..3 {
                let mut reader = StringEventReader::from_str(xml);
                let mut errors = 0;
                let mut ended = false;
                for _ in 0..16 {
                    let result = match interface {
                        0 => reader.next_event().map(|event| event.map(|_| ())),
                        1 => reader.next_raw_event().map(|event| event.map(|_| ())),
                        _ => reader
                            .next_raw_event_with_resources(None, &mut |_| {
                                Err(Error::unsupported_feature(Position::START))
                            })
                            .map(|event| event.map(|_| ())),
                    };
                    match result {
                        Some(Ok(())) => {}
                        Some(Err(_)) => errors += 1,
                        None => {
                            ended = true;
                            break;
                        }
                    }
                }
                assert!(ended, "{xml:?}, interface {interface}");
                assert_eq!(errors, 1, "{xml:?}, interface {interface}");
                assert!(reader.done);
                assert!(reader.next_event().is_none());
                assert!(reader.next_raw_event().is_none());
            }
        }
    }

    #[test]
    fn interrupted_campaign_lending_loop_prepares_once_and_reuses_namespace_storage() {
        let mut reader = StringEventReader::from_str(
            "<r xmlns:p='urn:r'><a xmlns:q='urn:a'/><b xmlns:t='urn:b'/></r>",
        );
        let mut seen = 0;
        let mut pointer = None;
        while let Some(event) = reader.next_event() {
            let event = event.expect("valid XML");
            let Some((XmlEvent::StartElement { namespaces, .. }, _)) = event.raw_parts() else {
                continue;
            };
            if let Some(previous) = pointer {
                assert_eq!(namespaces.as_ptr(), previous);
            }
            pointer = Some(namespaces.as_ptr());
            seen += 1;
        }
        assert_eq!(seen, 3);
        assert_eq!(reader.preparation_calls, 1);
        assert!(reader.done);
    }

    #[test]
    fn resource_aware_loading_reuses_cleared_start_tag_buffers() {
        let input = String::from(
            "<r xmlns:p='urn:p'><p:a x='left'/><p:b y='right' z='&amp;'/><c n='last'/></r>",
        );
        let mut reader = StringEventReader::from_str(&input);
        let mut values = Vec::new();
        let mut previous = None;
        while let Some(event) =
            EventReader::next_event_with_resources(&mut reader, None, &mut |_| {
                Err(Error::unsupported_feature(Position::START)
                    .with_context("this document has no external resources"))
            })
        {
            let event = event.expect("valid events");
            let (raw, names) = event
                .raw_parts()
                .expect("native events borrow their reader");
            if let XmlEvent::StartElement {
                name, attributes, ..
            } = raw
                && !attributes.is_empty()
            {
                if let Some((pointer, capacity)) = previous
                    && capacity >= attributes.len()
                {
                    assert_eq!(attributes.as_ptr(), pointer);
                }
                previous = Some((attributes.as_ptr(), attributes.capacity()));
                values.push((
                    String::from(names.resolve(name.local)),
                    attributes
                        .iter()
                        .map(|attribute| String::from(attribute.value.as_str()))
                        .collect::<Vec<_>>(),
                ));
            }
        }
        assert_eq!(
            values,
            [
                (String::from("a"), vec![String::from("left")]),
                (
                    String::from("b"),
                    vec![String::from("right"), String::from("&")]
                ),
                (String::from("c"), vec![String::from("last")]),
            ]
        );
    }

    #[test]
    fn attribute_free_tags_leave_recycled_buffers_available() {
        let mut reader = StringEventReader::from_str(
            "<r><a n='left'/><empty/><nested><inner/></nested><b n='right'/></r>",
        );
        let mut previous = None;
        let mut values = Vec::new();
        while let Some(event) =
            EventReader::next_event_with_resources(&mut reader, None, &mut |_| {
                Err(Error::unsupported_feature(Position::START))
            })
        {
            let event = event.expect("valid events");
            let (raw, _) = event
                .raw_parts()
                .expect("native events borrow their reader");
            if let XmlEvent::StartElement { attributes, .. } = raw {
                if let Some(attribute) = attributes.first() {
                    if let Some(pointer) = previous {
                        assert_eq!(attributes.as_ptr(), pointer);
                    }
                    previous = Some(attributes.as_ptr());
                    values.push(String::from(attribute.value.as_str()));
                } else if let Some(pointer) = previous
                    && attributes.capacity() != 0
                {
                    assert_eq!(attributes.as_ptr(), pointer);
                }
            }
        }
        assert_eq!(values, [String::from("left"), String::from("right")]);
    }

    #[test]
    fn recycled_events_preserve_external_resource_requests_and_origins() {
        let input = String::from(
            "<!DOCTYPE r [<!ENTITY ext SYSTEM 'part.xml'>]><r a='1'>&ext;<c z='3'/></r>",
        );
        let mut reader =
            StringEventReader::from_str(&input).with_base_uri("https://example.test/document.xml");
        let mut requests = 0;
        let mut elements = Vec::new();
        while let Some(event) =
            EventReader::next_event_with_resources(&mut reader, None, &mut |request| {
                requests += 1;
                request.provide("<p b='&amp;'/>");
                Ok(())
            })
        {
            let event = event.expect("resolved events");
            let (raw, names) = event
                .raw_parts()
                .expect("native events borrow their reader");
            if let XmlEvent::StartElement {
                name, attributes, ..
            } = raw
            {
                elements.push((
                    String::from(names.resolve(name.local)),
                    String::from(attributes[0].value.as_str()),
                ));
                if names.resolve(name.local) == "p" {
                    assert!(
                        event
                            .event_origin()
                            .expect("external entity origin")
                            .base_uri()
                            .ends_with("/part.xml")
                    );
                }
            }
        }
        assert_eq!(requests, 1);
        assert_eq!(
            elements,
            [
                (String::from("r"), String::from("1")),
                (String::from("p"), String::from("&")),
                (String::from("c"), String::from("3")),
            ]
        );
        assert!(reader.next_raw_event().is_none());
    }

    #[test]
    fn alternating_lending_interfaces_preserve_retained_owned_and_borrowed_values() {
        let input = String::from(
            "<r a='&amp;'>left&amp;right<![CDATA[mid]]><?p data?><!--c--><child a='end'/></r>",
        );
        let mut reader = StringEventReader::from_str(&input);
        let mut resources = false;
        let mut text = Vec::new();
        let mut attributes = Vec::new();
        loop {
            let next = if resources {
                EventReader::next_event_with_resources(&mut reader, None, &mut |_| {
                    Err(Error::unsupported_feature(Position::START))
                })
            } else {
                reader.next_event()
            };
            resources = !resources;
            let Some(event) = next else { break };
            let event = event.expect("valid events");
            if let Some(value) = event.text_cow() {
                text.push(value);
            }
            if let Some(value) = event.attribute_cow(None, "a") {
                attributes.push(value);
            }
        }
        drop(reader);
        assert_eq!(text.concat(), "left&rightmid");
        assert_eq!(attributes, ["&", "end"]);
    }

    #[test]
    fn internal_driver_reuses_start_tag_buffers() {
        let mut reader = StringEventReader::from_str(
            "<root a='1' xmlns:p='urn:p'><p:child b='2'/><empty/></root>",
        );
        let mut counts = Vec::new();
        let mut previous_attributes = None;
        reader
            .drive_raw_events(|event, _| {
                if let XmlEvent::StartElement {
                    attributes,
                    namespaces,
                    ..
                } = event
                {
                    counts.push((attributes.len(), namespaces.len()));
                    if !attributes.is_empty() {
                        if let Some(previous) = previous_attributes {
                            assert_eq!(attributes.as_ptr(), previous);
                        }
                        previous_attributes = Some(attributes.as_ptr());
                    }
                }
                Ok::<_, Infallible>(())
            })
            .expect("valid events");
        assert_eq!(counts, [(1, 1), (1, 0), (0, 0)]);
        assert_eq!(reader.preparation_calls, 0);
    }

    #[test]
    fn internal_driver_preserves_typed_failures_and_resumes_after_consumer_errors() {
        use alloc::rc::Rc;

        let mut reader = StringEventReader::from_str("<r><c/></r>");
        let failure = Rc::new(17);
        let error = reader
            .drive_raw_events(|_, _| Err::<(), _>(Rc::clone(&failure)))
            .expect_err("consumer stops after the first event");
        assert!(Rc::ptr_eq(
            error.sink_error().expect("typed consumer error"),
            &failure
        ));
        assert!(matches!(
            reader.next_event().expect("root event").expect("valid root").kind(),
            crate::model::EventKind::StartElement { name, .. } if name.local == "r"
        ));
        reader
            .drive_raw_events(|_, _| Ok::<_, ()>(()))
            .expect("reading resumes after the consumer failure");
        assert!(reader.next_event().is_none());
        reader
            .drive_raw_events(|_, _| Err("exhausted reader"))
            .expect("completed readers stay exhausted");

        for input in ["<r></wrong>", "<r>", "<r>\u{0}</r>"] {
            let mut reader = StringEventReader::from_str(input);
            assert!(
                reader
                    .drive_raw_events(|_, _| Ok::<_, ()>(()))
                    .expect_err("malformed input")
                    .is_parse()
            );
            assert!(reader.next_event().is_none());
            reader
                .drive_raw_events(|_, _| Err("failed reader"))
                .expect("failed readers stay exhausted");
        }
    }

    #[test]
    fn name_capacity_error_reaches_the_borrowed_reader() {
        let mut reader = StringEventReader::from_str("<new/>");
        let names = reader.interner().len();
        reader.parser.set_name_capacity_limits(names, usize::MAX);
        assert!(matches!(
            reader.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        let error = reader
            .next_raw_event()
            .expect("capacity result")
            .expect_err("names are full");
        assert!(error.is_capacity_exceeded());
        assert_eq!(reader.interner().len(), names);
        assert!(reader.next_raw_event().is_none());
    }

    #[test]
    fn pull_reader_reports_an_unserviceable_resource_request() {
        let input = r#"<!DOCTYPE r SYSTEM "external.dtd"><r/>"#;
        let mut reader = StringEventReader::with_parser(
            input,
            PushReader::with_resource_requests(&ReaderOptions::default()),
        );

        reader
            .next_raw_event()
            .expect("document start")
            .expect("start-document event must parse");
        let error = reader
            .next_raw_event()
            .expect("resource request must surface")
            .expect_err("pull reader cannot service resource requests");

        assert!(error.is_well_formedness());
        assert!(
            error
                .context()
                .is_some_and(|context| context.contains("cannot supply one"))
        );
    }

    #[test]
    fn reusable_reader_reports_resource_requests_and_preparation_limits() {
        let input = r#"<!DOCTYPE r SYSTEM "external.dtd"><r/>"#;
        let mut reader = StringEventReader::with_parser(
            input,
            PushReader::with_resource_requests(&ReaderOptions::default()),
        );
        reader.prepare_reusing().expect("input is valid");
        let mut attributes = None;
        let mut namespaces = None;
        reader
            .next_reusing(&mut attributes, &mut namespaces)
            .expect("document start")
            .expect("start-document event is valid");
        let error = reader
            .next_reusing(&mut attributes, &mut namespaces)
            .expect("resource request surfaces")
            .expect_err("the in-memory reader cannot service requests");
        assert!(error.is_well_formedness());

        let mut limited = StringEventReader::from_str_with_options(
            "<r/>",
            &ReaderOptions::default().with_max_document_size(1),
        );
        assert!(limited.prepare_reusing().is_err());

        let mut limited = StringEventReader::from_str_with_options(
            "<r/>",
            &ReaderOptions::default().with_max_document_size(1),
        );
        limited
            .next_raw_event()
            .expect("size error")
            .expect_err("oversized input must fail");
    }

    #[test]
    fn prepared_pull_reader_surfaces_parse_errors_and_eof() {
        let mut malformed = StringEventReader::from_str("<r><");
        malformed
            .next_raw_event()
            .expect("document start")
            .expect("document start must parse");
        malformed
            .next_raw_event()
            .expect("root start")
            .expect("root start must parse");
        malformed
            .next_raw_event()
            .expect("malformed child")
            .expect_err("malformed child must fail");

        let mut complete = StringEventReader::from_str("<r/>");
        while complete.next_raw_event().is_some() {}
        assert!(complete.next_raw_event().is_none());
    }

    #[test]
    fn pull_reader_prepares_its_immutable_input_once() {
        let mut reader = StringEventReader::from_str("<r><c/></r>");

        while let Some(event) = reader.next_raw_event() {
            event.expect("well-formed input");
        }

        assert_eq!(reader.preparation_calls, 1);
    }

    #[test]
    fn enabling_resource_requests_does_not_prepare_the_reader() {
        let mut requesting = StringEventReader::from_str("<r/>");
        requesting.parser.enable_resource_requests(None);
        assert!(!requesting.prepared);
        assert_eq!(requesting.preparation_calls, 0);
    }

    #[test]
    fn pull_reader_rejects_an_external_resource_request() {
        let mut reader =
            StringEventReader::from_str("<!DOCTYPE r SYSTEM 'missing.dtd'><r>&absent;</r>");
        assert!(matches!(
            reader.next_raw_event_with_resources(None, &mut |request| {
                request.fail(resource_requests_unsupported())
            }),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        let error = reader
            .next_raw_event()
            .expect("resource error")
            .expect_err("no request handler");
        assert!(error.is_well_formedness());
        assert!(
            error
                .context()
                .is_some_and(|text| text.contains("cannot supply"))
        );
        assert!(reader.next_raw_event().is_none());
    }

    #[test]
    fn reusable_reader_decodes_a_trigger_at_the_end_of_input() {
        let mut reader = StringEventReader::from_str("<r>a&amp;");
        reader.prepare_reusing().expect("characters are valid");
        let mut attributes = None;
        let mut namespaces = None;
        let mut text = None;
        while let Some(event) = reader.next_reusing(&mut attributes, &mut namespaces) {
            if let Ok(XmlEvent::Text(value)) = event {
                text = Some(String::from(value.as_str()));
                break;
            }
        }
        assert_eq!(text.as_deref(), Some("a&"));
    }
}
