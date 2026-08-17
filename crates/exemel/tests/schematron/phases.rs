//! Phase selection: active patterns, `#DEFAULT`/`#ALL`, and unknown phase names.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

use crate::schematron_collected::CollectValidation;
use crate::support::{self, ORDER_SCHEMA, SCH};
#[cfg(feature = "std")]
use exemel::Error;
#[cfg(feature = "std")]
use exemel::Position;
#[cfg(feature = "std")]
use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::ValidationOptions;
use exemel::stream::adapters::StringEventReader;

#[test]
fn phases_activate_only_listed_patterns() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="basic">
      <phase id="basic"><active pattern="p-id"/></phase>
      <phase id="full"><active pattern="p-id"/><title>ignored</title><active pattern="p-qty"/></phase>
      <pattern id="p-id">
        <rule context="line"><assert test="@id">line needs id</assert></rule>
      </pattern>
      <pattern id="p-qty">
        <rule context="line"><assert test="@qty">line needs qty</assert></rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<doc><line id="1"/></doc>"#))
        .unwrap();
    // Default phase = "basic" -> only the id pattern runs; @id present so valid.
    assert!(sch.collect_validation(&doc).unwrap().is_valid());
    // "full" phase also runs the qty pattern -> @qty missing so it fails.
    let full = sch
        .collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("full"))
        .unwrap();
    assert!(!full.is_valid());
    assert_eq!(full.messages().len(), 1);
    // "#ALL" runs every pattern regardless of phase membership.
    assert_eq!(
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#ALL"))
            .unwrap()
            .messages()
            .len(),
        1
    );
    // An unknown phase is an operational error, not a clean bill of health.
    let unknown = sch
        .collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("nope"))
        .unwrap_err();
    assert!(unknown.to_string().contains("nope"));
}

#[test]
fn phase_entry_points_accept_owned_and_borrowed_strings() {
    let sch = support::compile_schema(ORDER_SCHEMA, |_| None).unwrap();
    let xml = "<order/>";
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let phase = String::from("#ALL");
    let resolver = |_: &str| None;
    let expected = sch
        .collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#ALL"))
        .unwrap();

    assert_eq!(
        sch.collect_validation_with_options(
            &doc,
            &ValidationOptions::new().with_phase(phase.as_str())
        )
        .unwrap(),
        expected
    );
    assert_eq!(
        support::validate_documents(&sch, &doc, Some(phase.as_str()), resolver).unwrap(),
        expected
    );
}

#[test]
fn default_phase_without_schema_default_runs_all_patterns() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern id="p"><rule context="item"><assert test="@id">needs id</assert></rule></pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r"<doc><item/></doc>")).unwrap();
    assert_eq!(
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#DEFAULT"))
            .unwrap()
            .messages()
            .len(),
        1
    );
}

#[test]
fn unknown_phase_name_is_reported_as_a_failure() {
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <phase id="basic"><active pattern="p"/></phase>
             <pattern id="p">
               <rule context="item"><assert test="@id">every item needs an id</assert></rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    // A document that genuinely violates the rule.
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc><item/></doc>")).unwrap();
    let error = sch
        .collect_validation_with_options(
            &doc,
            &ValidationOptions::new().with_phase("no-such-phase"),
        )
        .unwrap_err();
    assert!(error.to_string().contains("no-such-phase"), "{error:?}");
    // The declared phase, `#ALL` and `#DEFAULT` are all still honoured.
    assert!(
        !sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("basic"))
            .unwrap()
            .is_valid()
    );
    assert_eq!(
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("basic"))
            .unwrap()
            .messages()
            .len(),
        1
    );
    assert_eq!(
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#ALL"))
            .unwrap()
            .messages()
            .len(),
        1
    );
    assert_eq!(
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#DEFAULT"))
            .unwrap()
            .messages()
            .len(),
        1
    );
    let good = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<doc><item id="1"/></doc>"#))
        .unwrap();
    assert!(
        sch.collect_validation_with_options(&good, &ValidationOptions::new().with_phase("basic"))
            .unwrap()
            .is_valid()
    );
}

#[test]
fn document_validation_preserves_fragment_reports_across_phase_selectors() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="p">
      <phase id="p"><active pattern="checks"/></phase>
      <let name="fragment"><expected xmlns="">ok</expected></let>
      <pattern id="checks">
        <rule context="item">
          <assert test="$fragment/expected = @value">fragment mismatch at <name/></assert>
        </rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let xml = r#"<doc><item value="ok"/><item value="bad"/></doc>"#;
    let borrowed_doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let borrowed = sch.collect_validation(&borrowed_doc).unwrap();
    assert!(!borrowed.is_valid());
    assert_eq!(borrowed.messages().len(), 1);
    assert_eq!(
        borrowed.messages().next().unwrap().text(),
        "fragment mismatch at item"
    );
    let phase_report = sch
        .collect_validation_with_options(&borrowed_doc, &ValidationOptions::new().with_phase("p"))
        .unwrap();
    assert_eq!(phase_report, borrowed);
}

#[test]
fn document_resolver_validation_preserves_reports_across_phase_selectors() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="p">
      <phase id="p"><active pattern="checks"/></phase>
      <let name="external" value="count(document('aux.xml')/aux/item)"/>
      <pattern id="checks">
        <rule context="doc">
          <assert test="$external = @expected">
            Expected <value-of select="@expected"/>, got <value-of select="$external"/>.
          </assert>
        </rule>
      </pattern>
    </schema>"#;
    let resolver =
        |href: &str| (href == "aux.xml").then(|| "<aux><item/><item/></aux>".to_string());
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let xml = r#"<doc expected="3"/>"#;
    let borrowed_doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let borrowed = support::validate_documents(&sch, &borrowed_doc, None, resolver).unwrap();
    assert!(!borrowed.is_valid());
    assert_eq!(borrowed.messages().len(), 1);
    assert_eq!(
        borrowed.messages().next().unwrap().text(),
        "Expected 3, got 2."
    );
    let phase_report =
        support::validate_documents(&sch, &borrowed_doc, Some("p"), resolver).unwrap();
    assert_eq!(phase_report, borrowed);
}

#[cfg(feature = "std")]
#[test]
fn streaming_compilation_keeps_phase_across_document_requests() {
    use crate::schematron_collected::CollectStreamingValidation as _;
    use exemel::schematron;
    use exemel::stream::adapters::StringEventReader;

    let compile = || {
        let options = schematron::SchematronForStreamingOptions::new().with_phase("checks");
        schematron::SchematronForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<schema><include href="a.sch"/><include href="b.sch"/>
                <phase id="checks"><active pattern="a"/></phase></schema>"#,
            ))
            .unwrap(),
            options,
        )
        .unwrap()
    };
    let CompilationStep::Document(first) = compile() else {
        panic!("missing first include")
    };
    assert_eq!(first.location(), "a.sch");
    let CompilationStep::Document(second) = first.provide(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern id="a"><rule context="r"><assert test="@id">missing id</assert></rule></pattern>"#)).unwrap()).unwrap() else { panic!("missing second include") };
    assert_eq!(second.location(), "b.sch");
    let schema = second.provide(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern id="b"><rule context="r"><assert test="false()">inactive</assert></rule></pattern>"#)).unwrap()).unwrap().into_result().unwrap();
    assert!(
        schema
            .collect_reader(&mut StringEventReader::from_str(r#"<r id="ok"/>"#))
            .unwrap()
            .is_valid()
    );
    assert!(
        !schema
            .collect_reader(&mut StringEventReader::from_str("<r/>"))
            .unwrap()
            .is_valid()
    );

    let CompilationStep::Document(first) = compile() else {
        panic!("missing include");
    };
    let CompilationStep::Document(second) = first.provide(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern id="a"><rule context="r"><assert test="@id">missing id</assert></rule></pattern>"#)).unwrap()).unwrap() else {
        panic!("missing second include");
    };
    let error = second.provide(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern id="b"><rule context="r"><assert test="child">unsupported</assert></rule></pattern>"#)).unwrap()).unwrap_err();
    assert!(
        matches!(&error, schematron::CompilationError::Streaming(inner) if error.to_string() == inner.to_string())
    );

    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    let schematron::CompilationError::Schema(diagnostics) = request.unavailable().unwrap_err()
    else {
        panic!("missing schema error");
    };
    assert_eq!(diagnostics[0].location(), Some("a.sch"));
    let CompilationStep::Document(request) = compile() else {
        panic!("missing include")
    };
    let error = Error::well_formedness(Position::START).with_context("loading failed");
    let expected = error.clone();
    let schematron::CompilationError::Loading { location, error } =
        request.fail(error).unwrap_err()
    else {
        panic!("missing loading error")
    };
    assert_eq!(location.as_deref(), Some("a.sch"));
    assert_eq!(error, expected);
    assert!(matches!(
        compile().into_result(),
        Err(schematron::CompilationError::Loading { .. })
    ));
}
