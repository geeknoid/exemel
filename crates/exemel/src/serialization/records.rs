//! Typed record iteration over caller-supplied XML events.

#[cfg(feature = "std")]
use super::ReadOptions;
use core::mem;

use super::{Error, FromXmlEvents, Limits, check_root};
use crate::model::{EventKind, XmlEvent};
use crate::stream::adapters::EventReader;
#[cfg(feature = "std")]
use crate::stream::adapters::IoEventReader;
use crate::writer::event_structure::EventStructure;
use core::iter::FusedIterator;
use core::marker::PhantomData;
#[cfg(feature = "std")]
use std::io;

/// An iterator that reads each child of the root element as one Rust value of type `T`.
///
/// Use it for a large file that is a list of records, such as `<orders><order/><order/></orders>`.
/// Each direct child of the root element becomes one `T` through [`FromXmlEvents`].
/// The iterator does not build a document tree.
/// It keeps only the reader state, the mapping state, and the current record in memory.
/// Each record, and the text of each scalar field, must still fit in memory.
///
/// The iterator accepts any name for the root element.
/// If `T` has a fixed element name, a child with a different name is an error.
/// Whitespace, comments, and processing instructions between records are skipped.
/// Other content between records is an error.
/// The limits apply to each record separately.
///
/// After an error, the iterator returns `None`.
/// Read the iterator until it returns `None` to check all records and the input after the last record.
/// If you stop early, call [`Self::finish`] to do that check. If you drop the iterator early, the check does not occur.
///
/// A reader that you supply must resolve namespaces, expand entities, and disable recovery.
/// For records at a deeper path, or at selected paths, use [`super::projection::Projection`].
///
/// # Examples
///
/// ```
/// use exemel::serialization::Records;
/// use exemel::stream::adapters::StringEventReader;
///
/// let input = StringEventReader::from_str("<values><value>one</value><value>two</value></values>");
/// let values = Records::<_, String>::new(input)
///     .collect::<Result<Vec<_>, _>>()?;
/// assert_eq!(values, ["one", "two"]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// If you stop early, [`Self::finish`] still finds errors in the records that you did not read:
///
/// ```
/// use exemel::{serialization::Records, stream::adapters::StringEventReader};
///
/// let reader = StringEventReader::from_str("<values><v>7</v><v>invalid</v></values>");
/// let mut records = Records::<_, u32>::new(reader);
/// assert_eq!(records.next().ok_or("no record")??, 7);
/// assert!(records.finish().is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Records<'a, R, T> {
    reader: R,
    root_seen: bool,
    done: bool,
    failed: bool,
    framing: EventStructure,
    foreign_names: Option<crate::Interner>,
    limits: Limits,
    marker: PhantomData<fn(&'a ()) -> T>,
}

impl<'a, R: EventReader<'a>, T: FromXmlEvents> Records<'a, R, T> {
    /// Creates an iterator that reads from `reader`, with the default limits.
    ///
    /// The iterator keeps the reader and its options unchanged.
    #[must_use]
    pub fn new(reader: R) -> Self {
        Self::with_limits(reader, Limits::default())
    }

    /// Creates an iterator that reads from `reader` and applies `limits` to each record separately.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{Limits, Records};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let limits = Limits::default().with_scalar_bytes(5);
    /// let reader = StringEventReader::from_str("<names><n>Ada</n><n>Grace Hopper</n></names>");
    /// let mut records = Records::<_, String>::with_limits(reader, limits);
    /// assert_eq!(records.next().ok_or("no record")??, "Ada");
    /// assert!(records.next().ok_or("no record")?.is_err());
    /// assert!(records.next().is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_limits(reader: R, limits: Limits) -> Self {
        Self {
            reader,
            root_seen: false,
            done: false,
            failed: false,
            framing: EventStructure::document(),
            foreign_names: None,
            limits,
            marker: PhantomData,
        }
    }

    /// Reads and checks all remaining records and the rest of the input, and drops the values.
    ///
    /// If you drop the iterator early, the input that you did not read is not checked.
    /// Call this method after you take the records that you need, if the whole input must be valid.
    ///
    /// # Errors
    ///
    /// Returns the first error from a remaining record, from the parser, or from the end of the document.
    pub fn finish(mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::mapping("record iteration previously failed"));
        }
        for value in self.by_ref() {
            value?;
        }
        Ok(())
    }

    /// Returns the reader, and does not check the remaining records or the rest of the input.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.reader
    }
}

#[cfg(feature = "std")]
impl<R: io::Read, T: FromXmlEvents> Records<'static, IoEventReader<R>, T> {
    /// Creates an iterator that reads records from a blocking byte source, such as a file.
    ///
    /// The iterator reads the input only when you ask for the next record.
    /// The iterator returns the reading and mapping errors.
    /// You can pass the source as `&mut` to keep it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::Records;
    ///
    /// let input: &[u8] = b"<ports><port>80</port><port>443</port></ports>";
    /// let ports = Records::<_, u16>::from_reader(input).collect::<Result<Vec<_>, _>>()?;
    /// assert_eq!(ports, [80, 443]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    #[must_use]
    pub fn from_reader(source: R) -> Self {
        Self::new(IoEventReader::from_reader(source))
    }

    /// Creates an iterator that reads records from a blocking byte source, with reader options and limits.
    ///
    /// The limits apply to each record separately.
    /// You can pass the source as `&mut` to keep it.
    ///
    /// # Errors
    ///
    /// Returns an error before it reads if the reader options do not resolve namespaces, expand entities, and disable recovery.
    /// The iterator returns the reading and mapping errors.
    pub fn from_reader_with_options(source: R, options: &ReadOptions) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        Ok(Self::with_limits(
            IoEventReader::from_reader_with_options(source, options.reader_options()),
            *options.limits(),
        ))
    }
}

impl<'a, R: EventReader<'a>, T: FromXmlEvents> FusedIterator for Records<'a, R, T> {}

impl<'a, R: EventReader<'a>, T: FromXmlEvents> Iterator for Records<'a, R, T> {
    type Item = Result<T, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let result = self
            .next_record()
            .map(|result| result.map_err(|error| self.limits.mapping_name_error(error)));
        if result.as_ref().is_some_and(Result::is_err) {
            self.failed = true;
        }
        result
    }
}

impl<'a, R: EventReader<'a>, T: FromXmlEvents> Records<'a, R, T> {
    fn read_root(&mut self) -> Result<(), Error> {
        loop {
            match next_checked(
                &mut self.reader,
                &mut self.framing,
                &mut self.foreign_names,
                self.limits,
            )? {
                Some(event) if matches!(event.kind(), EventKind::StartElement { .. }) => {
                    self.root_seen = true;
                    self.foreign_names = None;
                    return Ok(());
                }
                Some(_) => {}
                None => return Err(Error::mapping("no document element")),
            }
        }
    }

    fn next_record(&mut self) -> Option<Result<T, Error>> {
        // Previous records and their mapping states no longer reference this table.
        // Framing keeps lexical snapshots and interner identities for open names.
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "foreign_names starts as None before read_root runs and is never read again once done is set after a read_root failure.")]
        self.root_seen {
            self.foreign_names = None;
        }
        if self.done {
            return None;
        }
        if !self.root_seen
            && let Err(error) = self.read_root()
        {
            self.done = true;
            return Some(Err(error));
        }
        loop {
            match next_checked(
                &mut self.reader,
                &mut self.framing,
                &mut self.foreign_names,
                self.limits,
            ) {
                Ok(Some(event)) if matches!(event.kind(), EventKind::StartElement { .. }) => {
                    if let Err(error) = check_root::<T>(&event) {
                        self.done = true;
                        return Some(Err(error));
                    }
                    let mut decoder = T::element_decoder_with_limits(self.limits);
                    if decoder.push(&event).is_ok() {
                        while !decoder.is_complete() {
                            match next_checked(
                                &mut self.reader,
                                &mut self.framing,
                                &mut self.foreign_names,
                                self.limits,
                            ) {
                                Ok(Some(event)) => {
                                    if decoder.push(&event).is_err() {
                                        break;
                                    }
                                }
                                Ok(None) =>
                                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "After end of input, continuing repeatedly polls EOF while the incomplete decoder never finishes.")]
                                {
                                    // #[gamma::skip(loop.delete_break, tag = "timeout", reason = "Deleting the EOF exit repeatedly polls an incomplete decoder without any remaining input.")]
                                    break;
                                }
                                Err(error) => {
                                    self.done = true;
                                    return Some(Err(error));
                                }
                            }
                        }
                    }
                    let value = decoder.finish();
                    self.done = value.is_err();
                    return Some(value);
                }
                Ok(Some(event)) if matches!(event.kind(), EventKind::EndElement { .. }) => {
                    self.done = true;
                    return match self.finish_document() {
                        Ok(()) => None,
                        Err(error) => Some(Err(error)),
                    };
                }
                Ok(Some(event))
                    if matches!(
                        event.kind(),
                        EventKind::Text(text) | EventKind::CData(text)
                            if text.bytes().all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                    ) => {}
                Ok(Some(event))
                    if matches!(
                        event.kind(),
                        EventKind::Comment(_) | EventKind::ProcessingInstruction { .. }
                    ) => {}
                Ok(Some(_)) => {
                    self.done = true;
                    return Some(Err(Error::mapping(
                        "unexpected XML content between records",
                    )));
                }
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
                Ok(None) => {
                    self.done = true;
                    return Some(Err(Error::mapping("unexpected end of XML document")));
                }
            }
        }
    }
}

impl<'a, R: EventReader<'a>, T> Records<'a, R, T> {
    fn finish_document(&mut self) -> Result<(), Error> {
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "The recorded mutant repeatedly polls an exhausted document reader.")]
        // #[gamma::skip(option.is_some_to_is_none, tag = "timeout", reason = "The recorded mutant repeatedly polls an exhausted document reader.")]
        while next_checked(
            &mut self.reader,
            &mut self.framing,
            &mut self.foreign_names,
            self.limits,
        )?
        .is_some()
        {}
        mem::take(&mut self.framing).finish().map_err(Error::Parse)
    }
}

fn next_checked<'event, 'input, R: EventReader<'input>>(
    reader: &'event mut R,
    framing: &mut EventStructure,
    foreign_names: &mut Option<crate::Interner>,
    limits: Limits,
) -> Result<Option<XmlEvent<'event, 'input>>, Error> {
    let event = reader.next_event().transpose()?;
    if let Some(event) = &event {
        if let Some((event, names)) = event.lending_raw_parts() {
            framing.push(event, names)?;
        } else {
            let names = foreign_names.get_or_insert_with(|| limits.name_interner());
            let event = event.to_raw(names)?;
            framing.push(&event, names)?;
        }
    }
    Ok(event)
}

#[cfg(test)]
mod campaign_reader_failures {
    use super::*;

    struct NativeReader {
        event: crate::XmlEvent<'static>,
        names: crate::Interner,
        sent: bool,
    }
    impl EventReader<'static> for NativeReader {
        fn next_event(&mut self) -> Option<crate::Result<XmlEvent<'_, 'static>>> {
            if mem::replace(&mut self.sent, true) {
                None
            } else {
                Some(Ok(XmlEvent::borrow_raw(&self.event, &self.names)))
            }
        }
    }
    struct PublicReader;
    impl EventReader<'static> for PublicReader {
        fn next_event(&mut self) -> Option<crate::Result<XmlEvent<'_, 'static>>> {
            Some(Ok(XmlEvent::start_element(crate::XmlName::new("new_name"))))
        }
    }

    #[test]
    fn campaign_record_reader_propagates_native_and_public_framing_failures() {
        let mut reader = NativeReader {
            event: crate::XmlEvent::EndDocument,
            names: crate::Interner::new(),
            sent: false,
        };
        next_checked(
            &mut reader,
            &mut EventStructure::document(),
            &mut None,
            Limits::default(),
        )
        .expect_err("native document cannot end before its root");
        next_checked(
            &mut PublicReader,
            &mut EventStructure::document(),
            &mut None,
            Limits::default(),
        )
        .expect_err("public root requires a preceding document boundary");

        let mut foreign_names = None;
        let error = next_checked(
            &mut PublicReader,
            &mut EventStructure::document(),
            &mut foreign_names,
            Limits::default().with_name_entries(0),
        )
        .expect_err("interning a public event name against a zero-entry table must fail");
        assert!(matches!(
            Limits::default()
                .with_name_entries(0)
                .mapping_name_error(error),
            Error::LimitExceeded {
                limit: crate::serialization::Limit::NameEntries,
                maximum: 0,
            }
        ));
    }
}
