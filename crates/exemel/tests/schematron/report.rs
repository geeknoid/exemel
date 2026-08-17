//! Validity, message kinds, and collection traits of `ValidationReport`.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::collections::HashSet;

use exemel::schematron::MessageKind;

use crate::support::{ORDER_SCHEMA, validate};
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::ValidationMessage;
use exemel::schematron::ValidationReport;

#[test]
fn report_collection_traits_preserve_finding_order() {
    let report = validate(ORDER_SCHEMA, r#"<order><line qty="0"/></order>"#);
    let expected: Vec<_> = report.messages().cloned().collect();
    assert_ne!(expected, [] as [ValidationMessage; 0]);
    assert_eq!(report.as_ref(), expected.as_slice());
    assert_eq!((&report).into_iter().cloned().collect::<Vec<_>>(), expected);
    assert_eq!((&report).into_iter().cloned().collect::<Vec<_>>(), expected);
    assert_eq!(report.into_iter().collect::<Vec<_>>(), expected);
    let empty = ValidationReport::default();
    assert_eq!(empty.as_ref(), []);
    assert_eq!((&empty).into_iter().count(), 0);
    assert_eq!(empty.into_iter().count(), 0);
}

#[test]
fn valid_document_produces_no_assert_failures() {
    let report = validate(ORDER_SCHEMA, r#"<order id="1"><line qty="2"/></order>"#);
    assert!(report.is_valid(), "unexpected: {:?}", report.messages());
    assert!(report.messages().next().is_none());
}

#[test]
fn messages_can_be_deduplicated_in_a_hash_set() {
    let report = validate(ORDER_SCHEMA, "<order/>");
    let mut messages = report.messages().cloned();
    let first = messages.next().unwrap();
    let second = messages.next().unwrap();
    let mut unique = HashSet::new();

    assert!(unique.insert(first.clone()));
    assert!(!unique.insert(first));
    assert!(unique.insert(second));
    assert_eq!(unique.len(), 2);
}

#[test]
fn failed_assert_is_reported_and_invalidates() {
    // Missing @id and no line elements: both asserts on <order> fire.
    let report = validate(ORDER_SCHEMA, r"<order/>");
    assert!(!report.is_valid());
    let texts: Vec<&str> = report.messages().map(ValidationMessage::text).collect();
    assert!(
        texts.iter().any(|t| t.contains("must have an id")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("at least one line, but has 0")),
        "{texts:?}"
    );
    assert!(report.messages().all(|m| m.kind() == MessageKind::Assert));
    assert_eq!(report.messages().next().unwrap().id(), Some("order-id"));
}

#[test]
fn report_fires_on_true_test_but_stays_valid() {
    // @id present and a line exists, so asserts pass; the zero-qty line triggers an informational
    // report (which does not invalidate the document).
    let report = validate(ORDER_SCHEMA, r#"<order id="7"><line qty="0"/></order>"#);
    assert!(report.is_valid());
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().unwrap().kind(),
        MessageKind::Report
    );
    assert_eq!(report.messages().next().unwrap().role(), Some("warning"));
    assert_eq!(
        report.messages().next().unwrap().text(),
        "Line line has zero quantity."
    );
}

#[test]
fn report_collection_traits_preserve_order_and_support_partition() {
    use crate::schematron_collected::CollectValidation as _;
    use exemel::schematron;
    use exemel::stream::adapters::StringEventReader;

    use schematron::{MessageKind, Schematron, ValidationReport};
    let schema = Schematron::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'><assert test='false()'>first</assert><report test='true()'>second</report></rule></pattern></schema>",
        )).unwrap(),
    ).unwrap().into_result().unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let report = schema.collect_validation(&doc).unwrap();
    let mut extended = ValidationReport::default();
    extended.extend(report.clone());
    assert_eq!(extended, report);
    let (assertions, reports): (ValidationReport, ValidationReport) = report
        .into_iter()
        .partition(|message| message.kind() == MessageKind::Assert);
    assert_eq!(assertions.messages().next().unwrap().text(), "first");
    assert_eq!(reports.messages().next().unwrap().text(), "second");
}

#[test]
fn report_and_diagnostic_display_and_mut_collection_apis_work() {
    const DIAG_SCHEMA: &str = concat!(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#,
        r#"<pattern><rule context="order">"#,
        r#"<assert test="@id" diagnostics="d1">missing id</assert>"#,
        r#"<report test="true()">info notice</report>"#,
        r#"</rule></pattern>"#,
        r#"<diagnostics><diagnostic id="d1">add an id attribute</diagnostic></diagnostics>"#,
        r#"</schema>"#,
    );

    let empty = ValidationReport::new();
    assert!(empty.is_valid());
    assert_eq!(empty.iter().count(), 0);
    assert_eq!(empty.to_string(), "valid (0 findings)");

    let mut report = validate(DIAG_SCHEMA, "<order/>");
    assert!(!report.is_valid());
    assert_eq!(report.iter().count(), 2);

    let first = report.iter().next().unwrap();
    assert_eq!(first.diagnostics().len(), 1);
    assert_eq!(
        first.diagnostics()[0].to_string(),
        "d1: add an id attribute"
    );

    let mut_slice: &mut [ValidationMessage] = report.as_mut();
    assert_eq!(mut_slice.len(), 2);
    assert_eq!(report.iter_mut().count(), 2);
    let mut visited_texts = Vec::new();
    for msg in &mut report {
        visited_texts.push(msg.text().to_owned());
    }
    assert_eq!(visited_texts, ["missing id", "info notice"]);

    let rendered = report.to_string();
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], "invalid (2 findings)");
    assert!(lines[1].contains("missing id"), "{rendered}");
    assert!(lines[2].contains("info notice"), "{rendered}");
}
