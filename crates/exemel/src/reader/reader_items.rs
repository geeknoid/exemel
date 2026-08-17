//! Scoped event production from byte input.

use alloc::boxed::Box;

use super::decode_buffer::COMPACT_THRESHOLD;
use super::step::Step;
use super::{AttributeDefaultDecl, ByteReader, DeclaredIdAttribute, ReaderItem, ResourceRequest};
use crate::{Error, Interner, Result};

#[derive(Debug)]
enum Session<'a> {
    Borrowed(&'a mut ByteReader),
    Owned(Box<ByteReader>),
}

impl Session<'_> {
    fn get(&self) -> &ByteReader {
        match self {
            Self::Borrowed(reader) => reader,
            Self::Owned(reader) => reader,
        }
    }

    fn get_mut(&mut self) -> &mut ByteReader {
        match self {
            Self::Borrowed(reader) => reader,
            Self::Owned(reader) => reader,
        }
    }
}

/// The events and resource requests from one call to `push` or `finish` on a [`ByteReader`].
///
/// An operation is the sequence of results from one session call. Call
/// [`next_item`](Self::next_item) until it returns `None`. After a push operation, the reader
/// needs the next chunk. After a finish operation, the document is complete if no item was an
/// error. An error appears once and ends the operation.
///
/// If you drop or forget an operation before it returns `None`, the reader cancels the session.
/// Every later call on the reader then returns a [`Cancelled`](crate::ErrorCategory::Cancelled)
/// error.
///
/// Each item borrows the operation. So you must use or answer an item before you ask for the
/// next one. For this reason, the type is not a standard `Iterator`.
///
/// # Examples
///
/// Collect the names of the start tags and stop at the first error:
///
/// ```
/// use exemel::model::EventKind;
/// use exemel::stream::{ByteReader, ReaderItem, ReaderItems};
///
/// fn start_tags<B>(mut operation: ReaderItems<'_, B>) -> exemel::Result<Vec<String>>
/// where
///     B: AsRef<[u8]>,
/// {
///     let mut names = Vec::new();
///     while let Some(item) = operation.next_item() {
///         match item? {
///             ReaderItem::Event(event) => {
///                 if let EventKind::StartElement { name, .. } = event.kind() {
///                     names.push(name.local.to_owned());
///                 }
///             }
///             ReaderItem::Resource(request) => request.unavailable(),
///         }
///     }
///     Ok(names)
/// }
///
/// let mut reader = ByteReader::new();
/// assert_eq!(start_tags(reader.push("<list><item/>")?)?, ["list", "item"]);
/// assert_eq!(start_tags(reader.push("<item/></list>")?)?, ["item"]);
/// assert!(start_tags(reader.finish()?)?.is_empty());
/// # Ok::<(), exemel::Error>(())
/// ```
/// A generic holder can retain an operation without adding a byte-access bound:
///
/// ```
/// use exemel::stream::ReaderItems;
///
/// struct Pending<B> {
///     operation: Option<ReaderItems<'static, B>>,
/// }
///
/// struct NotBytes;
/// let pending = Pending::<NotBytes> { operation: None };
/// assert!(pending.operation.is_none());
/// ```
#[derive(Debug)]
#[must_use = "drain the operation through None to avoid cancelling the reader"]
pub struct ReaderItems<'a, B> {
    session: Session<'a>,
    bytes: B,
    offset: usize,
    /// A decoding error to report once the text decoded before it is parsed.
    deferred: Option<Error>,
    finalizing: bool,
    decoder_finished: bool,
    done: bool,
}

impl<'a, B: AsRef<[u8]>> ReaderItems<'a, B> {
    pub(super) fn push(reader: &'a mut ByteReader, bytes: B) -> Self {
        Self {
            session: Session::Borrowed(reader),
            bytes,
            offset: 0,
            deferred: None,
            finalizing: false,
            decoder_finished: false,
            done: false,
        }
    }

    /// The interner paired with every event from this operation.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        self.session.get().interner()
    }

    /// Returns the base-URI boundary of the last event, or `None` if the event has none.
    ///
    /// An event from an external entity has the URI of that entity as its origin. `None` means
    /// that the event does not start a new boundary, as in
    /// [`EventReader::event_origin`](crate::stream::adapters::EventReader::event_origin). Read
    /// this value after you finish with the event and before you call `next_item` again.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE r [<!ENTITY part SYSTEM "part.xml">]><r>&part;</r>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut operation = reader.push(xml)?;
    /// let mut origins = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     let name = match item? {
    ///         ReaderItem::Resource(request) => {
    ///             request.provide("<chapter/>");
    ///             continue;
    ///         }
    ///         ReaderItem::Event(event) => match event.kind() {
    ///             EventKind::StartElement { name, .. } => name.local.to_owned(),
    ///             _ => continue,
    ///         },
    ///     };
    ///     let origin = operation.event_origin().map(|origin| origin.base_uri().to_owned());
    ///     origins.push((name, origin));
    /// }
    /// assert_eq!(origins, [("r".into(), None), ("chapter".into(), Some("part.xml".into()))]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        self.session.get().reader.event_origin()
    }

    /// Inspect the reader's ID declarations without allocating a collection.
    pub(crate) fn raw_declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.session.get().raw_declared_id_attributes()
    }

    /// Inspect the reader's default declarations without copying their text.
    pub(super) fn raw_attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.session.get().raw_attribute_defaults()
    }

    /// Returns the `ID` attribute declarations that the reader found in the DTD so far.
    ///
    /// This method gives the same items as [`ByteReader::declared_id_attributes`], but you can
    /// call it during an operation. The items borrow their names, so nothing is copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem};
    ///
    /// let mut reader = ByteReader::new();
    /// let xml = "<!DOCTYPE shelf [<!ATTLIST book code ID #REQUIRED>]><shelf/>";
    /// let mut operation = reader.push(xml)?;
    /// let mut ids = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     let ReaderItem::Event(event) = item? else { continue };
    ///     if matches!(event.kind(), EventKind::StartElement { .. }) {
    ///         ids.extend(operation.declared_id_attributes().map(|id| id.attribute().to_owned()));
    ///     }
    /// }
    /// assert_eq!(ids, ["code"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = crate::model::DeclaredIdAttribute<'_>> {
        self.raw_declared_id_attributes()
            .map(|decl| crate::model::DeclaredIdAttribute::from_raw(decl, self.interner()))
    }

    /// Returns the default attribute values that the reader found in the DTD so far.
    ///
    /// This method gives the same items as [`ByteReader::attribute_defaults`], but you can call
    /// it during an operation. The items borrow their names and values, so nothing is copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem};
    ///
    /// let mut reader = ByteReader::new();
    /// let xml = r#"<!DOCTYPE shelf [<!ATTLIST shelf lang CDATA "en">]><shelf/>"#;
    /// let mut operation = reader.push(xml)?;
    /// let mut defaults = Vec::new();
    /// while let Some(item) = operation.next_item() {
    ///     let ReaderItem::Event(event) = item? else { continue };
    ///     if matches!(event.kind(), EventKind::StartElement { .. }) {
    ///         let found = operation.attribute_defaults().map(|d| d.value().to_owned());
    ///         defaults.extend(found);
    ///     }
    /// }
    /// assert_eq!(defaults, ["en"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn attribute_defaults(
        &self,
    ) -> impl Iterator<Item = crate::model::AttributeDefaultDecl<'_>> {
        self.raw_attribute_defaults()
            .map(|decl| crate::model::AttributeDefaultDecl::from_raw(decl, self.interner()))
    }

    /// Returns the first error of the session, or `None` if no error occurred.
    ///
    /// The value is the same as [`ByteReader::failure`]. You can call it during an operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// let mut operation = reader.push("<a></b>")?;
    /// while let Some(item) = operation.next_item() {
    ///     if item.is_err() {
    ///         break;
    ///     }
    /// }
    /// assert!(operation.failure().is_some_and(|error| error.is_mismatched_end_tag()));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.session.get().failure()
    }

    #[cfg(all(test, feature = "std"))]
    pub(super) fn compact_consumed_for_test(&mut self) {
        let session = self.session.get_mut();
        let consumed = session.reader.consumed();
        session
            .reader
            .release_consumed(session.decoder.text(), consumed);
        session
            .decoder
            .drain_consumed(consumed, session.reader.line_base());
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn parser(&self) -> &super::PushReader {
        &self.session.get().reader
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn bind_resource(
        &mut self,
        public_id: Option<Box<str>>,
        system_id: Box<str>,
    ) -> ResourceRequest<'_> {
        ResourceRequest::new(&mut self.session.get_mut().reader, public_id, system_id)
    }

    /// Returns the next event or resource request, or `None` when the operation is done.
    ///
    /// The item borrows the operation. Use the event, or answer the request, before you call
    /// this method again. To keep a value, copy it, for example with
    /// [`XmlEvent::text_cow`](crate::model::XmlEvent::text_cow).
    ///
    /// # Examples
    ///
    /// Read the text of a document:
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem};
    ///
    /// let mut reader = ByteReader::new();
    /// let mut operation = reader.push("<p>Hello</p>")?;
    /// let mut text = String::new();
    /// while let Some(item) = operation.next_item() {
    ///     if let ReaderItem::Event(event) = item? {
    ///         if let EventKind::Text(part) = event.kind() {
    ///             text.push_str(part);
    ///         }
    ///     }
    /// }
    /// assert_eq!(text, "Hello");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parse error, an encoding error, a resource error, or a cancellation error. The
    /// operation reports its error once and then returns `None`.
    pub fn next_item(&mut self) -> Option<Result<ReaderItem<'_>>> {
        if self.done {
            return None;
        }
        let session = self.session.get_mut();
        if let Some(error) = session.failure() {
            self.done = true;
            return Some(Err(error.clone()));
        }
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The owned step produces the same events and terminal states with the same interner, origin and writer-safety flags; bypassing lending only adds event ownership conversions.")]
        if session
            .reader
            .can_lend_next(session.decoder.text(), self.decoder_finished)
        {
            return match session
                .reader
                .next_lending_event(session.decoder.text(), self.decoder_finished)
            {
                Ok(Some(event)) => Some(Ok(ReaderItem::Event(
                    crate::model::XmlEvent::from_lending_parsed(
                        event,
                        session.reader.interner(),
                        session.reader.event_origin(),
                        session.reader.emits_writer_safe_events(),
                    ),
                ))),
                Err(error) => {
                    self.done = true;
                    session.failure = Some(error.clone());
                    Some(Err(error))
                }
                Ok(None) => {
                    self.done = true;
                    session.active = false;
                    None
                }
            };
        }
        loop {
            let step = session
                .reader
                .next_owned_step(session.decoder.text(), self.decoder_finished);
            match step {
                Step::Event(event) => {
                    return Some(Ok(ReaderItem::Event(crate::model::XmlEvent::from_parsed(
                        event,
                        session.reader.interner(),
                        session.reader.event_origin(),
                        session.reader.emits_writer_safe_events(),
                    ))));
                }
                Step::NeedResource {
                    public_id,
                    system_id,
                } => {
                    return Some(Ok(ReaderItem::Resource(ResourceRequest::new(
                        &mut session.reader,
                        public_id,
                        system_id,
                    ))));
                }
                Step::Error(error) => {
                    self.done = true;
                    return Some(Err(session.record_failure(error)));
                }
                Step::Done => {
                    self.done = true;
                    session.active = false;
                    return None;
                }
                Step::NeedMore => {}
            }
            let bytes = self.bytes.as_ref();
            let result = if let Some(error) = self.deferred.take() {
                Err(error)
            } else if
            // #[gamma::skip(cond.always_true, tag = "timeout", reason = "After all bytes are consumed this branch must yield to EOF handling instead of retrying an empty decode.")]
            // #[gamma::skip(relational.lt_to_le, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            self.offset < bytes.len() {
                let (consumed, result) =
                    Self::decode_window(session, &bytes[self.offset..], &mut self.deferred);
                self.offset += consumed;
                result
            } else if self.finalizing {
                debug_assert!(
                    !self.decoder_finished,
                    "complete input never suspends for more input"
                );
                // #[gamma::skip(literal.bool_flip, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                self.decoder_finished = true;
                session.decoder.finish()
            } else {
                self.done = true;
                session.active = false;
                return None;
            };
            if let Err(error) = result {
                self.done = true;
                return Some(Err(session.record_failure(error)));
            }
        }
    }

    // #[gamma::skip(fn_value.tuple, tag = "timeout", reason = "Returning zero bytes consumed stops the streaming reader from advancing and times out.")]
    fn decode_window(
        session: &mut ByteReader,
        bytes: &[u8],
        deferred: &mut Option<Error>,
    ) -> (usize, Result<()>) {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Removing prefix compaction retains already-consumed input but leaves the parser's consumed cursor and absolute positions intact; later decoding appends the same suffix. Campaign: 00f49bc24c17.")]
        Self::compact(session);
        let consumed = bytes.len().min(COMPACT_THRESHOLD);
        let result = session
            .decoder
            .push_bytes_deferring(&bytes[..consumed], deferred, |text| {
                session.reader.check_chars(text, false)
            });
        (consumed, result)
    }

    /// Drop a consumed prefix past the threshold before the decoder appends the next push.
    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "Removing prefix compaction retains already-consumed input but leaves the parser's consumed cursor and absolute positions intact; later decoding appends the same suffix. Campaign: 333ac86b34a0.")]
    fn compact(session: &mut ByteReader) {
        let consumed = session.reader.consumed();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:847b37828574 Compacting a consumed prefix at any threshold or not compacting it preserves the same remaining decoder text and absolute parser/decoder positions; only retained allocation changes.")]
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:e6cee0d900fe Compacting a consumed prefix at any threshold or not compacting it preserves the same remaining decoder text and absolute parser/decoder positions; only retained allocation changes.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:3b834306e43d Compacting a consumed prefix at any threshold or not compacting it preserves the same remaining decoder text and absolute parser/decoder positions; only retained allocation changes.")]
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "Dec10:c4ffc0dd2671 Compacting a consumed prefix at any threshold or not compacting it preserves the same remaining decoder text and absolute parser/decoder positions; only retained allocation changes.")]
        // #[gamma::skip(relational.ge_to_le, tag = "equivalent", reason = "Dec10:59b7ff0c0504 Compacting a consumed prefix at any threshold or not compacting it preserves the same remaining decoder text and absolute parser/decoder positions; only retained allocation changes.")]
        consumed >= COMPACT_THRESHOLD {
            session
                .reader
                .release_consumed(session.decoder.text(), consumed);
            session
                .decoder
                .drain_consumed(consumed, session.reader.line_base());
        }
    }
}

impl ReaderItems<'static, [u8; 0]> {
    pub(super) fn finish(reader: ByteReader) -> Self {
        Self {
            session: Session::Owned(Box::new(reader)),
            bytes: [],
            offset:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:d2e2f69e92ab Finish owns an empty byte source. Offsets zero and one both bypass source decoding and take the unchanged finalization branch; the offset never indexes a slice.")]
            0,
            deferred: None,
            finalizing: true,
            decoder_finished: false,
            done: false,
        }
    }
}

impl<B> Drop for ReaderItems<'_, B> {
    fn drop(&mut self) {
        if !self.done {
            self.session.get_mut().cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventKind;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    #[cfg(feature = "std")]
    use std::io;

    #[test]
    fn a_complete_large_input_keeps_decoded_windows_bounded() {
        for latin1 in [false, true] {
            let mut input = if latin1 {
                b"<?xml version='1.0' encoding='ISO-8859-1'?><r>".to_vec()
            } else {
                b"<r>".to_vec()
            };
            for _ in 0..40_000 {
                input.extend_from_slice(if latin1 {
                    b"<a>caf\xe9</a>"
                } else {
                    b"<a>cafe</a>"
                });
            }
            input.extend_from_slice(b"</r>");
            let mut reader = ByteReader::new();
            let mut operation = reader.push(&input).expect("input accepted");
            let mut starts = 0;
            while let Some(item) = operation.next_item() {
                if let ReaderItem::Event(event) = item.expect("valid encoded input") {
                    starts += usize::from(matches!(event.kind(), EventKind::StartElement { .. }));
                }
                assert!(operation.session.get().decoder.text().len() <= 3 * COMPACT_THRESHOLD);
            }
            assert_eq!(starts, 40_001);
            drop(operation);
            let mut finish = reader.finish().expect("input ended");
            while let Some(item) = finish.next_item() {
                item.expect("complete document");
            }
        }
    }

    #[test]
    fn dec10_large_utf16_declarations_do_not_finalize_character_checks_early() {
        let xml = format!("<?xml{}version='1.1'?><r>\u{85}</r>", " ".repeat(4096));
        let mut bytes = vec![0xFF, 0xFE];
        for unit in xml.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let options = crate::stream::ReaderOptions::default().with_max_declaration_len(16384);
        let mut reader = super::ByteReader::with_options(&options);
        let mut text = String::new();
        {
            let mut operation = reader.push(&bytes).expect("valid UTF-16 input");
            while let Some(item) = operation.next_item() {
                if let super::ReaderItem::Event(event) = item.expect("valid XML 1.1")
                    && let crate::model::EventKind::Text(part) = event.kind()
                {
                    text.push_str(part);
                }
            }
        }
        let mut operation = reader.finish().expect("a fully drained push can finish");
        while let Some(item) = operation.next_item() {
            item.expect("the document is complete");
        }
        assert_eq!(text, "\n");

        #[cfg(feature = "std")]
        {
            let mut reader = crate::reader::IoEventReader::from_reader_with_options(
                io::Cursor::new(bytes),
                &options,
            );
            let mut text = String::new();
            while let Some(event) = reader.next_event() {
                if let crate::model::EventKind::Text(part) = event.expect("valid XML 1.1").kind() {
                    text.push_str(part);
                }
            }
            assert_eq!(text, "\n");
        }
    }

    #[test]
    fn campaign_terminal_lending_and_owned_paths_release_the_operation() {
        for requests in [false, true] {
            let options = crate::stream::ReaderOptions::default().with_recover(requests);
            let mut reader = if requests {
                super::ByteReader::with_resource_requests(&options)
            } else {
                super::ByteReader::with_options(&options)
            };
            {
                let mut operation = reader
                    .push(b"<r/>")
                    .expect("the valid root must be accepted");
                while let Some(item) = operation.next_item() {
                    let _item = item.expect("pushing the valid root must yield valid items");
                }
            }
            let mut operation = reader.finish().expect("the complete root must finish");
            while let Some(item) = operation.next_item() {
                let _item = item.expect("finishing the valid root must yield valid items");
            }
            assert!(operation.done, "requests {requests}");
            assert!(!operation.session.get_mut().active, "requests {requests}");
            assert!(operation.next_item().is_none());
        }
    }
}
