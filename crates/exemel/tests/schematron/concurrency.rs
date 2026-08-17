#![expect(clippy::panic, reason = "test assertions")]

use exemel::dom::ReadOnlyDocument;
use exemel::schematron::ValidationItem;
#[cfg(feature = "std")]
use exemel::schematron::ValidationMessage;
use exemel::stream::adapters::StringEventReader;
use std::sync::Barrier;
use std::thread;

#[cfg(feature = "std")]
#[test]
fn concurrent_schematron_validations_share_compiled_schemas_not_findings() {
    use crate::schematron_collected::{CollectStreamingValidation, CollectValidation};

    let xml = r#"<schema><let name="required" value="'yes'"/>
      <pattern><rule context="item">
        <assert test="@ok = $required">missing</assert>
        <report test="@flag">flagged</report>
      </rule></pattern></schema>"#;
    let schema = crate::support::compile_schema(xml, |_| None).expect("schema");
    let streaming = crate::support::compile_streaming_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="@ok = 'yes'">missing</assert>
          <report test="@flag">flagged</report>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .expect("streaming schema");
    let inputs = [
        "<r><item ok='no'/><item ok='yes' flag='yes'/></r>",
        "<r><item ok='yes'/></r>",
    ];
    let sources = inputs
        .map(|input| ReadOnlyDocument::parse(StringEventReader::from_str(input)).expect("source"));
    let expected: [&[&str]; 2] = [&["missing", "flagged"], &[]];
    let start = Barrier::new(8);
    thread::scope(|scope| {
        for worker in 0..8 {
            let schema = &schema;
            let streaming = &streaming;
            let sources = &sources;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for iteration in 0..32 {
                    let source = (worker + iteration) % 2;
                    let report = schema
                        .collect_validation(&sources[source])
                        .expect("concurrent navigator validation");
                    assert_eq!(
                        report
                            .messages()
                            .map(ValidationMessage::text)
                            .collect::<Vec<_>>(),
                        expected[source],
                    );
                    let report = streaming
                        .collect_reader(&mut StringEventReader::from_str(inputs[source]))
                        .expect("concurrent streaming validation");
                    assert_eq!(
                        report
                            .messages()
                            .map(ValidationMessage::text)
                            .collect::<Vec<_>>(),
                        expected[source],
                    );
                }
            });
        }
    });
}

#[test]
fn request_completion_races_session_debug_and_drop() {
    let schema = crate::support::compile_schema(
        r#"<schema><pattern><rule context="doc">
          <assert test="count(document('aux.xml')/aux) = 1">missing</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .expect("schema");
    let source = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).expect("source");
    for cancel in [false, true] {
        for _ in 0..64 {
            let mut validator = schema.validate(&source);
            let ValidationItem::Document(request) = validator
                .next()
                .expect("document request")
                .expect("request")
            else {
                panic!("expected auxiliary document request");
            };
            let auxiliary =
                ReadOnlyDocument::parse(StringEventReader::from_str("<aux/>")).expect("auxiliary");
            let start = Barrier::new(2);
            thread::scope(|scope| {
                let completion = scope.spawn(|| {
                    start.wait();
                    request.provide(auxiliary)
                });
                start.wait();
                for _ in 0..if cancel { 1 } else { 8 } {
                    assert!(format!("{validator:?}").contains("DocValidator"));
                    if !cancel {
                        thread::yield_now();
                    }
                }
                if cancel {
                    drop(validator);
                    if let Err(error) = completion.join().expect("request completion") {
                        assert!(error.to_string().contains("cancelled"), "{error}");
                    }
                } else {
                    completion
                        .join()
                        .expect("request completion")
                        .expect("live session");
                    assert!(validator.next().is_none());
                }
            });
        }
    }
}
