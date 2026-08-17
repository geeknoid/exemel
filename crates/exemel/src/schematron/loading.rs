//! Complete-input streaming validation adapter.

use alloc::vec::Vec;

use super::{EventValidator, SchematronForStreaming, ValidationReport};
use crate::stream::adapters::EventReader;
use crate::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions};

fn drain_reader_items<B: AsRef<[u8]>>(
    operation: &mut ReaderItems<'_, B>,
    validator: &mut EventValidator<'_>,
    report: &mut ValidationReport,
) -> crate::Result<()> {
    while let Some(item) = operation.next_item() {
        match item? {
            ReaderItem::Event(event) => {
                for message in validator.push(&event)? {
                    report.extend([message?]);
                }
            }
            ReaderItem::Resource(request) => request.unavailable(),
        }
    }
    Ok(())
}

impl super::Schematron {
    /// Parses decoded XML text and returns a complete validation report.
    ///
    /// Uses a temporary read-only document and default parsing and validation options.
    /// Failed assertions remain findings. This method performs no I/O; use
    /// [`Self::validate_bytes`] when the input is raw encoded bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    ///
    /// let rules = ReadOnlyDocument::parse_str(
    ///     r#"<schema><pattern><rule context="note"><assert test=". = 'café'">Expected café.</assert></rule></pattern></schema>"#,
    /// )?;
    /// let schema = Schematron::compile(rules)?.into_result()?;
    ///
    /// // Use `validate_str` for decoded text and `validate_bytes` for encoded bytes.
    /// assert!(schema.validate_str("<note>café</note>")?.is_valid());
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note>caf\xe9</note>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    ///
    /// // Failed assertions are `Ok` findings; malformed XML returns `Err`.
    /// let report = schema.validate_str("<note>tea</note>")?;
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().next().map(|m| m.text()), Some("Expected café."));
    /// assert!(schema.validate_str("<note>unclosed").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing, document-capacity, or validation error.
    /// If a rule requests an auxiliary document, returns an explicit unsupported-feature error.
    /// Use [`Self::validate`] to answer such requests.
    pub fn validate_str(&self, input: impl AsRef<str>) -> crate::Result<ValidationReport> {
        let document = crate::dom::ReadOnlyDocument::parse_str(input)?;
        self.validate_complete(&document)
    }

    /// Parses encoded XML bytes and returns a complete validation report.
    ///
    /// Encoding detection and default parsing limits match [`crate::stream::ByteReader`].
    /// Uses a temporary read-only document. This method performs no I/O; use
    /// [`Self::validate_str`] when the input is already decoded Rust text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::Schematron;
    ///
    /// let rules = ReadOnlyDocument::parse_str(
    ///     r#"<schema><pattern><rule context="note"><assert test=". = 'café'">Expected café.</assert></rule></pattern></schema>"#,
    /// )?;
    /// let schema = Schematron::compile(rules)?.into_result()?;
    ///
    /// // Non-UTF-8 bytes are decoded before validation; decoded text uses `validate_str`.
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note>caf\xe9</note>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    /// assert!(schema.validate_str("<note>café</note>")?.is_valid());
    ///
    /// // Failed assertions stay in the report; malformed bytes return `Err`.
    /// let report = schema.validate_bytes(b"<note>tea</note>")?;
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().next().map(|m| m.text()), Some("Expected café."));
    /// assert!(schema.validate_bytes(b"<note>\xff</note>").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding, parsing, document-capacity, or validation error.
    /// Auxiliary-document requests return an explicit unsupported-feature error.
    /// Use [`Self::validate`] to answer such requests.
    pub fn validate_bytes(&self, input: impl AsRef<[u8]>) -> crate::Result<ValidationReport> {
        let document = crate::dom::ReadOnlyDocument::parse_bytes(input)?;
        self.validate_complete(&document)
    }

    fn validate_complete(
        &self,
        document: &dyn crate::dom::Navigator,
    ) -> crate::Result<ValidationReport> {
        let mut report = ValidationReport::default();
        for item in self.validate(document) {
            match item? {
                super::ValidationItem::Message(message) => report.extend([message]),
                super::ValidationItem::Document(_) => {
                    return Err(crate::Error::unsupported_feature(crate::Position::START)
                        .with_context(
                            "auxiliary documents require caller-driven Schematron validation",
                        ));
                }
            }
        }
        Ok(report)
    }
}

impl SchematronForStreaming {
    /// Validates complete decoded XML text without a document tree.
    ///
    /// Uses default parsing limits. Failed assertions remain findings in the report.
    /// Encoding declarations do not reinterpret the decoded text; use
    /// [`Self::validate_bytes`] when the input is raw encoded bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::SchematronForStreaming;
    ///
    /// let rules = ReadOnlyDocument::parse_str(
    ///     r#"<schema><pattern><rule context="note"><assert test="@lang = 'fr'">Expected fr.</assert></rule></pattern></schema>"#,
    /// )?;
    /// let schema = SchematronForStreaming::compile(rules)?.into_result()?;
    ///
    /// // Use `validate_str` for decoded text and `validate_bytes` for encoded bytes.
    /// assert!(schema.validate_str(r#"<note lang="fr">café</note>"#)?.is_valid());
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note lang=\"fr\">caf\xe9</note>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    ///
    /// // Failed assertions are `Ok` findings; malformed XML returns `Err`.
    /// let report = schema.validate_str(r#"<note lang="en">tea</note>"#)?;
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().next().map(|m| m.text()), Some("Expected fr."));
    /// assert!(schema.validate_str("<note>unclosed").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing or validation error. Streaming support restrictions still apply.
    pub fn validate_str(&self, input: impl AsRef<str>) -> crate::Result<ValidationReport> {
        self.validate_reader(crate::stream::adapters::StringEventReader::from_str(
            input.as_ref(),
        ))
    }

    /// Validates complete encoded XML bytes without a document tree.
    ///
    /// Encoding detection and default parsing limits match [`crate::stream::ByteReader`].
    /// Failed assertions remain findings in the report. This method performs no I/O;
    /// use [`Self::validate_str`] when the input is already decoded Rust text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::SchematronForStreaming;
    ///
    /// let rules = ReadOnlyDocument::parse_str(
    ///     r#"<schema><pattern><rule context="note"><assert test="@lang = 'fr'">Expected fr.</assert></rule></pattern></schema>"#,
    /// )?;
    /// let schema = SchematronForStreaming::compile(rules)?.into_result()?;
    ///
    /// // Non-UTF-8 bytes are decoded before validation; decoded text uses `validate_str`.
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note lang=\"fr\">caf\xe9</note>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    /// assert!(schema.validate_str(r#"<note lang="fr">café</note>"#)?.is_valid());
    ///
    /// // Failed assertions stay in the report; invalid byte sequences return `Err`.
    /// let report = schema.validate_bytes(br#"<note lang="en">tea</note>"#)?;
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().next().map(|m| m.text()), Some("Expected fr."));
    /// assert!(schema.validate_bytes(b"<note>\xff</note>").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding, parsing, or validation error. Streaming restrictions still apply.
    pub fn validate_bytes(&self, input: impl AsRef<[u8]>) -> crate::Result<ValidationReport> {
        let input = input.as_ref();
        if let Some(text) = crate::reader::encoding::borrow_complete_utf8(
            input,
            ReaderOptions::default().declaration_limit(),
        ) {
            return self.validate_str(text);
        }
        let mut reader = ByteReader::new();
        let mut validator = self.validate_events();
        let mut report = ValidationReport::default();
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ByteReader::new starts fresh with no prior error or active operation, so reader.push(input) cannot return Err.")]
        let mut items = reader.push(input)?;
        drain_reader_items(&mut items, &mut validator, &mut report)?;
        drop(items);
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "drain_reader_items drained reader.push to completion without error, leaving no prior failure or active operation, so reader.finish() cannot return Err.")]
        let mut trailing = reader.finish()?;
        drain_reader_items(&mut trailing, &mut validator, &mut report)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ByteReader only completes both push and finish without error after emitting a complete, balanced document through EndDocument, so validator.finish() cannot return Err.")]
        validator.finish()?;
        Ok(report)
    }

    /// Returns the report for all events of `reader`, without a document tree.
    ///
    /// The reader must supply normalized events with resolved namespaces, expanded entities,
    /// and `StartDocument` and `EndDocument` events, without recovery. Set the parse policy and
    /// limits on the reader, because this method cannot read them. The method reads to the end
    /// of the input and completes the validation before it returns. It stops at the first
    /// reader or validation error. It works without `std`.
    ///
    /// The method uses the phase that the compilation fixed, and it does not support auxiliary
    /// documents. For a string, use [`StringEventReader::from_str`]. With `std`, use
    /// `IoEventReader::from_file` or `IoEventReader::from_reader` for a blocking byte source.
    /// You can pass the reader by value or as `&mut`, also as a trait object.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::SchematronForStreaming;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?;
    /// let schema = SchematronForStreaming::compile(rules)?.into_result()?;
    ///
    /// let report = schema.validate_reader(StringEventReader::from_str("<item/>"))?;
    /// assert!(!report.is_valid());
    /// assert_eq!(report.messages().next().map(|m| m.text()), Some("No id."));
    ///
    /// // Incomplete input is an error, not a finding.
    /// assert!(schema.validate_reader(StringEventReader::from_str("<item>")).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns reader errors and operational errors, also for incomplete or extra input. An
    /// error discards the findings so far. Failed assertions stay findings in the report.
    ///
    /// [`StringEventReader::from_str`]: crate::stream::adapters::StringEventReader::from_str
    pub fn validate_reader<'a>(
        &self,
        mut reader: impl EventReader<'a>,
    ) -> crate::Result<ValidationReport> {
        let mut validation = self.validate_events();
        let mut messages = Vec::new();
        while let Some(event) = reader.next_event() {
            for message in validation.push(&event?)? {
                messages.push(message?);
            }
        }
        validation.finish()?;
        Ok(messages.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::{SchematronForStreaming, ValidationReport, drain_reader_items};
    use crate::dom::ReadOnlyDocument;
    use crate::stream::adapters::StringEventReader;
    use crate::stream::{ByteReader, ReaderOptions};

    #[test]
    fn drain_reader_items_marks_external_resources_unavailable_and_continues() {
        let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<schema><pattern><rule context="note"><assert test="@id">missing id</assert></rule></pattern></schema>"#,
        ))
        .expect("schema parses");
        let schema = SchematronForStreaming::compile(rules)
            .expect("compile starts")
            .into_result()
            .expect("schema compiles");
        let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
        let mut validator = schema.validate_events();
        let mut report = ValidationReport::default();
        drain_reader_items(
            &mut reader
                .push(br#"<!DOCTYPE note SYSTEM "note.dtd"><note/>"#)
                .expect("push succeeds"),
            &mut validator,
            &mut report,
        )
        .expect("resource request is answered unavailable");
        drain_reader_items(
            &mut reader.finish().expect("finish succeeds"),
            &mut validator,
            &mut report,
        )
        .expect("finish drains cleanly");
        validator.finish().expect("validation finishes");
        assert!(!report.is_valid());
        assert_eq!(report.messages().count(), 1);
    }

    #[test]
    fn drain_reader_items_propagates_validator_push_and_message_errors() {
        let rules = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<schema><pattern><rule context="note"><assert test="@id">missing id</assert></rule></pattern></schema>"#,
        ))
        .expect("schema parses");
        let schema = SchematronForStreaming::compile(rules)
            .expect("compile starts")
            .into_result()
            .expect("schema compiles");

        // Cancel validator by dropping an in-flight push operation so validator.push returns Err.
        let mut reader = ByteReader::new();
        let mut validator = schema.validate_events();
        let start = crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
            declaration: None,
        });
        drop(validator.push(&start).expect("first push starts"));
        let mut report = ValidationReport::default();
        let error = drain_reader_items(
            &mut reader.push(b"<note/>").expect("push succeeds"),
            &mut validator,
            &mut report,
        )
        .expect_err("cancelled validator error must propagate");
        assert_eq!(error.context(), Some("Schematron validation cancelled"));

        // Non-UTF-8 input takes the ByteReader path in validate_bytes; tight max_work fails on message?.
        let limited = SchematronForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<schema><pattern><rule context="note"><assert test="@id">missing id</assert></rule></pattern></schema>"#,
            ))
            .expect("schema parses"),
            crate::schematron::SchematronForStreamingOptions::default().with_max_work(1),
        )
        .expect("compile starts")
        .into_result()
        .expect("schema compiles");
        let error = limited
            .validate_bytes(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note/>")
            .expect_err("work limit error must propagate from drain_reader_items");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);

        // Truncated non-UTF-8 input fails during trailing drain_reader_items(&mut trailing, ...).
        let error = schema
            .validate_bytes(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note>")
            .expect_err("truncated XML error must propagate from finish drain");
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
    }

    #[test]
    fn validate_str_propagates_materialization_errors_from_complete_validation() {
        use core::fmt::Write as _;

        let mut lets = alloc::string::String::from("<let name='a0' value=\"'0123456789abcdef'\"/>");
        for i in 1..=23 {
            let prev = i - 1;
            let _ = write!(
                lets,
                "<let name='a{i}' value='concat($a{prev}, $a{prev})'/>"
            );
        }
        let schema_xml = alloc::format!(
            "<schema>{lets}<pattern><rule context='r'><assert test='string-length($a23) > 0'>x</assert></rule></pattern></schema>"
        );
        let schema = crate::schematron::Schematron::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(&schema_xml))
                .expect("schema parses"),
        )
        .expect("compile starts")
        .into_result()
        .expect("schema compiles");
        let error = schema
            .validate_str("<r/>")
            .expect_err("default materialization budget failure must propagate");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }
}
