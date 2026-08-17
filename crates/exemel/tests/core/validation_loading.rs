#![expect(clippy::unwrap_used, reason = "test assertions")]

#[test]
#[cfg(feature = "xsd")]
fn streaming_validation_readers_share_finalization_and_error_contracts() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::schematron::SchematronForStreaming;
    use exemel::stream;
    use exemel::{Error, ErrorCategory, Position};
    const SCHEMA: &str = r#"<schema><pattern><rule context="item">
        <assert test="@id">missing id</assert>
        <report test="@id">has id</report>
    </rule></pattern></schema>"#;

    use exemel::xsd::SchemaForStreaming;
    use exemel::{
        model::{EventKind, XmlEvent},
        stream::adapters::{EventReader, StringEventReader},
    };

    struct Reader {
        events: StringEventReader<'static>,
        omit_end: bool,
        failure: Option<Error>,
        failed: bool,
    }
    impl EventReader<'static> for Reader {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            assert!(
                !self.failed,
                "validation must stop at the first reader error"
            );
            let event = match self.events.next_event() {
                Some(Ok(event))
                    if self.omit_end && matches!(event.kind(), EventKind::EndDocument) =>
                {
                    self.failure.take().map(Err)
                }
                None => self.failure.take().map(Err),
                event => event,
            };
            self.failed = matches!(event, Some(Err(_)));
            event
        }
    }
    macro_rules! check {
        ($schema:expr) => {{
            let schema = $schema;
            let expected = Error::cancelled(Position::new(17, 3, 5)).with_context("reader stopped");
            for (omit_end, failure) in [
                (true, None),
                (true, Some(expected.clone())),
                (false, Some(expected.clone())),
            ] {
                let injected = failure.is_some();
                let mut reader = Reader {
                    events: stream::adapters::StringEventReader::from_str("<item/>"),
                    omit_end,
                    failure,
                    failed: false,
                };
                let error = schema.validate_reader(&mut reader).unwrap_err();
                if injected {
                    assert_eq!(error.category(), ErrorCategory::Cancelled);
                    assert_eq!(error.to_string(), expected.to_string());
                    assert!(reader.failed);
                } else {
                    assert_eq!(error.category(), ErrorCategory::InvalidInput);
                }
            }
        }};
    }
    check!(
        SchematronForStreaming::compile(
            Document::parse(StringEventReader::from_str(SCHEMA)).unwrap()
        )
        .unwrap()
        .into_result()
        .unwrap()
    );
    check!(
        SchemaForStreaming::compile(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="item" type="xs:string"/>
        </xs:schema>"#
            ))
            .unwrap()
        )
        .unwrap()
        .into_result()
        .unwrap()
    );
}
