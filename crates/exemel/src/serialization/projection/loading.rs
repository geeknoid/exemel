use alloc::vec::Vec;
#[cfg(feature = "std")]
use std::{io::Read, path::Path};

use super::{EventProjector, LoadOptions, Options, Projection};
use crate::reader::resource_requests_unsupported;
use crate::serialization::{BorrowedElementState, Error, FromXmlEvents, FromXmlEventsBorrowed};
#[cfg(feature = "std")]
use crate::stream::adapters::IoEventReader;
use crate::{
    model::XmlEvent,
    stream::{
        ByteReader,
        adapters::{EventReader, StringEventReader},
    },
};

impl<T: FromXmlEvents> Projection<'_, T> {
    /// Returns the selected values of a complete document in a string, without a document tree.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    ///
    /// let path = [XmlName::new("books"), XmlName::new("book"), XmlName::new("year")];
    /// let input = "<books><book><title>Dune</title><year>1965</year></book>
    ///              <book><title>Emma</title><year>1815</year></book></books>";
    /// assert_eq!(Projection::<u16>::new(&path).project_str(input)?, [1965, 1815]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing, mapping, resource, or limit error, including errors in skipped elements and after the root element.
    /// After an error, the method returns no values.
    pub fn project_str(&self, input: impl AsRef<str>) -> Result<Vec<T>, Error> {
        self.project_str_with_options(input, &LoadOptions::default())
    }

    /// Returns the selected values of a string, with the reader options, document limits, and value limits that you supply.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{Limits, projection::{LoadOptions, Options, Projection}};
    /// use exemel::model::XmlName;
    ///
    /// let value_limits = Limits::default().with_scalar_bytes(4);
    /// let options = LoadOptions::new()
    ///     .with_projection_options(Options::default().with_value_limits(value_limits));
    /// let path = [XmlName::new("r"), XmlName::new("code")];
    /// let projection = Projection::<String>::new(&path);
    /// assert_eq!(projection.project_str_with_options("<r><code>AB12</code></r>", &options)?, ["AB12"]);
    /// assert!(projection.project_str_with_options("<r><code>ABC123</code></r>", &options).is_err());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not valid, or the errors of [`Self::project_str`].
    /// A request for an external resource fails, because the method does no I/O on its own.
    pub fn project_str_with_options(
        &self,
        input: impl AsRef<str>,
        options: &LoadOptions,
    ) -> Result<Vec<T>, Error> {
        options.reader_options().check_normalized()?;
        collect_events(
            Projection::new(self.path).events(options.projection_options()),
            &mut StringEventReader::from_str_with_options(input.as_ref(), options.reader_options()),
            next_without_resources,
        )
    }

    /// Returns the selected values of a complete document in encoded bytes.
    ///
    /// The values own their text. The method detects the encoding of the input.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    ///
    /// let path = [XmlName::new("r"), XmlName::new("v")];
    /// let input = b"<?xml version='1.0' encoding='UTF-8'?><r><v>caf\xC3\xA9</v></r>";
    /// assert_eq!(Projection::<String>::new(&path).project_bytes(input)?, ["caf\u{e9}"]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding error, or the errors of [`Self::project_str`].
    pub fn project_bytes(&self, input: impl AsRef<[u8]>) -> Result<Vec<T>, Error> {
        self.project_bytes_with_options(input, &LoadOptions::default())
    }

    /// Returns the selected values of encoded bytes, with the reader options and mapping limits that you supply.
    ///
    /// The method reads the byte session to the end, so it also finds encoding errors at the end of the input.
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not valid, or the errors of [`Self::project_bytes`].
    /// A request for an external resource fails, because the method does no I/O on its own.
    pub fn project_bytes_with_options(
        &self,
        input: impl AsRef<[u8]>,
        options: &LoadOptions,
    ) -> Result<Vec<T>, Error> {
        options.reader_options().check_normalized()?;
        let mut session =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Projection::bytes only calls reader.options().check_normalized(), which just succeeded on the same ReaderOptions on the preceding line.")]
            Projection::new(self.path).bytes(
                ByteReader::with_resource_requests(options.reader_options()),
                options.projection_options(),
            )?;
        let mut values = Vec::new();
        for value in
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This session and reader are fresh after options validation. push synchronously checks readiness only; parsing errors remain lazy iterator Results handled by the value propagation below.")]
            session.push(input)?
        {
            values.push(value?);
        }
        for value in
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Reached only after successfully draining push with every item error propagated; reader/session are ready with no failure. finish's synchronous readiness checks cannot fail, while lazy EOF errors still propagate below.")]
            session.finish()?
        {
            values.push(value?);
        }
        Ok(values)
    }

    /// Returns the selected values of a complete document from an event reader, with the default mapping limits.
    ///
    /// The events must be well-formed, with resolved names and expanded entity text.
    /// The reader controls the parsing and the handling of external resources.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let path = [XmlName::new("r"), XmlName::new("flag")];
    /// let mut reader = StringEventReader::from_str("<r><flag>true</flag><flag>false</flag></r>");
    /// assert_eq!(Projection::<bool>::new(&path).project_events(&mut reader)?, [true, false]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a reader, event order, mapping, or limit error.
    /// A stream without the document start or end events also causes an error.
    pub fn project_events<'de>(
        &self,
        reader: &mut (impl EventReader<'de> + ?Sized),
    ) -> Result<Vec<T>, Error> {
        self.project_events_with_options(reader, &Options::default())
    }

    /// Returns the selected values from an event reader, with the document limits and value limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::project_events`]. After an error, the method returns no values.
    pub fn project_events_with_options<'de>(
        &self,
        reader: &mut (impl EventReader<'de> + ?Sized),
        options: &Options,
    ) -> Result<Vec<T>, Error> {
        collect_events(
            Projection::new(self.path).events(options),
            reader,
            EventReader::next_event,
        )
    }

    /// Returns the selected values of encoded XML from a blocking source, which it reads a part at a time.
    ///
    /// The method does not load the whole input into one buffer or into a tree.
    /// It keeps all selected values.
    /// You can pass the source as `&mut` to keep it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    ///
    /// let input: &[u8] = b"<hosts><host>alpha</host><host>beta</host></hosts>";
    /// let path = [XmlName::new("hosts"), XmlName::new("host")];
    /// assert_eq!(Projection::<String>::new(&path).project_reader(input)?, ["alpha", "beta"]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an I/O, encoding, parsing, mapping, resource, or limit error.
    #[cfg(feature = "std")]
    pub fn project_reader(&self, source: impl Read) -> Result<Vec<T>, Error> {
        self.project_reader_with_options(source, &LoadOptions::default())
    }

    /// Returns the selected values from a blocking source, with the reader options and mapping limits that you supply.
    ///
    /// The method tries an interrupted read again. Other read errors keep their source error.
    /// You can pass the source as `&mut` to keep it.
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not valid, or the errors of [`Self::project_reader`].
    /// A request for an external resource fails, because the method does no I/O on its own.
    #[cfg(feature = "std")]
    pub fn project_reader_with_options(
        &self,
        source: impl Read,
        options: &LoadOptions,
    ) -> Result<Vec<T>, Error> {
        options.reader_options().check_normalized()?;
        collect_events(
            Projection::new(self.path).events(options.projection_options()),
            &mut IoEventReader::from_reader_with_options(source, options.reader_options()),
            next_without_resources,
        )
    }

    /// Returns the selected values of an encoded XML file, which it reads a part at a time.
    ///
    /// The method opens only the named file, and it writes no file.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    ///
    /// let path = [XmlName::new("catalog"), XmlName::new("product"), XmlName::new("sku")];
    /// let skus = Projection::<String>::new(&path).project_file("catalog.xml")?;
    /// println!("{} products", skus.len());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the file does not open, or the errors of [`Self::project_reader`].
    #[cfg(feature = "std")]
    pub fn project_file(&self, path: impl AsRef<Path>) -> Result<Vec<T>, Error> {
        self.project_file_with_options(path, &LoadOptions::default())
    }

    /// Returns the selected values of a file, with the reader options and mapping limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not valid, or the errors of [`Self::project_file`].
    /// The method checks the options before it opens the file.
    #[cfg(feature = "std")]
    pub fn project_file_with_options(
        &self,
        path: impl AsRef<Path>,
        options: &LoadOptions,
    ) -> Result<Vec<T>, Error> {
        options.reader_options().check_normalized()?;
        collect_events(
            Projection::new(self.path).events(options.projection_options()),
            &mut IoEventReader::from_file_with_options(path, options.reader_options())?,
            next_without_resources,
        )
    }
}

impl<T> Projection<'_, T> {
    /// Returns the selected values of a string, and the values borrow text from the string where possible.
    ///
    /// Text with escapes, or text in more than one part, needs owned storage, so use `Cow<str>` for it.
    /// The values borrow only the input text, not the projection or its path.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::borrow::Cow;
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    ///
    /// let path = [XmlName::new("root"), XmlName::new("name")];
    /// let names = Projection::<Cow<'_, str>>::new(&path).project_str_borrowed(
    ///     "<root><name>Ada</name><name>Ada &amp; Grace</name></root>",
    /// )?;
    /// assert!(matches!(names[0], Cow::Borrowed("Ada")));
    /// assert_eq!(names[1], "Ada & Grace");
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// The values cannot live longer than the input, so this code does not compile:
    ///
    /// ```compile_fail
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    /// let path = [XmlName::new("value")];
    /// let values = {
    ///     let input = String::from("<value>borrowed</value>");
    ///     Projection::<&str>::new(&path).project_str_borrowed(&input).unwrap()
    /// };
    /// println!("{values:?}");
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing, mapping, borrowing, resource, or limit error, including errors after the root element.
    pub fn project_str_borrowed<'de>(&self, input: &'de str) -> Result<Vec<T>, Error>
    where
        T: FromXmlEventsBorrowed<'de>,
    {
        self.project_str_borrowed_with_options(input, &LoadOptions::default())
    }

    /// Returns borrowed values from a string, with the reader options, document limits, and value limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns an error for reader options that are not valid, or the errors of [`Self::project_str_borrowed`].
    pub fn project_str_borrowed_with_options<'de>(
        &self,
        input: &'de str,
        options: &LoadOptions,
    ) -> Result<Vec<T>, Error>
    where
        T: FromXmlEventsBorrowed<'de>,
    {
        options.reader_options().check_normalized()?;
        collect_events(
            Projection::new(self.path).borrowed_events(options.projection_options()),
            &mut StringEventReader::from_str_with_options(input, options.reader_options()),
            next_without_resources,
        )
    }

    /// Returns the selected values from an event reader over stable input, and the values borrow text where possible.
    ///
    /// The events must be well-formed, with resolved names and expanded entity text.
    /// Owned event text can fill a `Cow` value, but it cannot fill a `&str` value that is not empty.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::{model::XmlName, serialization::projection::Projection};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let input = String::from("<tags><tag>red</tag><tag>blue</tag></tags>");
    /// let mut reader = StringEventReader::from_str(&input);
    /// let path = [XmlName::new("tags"), XmlName::new("tag")];
    /// let tags = Projection::<&str>::new(&path).project_events_borrowed(&mut reader)?;
    /// assert_eq!(tags, ["red", "blue"]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a reader, event order, mapping, borrowing, or limit error.
    pub fn project_events_borrowed<'de>(
        &self,
        reader: &mut (impl EventReader<'de> + ?Sized),
    ) -> Result<Vec<T>, Error>
    where
        T: FromXmlEventsBorrowed<'de>,
    {
        self.project_events_borrowed_with_options(reader, &Options::default())
    }

    /// Returns borrowed values from an event reader, with the document limits and value limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::project_events_borrowed`].
    /// The method returns values only if the whole input is read without error.
    pub fn project_events_borrowed_with_options<'de>(
        &self,
        reader: &mut (impl EventReader<'de> + ?Sized),
        options: &Options,
    ) -> Result<Vec<T>, Error>
    where
        T: FromXmlEventsBorrowed<'de>,
    {
        collect_events(
            Projection::new(self.path).borrowed_events(options),
            reader,
            EventReader::next_event,
        )
    }
}

fn next_without_resources<'de>(
    reader: &mut (impl EventReader<'de> + ?Sized),
) -> Option<crate::Result<XmlEvent<'_, 'de>>> {
    reader.next_event_with_resources(None, &mut |request| {
        request.fail(resource_requests_unsupported())
    })
}

fn collect_events<'de, T, S: BorrowedElementState<'de, T>, R: EventReader<'de> + ?Sized>(
    mut session: EventProjector<T, S>,
    reader: &mut R,
    mut next: impl for<'reader> FnMut(&'reader mut R) -> Option<crate::Result<XmlEvent<'reader, 'de>>>,
) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    'input: while let Some(event) = next(reader) {
        let event = event?;
        for value in session.push(&event)? {
            match value {
                Ok(value) => values.push(value),
                // Finalization returns the original stored error, not its iterator wrapper.
                Err(_) => break 'input,
            }
        }
    }
    session.finish()?;
    Ok(values)
}
