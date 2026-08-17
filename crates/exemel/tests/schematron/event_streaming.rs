#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::schematron::{
    CompilationError, SchematronForStreaming, SchematronForStreamingOptions, ValidationMessage,
};
use exemel::stream::adapters::StringEventReader;

#[test]
fn streaming_work_is_cumulative_across_event_and_byte_pushes() {
    let source = "<schema><pattern><rule context='item'><assert test='@id'>missing</assert></rule></pattern></schema>";
    let xml = format!("<r>{}</r>", "<item id='ok'/>".repeat(100));
    for (limit, succeeds) in [(1_000, false), (100_000, true)] {
        let schema = SchematronForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap(),
            SchematronForStreamingOptions::new().with_max_work(limit),
        )
        .unwrap()
        .into_result()
        .unwrap();
        for _ in 0..2 {
            let mut reader = StringEventReader::from_str(&xml);
            let mut validation = schema.validate_events();
            let mut failure = None;
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let result = validation
                    .push(&event)
                    .unwrap()
                    .collect::<exemel::Result<Vec<_>>>();
                if let Err(error) = result {
                    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                    assert_eq!(
                        error.context(),
                        Some("Schematron validation work limit exceeded")
                    );
                    assert_eq!(validation.push(&event).unwrap_err(), error);
                    failure = Some(error);
                    break;
                }
            }
            assert_eq!(failure.is_none(), succeeds);
            match failure {
                Some(error) => assert_eq!(validation.finish().unwrap_err(), error),
                None => validation.finish().unwrap(),
            }
        }
        #[cfg(feature = "std")]
        {
            let mut validation = schema.byte_validator();
            let mut failed = false;
            for byte in xml.as_bytes().chunks(1) {
                let result = validation
                    .push(byte)
                    .unwrap()
                    .collect::<exemel::Result<Vec<_>>>();
                if let Err(error) = result {
                    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                    assert_eq!(
                        error.context(),
                        Some("Schematron validation work limit exceeded")
                    );
                    assert_eq!(validation.push(b"").unwrap_err(), error);
                    failed = true;
                    break;
                }
            }
            assert_eq!(failed, !succeeds);
            if failed {
                assert_eq!(
                    validation.finish().unwrap_err().category(),
                    ErrorCategory::ResourceLimit
                );
            } else {
                assert_eq!(
                    validation
                        .finish()
                        .unwrap()
                        .collect::<exemel::Result<Vec<_>>>()
                        .unwrap(),
                    []
                );
            }
        }
    }
}

#[test]
fn misplaced_doctypes_preserve_the_original_streaming_failure() {
    use exemel::model::{DoctypeInfo, EventKind, XmlEvent};

    let schema = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'/></pattern></schema>",
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let doctype = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
        name: "r".into(),
        public_id: None,
        system_id: None,
    }));
    for xml in ["<!DOCTYPE r><r/>", "<r/>"] {
        let mut reader = StringEventReader::from_str(xml);
        let mut validation = schema.validate_events();
        for _ in 0..2 {
            let event = reader.next_event().unwrap().unwrap();
            assert!(validation.push(&event).unwrap().next().is_none());
        }
        let error = {
            let mut messages = validation.push(&doctype).unwrap();
            let error = messages.next().unwrap().unwrap_err();
            assert!(messages.next().is_none());
            assert!(messages.next().is_none());
            error
        };
        assert_eq!(error.context(), Some("misplaced streaming doctype event"));
        assert_eq!(validation.push(&doctype).unwrap_err(), error);
        assert_eq!(validation.finish().unwrap_err(), error);
    }
}

#[test]
fn streaming_miscellaneous_events_preserve_root_findings_and_completion() {
    let schema = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'><report test='true()'>root</report></rule></pattern></schema>",
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let mut reader = StringEventReader::from_str(
        "<?before data?><r><![CDATA[value]]><!--comment--><?inside data?></r><?after data?>",
    );
    let mut validation = schema.validate_events();
    let mut findings = Vec::new();
    while let Some(event) = reader.next_event() {
        findings.extend(
            validation
                .push(&event.unwrap())
                .unwrap()
                .map(Result::unwrap),
        );
    }
    validation.finish().unwrap();
    assert_eq!(
        findings
            .iter()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        ["root"]
    );
}

#[test]
fn referenced_compilation_and_owned_event_findings_work_without_byte_adapters() {
    let options = SchematronForStreamingOptions::new().with_phase("#ALL");
    let CompilationStep::Document(request) = SchematronForStreaming::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<schema><include href='rules.sch'/></schema>",
        ))
        .unwrap(),
        options,
    )
    .unwrap() else {
        panic!("include request")
    };
    let schema = request
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<pattern><rule context="item">
                  <assert test="@id">missing id</assert>
                  <report test="@id">found id</report>
                </rule></pattern>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    let mut validation = schema.validate_events();
    let mut reader = StringEventReader::from_str("<r><item/><item id='1'/></r>");
    let mut findings = Vec::new();
    while let Some(event) = reader.next_event() {
        for finding in validation.push(&event.unwrap()).unwrap() {
            findings.push(finding.unwrap());
        }
    }
    validation.finish().unwrap();
    drop(schema);
    assert_eq!(
        findings
            .iter()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        ["missing id", "found id"]
    );

    let error = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<schema><pattern><rule context="item">
              <assert test="count(child) = 1">unsupported</assert>
            </rule></pattern></schema>"#,
        ))
        .unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error, CompilationError::Streaming(_)));
}

#[test]
fn event_errors_are_fused_sticky_and_early_drop_cancels() {
    let schema = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'/></pattern></schema>",
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let mut validation = schema.validate_events();
    let error = {
        let event = XmlEvent::new(EventKind::EndDocument);
        let mut messages = validation.push(&event).unwrap();
        let error = messages.next().unwrap().unwrap_err();
        assert!(messages.next().is_none());
        assert!(messages.next().is_none());
        error
    };
    assert_eq!(
        validation
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err(),
        error
    );
    assert_eq!(validation.finish().unwrap_err(), error);

    let mut validation = schema.validate_events();
    let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    drop(validation.push(&start).unwrap());
    assert!(
        validation
            .finish()
            .unwrap_err()
            .to_string()
            .contains("cancel")
    );
}

#[test]
fn an_event_yields_its_earlier_findings_before_a_work_limit_error() {
    let source = "<schema><pattern><rule context='item'>\
        <report test='true()'>first</report><report test='true()'>second</report>\
        </rule></pattern></schema>";
    let mut split = false;
    for limit in 0..2000 {
        let schema = SchematronForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap(),
            SchematronForStreamingOptions::new().with_max_work(limit),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut reader = StringEventReader::from_str("<item/>");
        let mut validation = schema.validate_events();
        let mut texts = Vec::new();
        let mut failed = false;
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let mut messages = validation.push(&event).unwrap();
            let before = texts.len();
            for message in messages.by_ref() {
                match message {
                    Ok(message) => texts.push(message.text().to_owned()),
                    Err(error) => {
                        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                        split |= texts.len() == before + 1;
                        failed = true;
                    }
                }
            }
            assert!(messages.next().is_none());
            drop(messages);
            if failed {
                validation.push(&event).unwrap_err();
                break;
            }
        }
        assert_eq!(texts, ["first", "second"][..texts.len()]);
        if !failed {
            validation.finish().unwrap();
            assert_eq!(texts.len(), 2);
            assert!(split, "some allowance stops between the two findings");
            return;
        }
    }
    panic!("the document fits the largest allowance");
}

#[test]
fn cancelled_event_sessions_retain_their_first_error_in_public_diagnostics() {
    let checked = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str("<schema/>")).expect("schema xml"),
    )
    .expect("schema step")
    .into_result()
    .expect("streaming schema");
    let mut validator = checked.validate_events();
    let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    drop(validator.push(&start).expect("pending input"));
    let Err(error) = validator.push(&start) else {
        panic!("cancelled input must fail")
    };
    assert_eq!(error.context(), Some("Schematron validation cancelled"));
    assert!(format!("{validator:?}").contains("failure: Some("));
    assert_eq!(
        validator
            .finish()
            .expect_err("sticky cancellation")
            .to_string(),
        error.to_string()
    );
}
