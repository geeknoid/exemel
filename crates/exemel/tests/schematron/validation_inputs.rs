#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration test assertions")]

use crate::legacy_dom::node_provider;
use std::cell::Cell;

#[cfg(feature = "readwrite-dom")]
use exemel::dom;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::NodeProvider;
use exemel::dom::{
    Navigator, NodeHandle, ReadOnlyDocument, ReadOnlyDocument as Document, SourceDocument,
};
use exemel::schematron::ValidationMessage;
use exemel::schematron::{
    CompilationError, CompilationResource, DocValidator, Schematron, ValidationItem,
    ValidationOptions, ValidationReport,
};
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, ErrorCategory, Position};
use node_provider::{provider_links, provider_metadata, provider_reads, provider_values};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const SCHEMA: &str = r#"<schema defaultPhase="check">
<phase id="check"><active pattern="local"/><active pattern="external"/></phase>
<let name="frag"><expected xmlns="">yes</expected></let>
<pattern id="local"><rule context="item">
  <assert test="$frag/expected = @value and count(document('aux.xml')/aux/item) = 1">bad item</assert>
</rule></pattern>
<pattern id="external" documents="'external.xml'"><rule context="external">
  <report test="true()">external seen</report>
</rule></pattern>
</schema>"#;

fn resolve(uri: &str) -> Option<String> {
    match uri {
        "aux.xml" => Some("<aux><item/></aux>".to_owned()),
        "external.xml" => Some("<external/>".to_owned()),
        _ => None,
    }
}

#[test]
fn complete_input_helpers_match_reports_and_reject_auxiliary_document_requests() {
    let source = "<schema><pattern><rule context='item'>\
        <assert test='@id'>missing id</assert></rule></pattern></schema>";
    let schema = support::compile_schema(source, |_| None).unwrap();
    let streaming = support::compile_streaming_schema(source, |_| None).unwrap();
    for xml in ["<root><item id='é'/></root>", "<root><item/></root>"] {
        let document = Document::parse_str(xml).unwrap();
        let expected = complete(schema.validate(&document)).unwrap();
        let mut utf16 = vec![0xfe, 0xff];
        utf16.extend(xml.encode_utf16().flat_map(u16::to_be_bytes));
        let full_input = xml.to_owned();
        let streaming_input = xml.to_owned();
        assert_eq!(schema.validate_str(full_input).unwrap(), expected);
        assert_eq!(streaming.validate_str(streaming_input).unwrap(), expected);
        for bytes in [xml.as_bytes(), utf16.as_slice()] {
            assert_eq!(schema.validate_bytes(bytes).unwrap(), expected);
            assert_eq!(streaming.validate_bytes(bytes).unwrap(), expected);
        }
    }
    for xml in ["<root/><extra/>", "<root>", "<root/>\u{1}"] {
        assert!(schema.validate_str(xml).is_err(), "{xml:?}");
        assert!(schema.validate_bytes(xml.as_bytes()).is_err(), "{xml:?}");
        assert!(streaming.validate_str(xml).is_err(), "{xml:?}");
        assert!(streaming.validate_bytes(xml.as_bytes()).is_err(), "{xml:?}");
    }
    let schema = support::compile_schema(SCHEMA, |_| None).unwrap();
    let xml = "<doc><item value='yes'/></doc>";
    for error in [
        schema.validate_str(xml).unwrap_err(),
        schema.validate_bytes(xml.as_bytes()).unwrap_err(),
    ] {
        assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
        assert!(
            error
                .to_string()
                .contains("caller-driven Schematron validation"),
            "{error}"
        );
    }
}

fn complete(validator: DocValidator<'_>) -> exemel::Result<ValidationReport> {
    let mut messages = Vec::new();
    for item in validator {
        match item? {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => match resolve(request.location()) {
                Some(xml) => {
                    request.provide(Document::parse(StringEventReader::from_str(&xml))?)?;
                }
                None => request.unavailable()?,
            },
        }
    }
    Ok(messages.into_iter().collect())
}

#[test]
fn resumable_validation_matches_the_document_request_helper() {
    let schema = support::compile_schema(SCHEMA, |_| None).unwrap();
    for xml in [
        "<doc><item value='bad'/></doc>",
        "<doc><item value='yes'/></doc>",
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let expected = support::validate_documents(&schema, &doc, Some("check"), resolve).unwrap();
        assert_eq!(complete(schema.validate(&doc)).unwrap(), expected);
    }
    support::validate_documents(
        &schema,
        &Document::parse(StringEventReader::from_str("<doc/>")).unwrap(),
        Some("unknown"),
        resolve,
    )
    .unwrap_err();
}

#[test]
fn phase_requests_use_dynamic_instance_uris_and_do_not_duplicate_findings_on_restarts() {
    let schema = support::compile_schema(
        r#"<schema defaultPhase="selected">
          <phase id="selected"><active pattern="local"/><active pattern="active"/></phase>
          <pattern id="local"><rule context="doc"><assert test="false()">local</assert></rule></pattern>
          <pattern id="active" documents="/doc/ref"><rule context="external">
            <assert test="@id">missing id</assert></rule></pattern>
          <pattern id="inactive" documents="'never.xml'"><rule context="external">
            <assert test="false()">inactive</assert></rule></pattern>
        </schema>"#, |_| None
    ).unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><ref>one.xml</ref><ref>two.xml</ref><ref>one.xml</ref></doc>",
    ))
    .unwrap();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Message(local) = validator.next().unwrap().unwrap() else {
        panic!("local finding")
    };
    let ValidationItem::Document(first) = validator.next().unwrap().unwrap() else {
        panic!("first resource")
    };
    assert_eq!(first.location(), "one.xml");
    let debug = format!("{first:?}");
    assert!(debug.contains("DocumentRequest"), "{debug}");
    assert!(debug.contains("one.xml"), "{debug}");
    assert!(!debug.contains("<doc>"), "{debug}");
    assert!(!debug.contains("<schema"), "{debug}");
    first
        .provide(Document::parse(StringEventReader::from_str("<external/>")).unwrap())
        .unwrap();
    let ValidationItem::Message(first_message) = validator.next().unwrap().unwrap() else {
        panic!("first auxiliary finding")
    };
    let ValidationItem::Document(second) = validator.next().unwrap().unwrap() else {
        panic!("second resource")
    };
    assert_eq!(second.location(), "two.xml");
    second
        .provide(Document::parse(StringEventReader::from_str("<external id='ok'/>")).unwrap())
        .unwrap();
    let mut messages = vec![local, first_message];
    messages.extend(complete(validator).unwrap());
    let report: ValidationReport = messages.into_iter().collect();
    assert_eq!(
        report
            .messages()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        ["local", "missing id", "missing id"]
    );
}

#[test]
fn inactive_literals_do_not_request_auxiliary_documents() {
    let schema = support::compile_schema(
        r#"<schema><phase id="active"><active pattern="yes"/></phase>
          <phase id="inactive"><active pattern="no"/><let name="unused" value="document('phase.xml')"/></phase>
          <pattern id="yes"><rule context="doc"><assert test="true()">ok</assert></rule></pattern>
          <pattern id="no"><rule context="doc"><assert test="document('pattern.xml')">unused</assert></rule></pattern>
        </schema>"#, |_| None
    ).unwrap();
    let main = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let report = complete(
        schema.validate_with_options(&main, ValidationOptions::new().with_phase("active")),
    )
    .unwrap();
    assert!(report.is_valid());
    let mut validator =
        schema.validate_with_options(&main, ValidationOptions::new().with_phase("inactive"));
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("phase resource")
    };
    assert_eq!(request.location(), "phase.xml");
    schema
        .validate_with_options(&main, ValidationOptions::new().with_phase("unknown"))
        .next()
        .unwrap()
        .unwrap_err();
}

fn auxiliary_schema() -> Schematron {
    support::compile_schema(
        r#"<schema><pattern documents="'aux.xml'"><rule context="aux">
          <assert test="count(document('aux.xml')/aux) = 1">missing</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap()
}

#[test]
fn auxiliary_implicit_xml_namespace_node_belongs_to_the_auxiliary_tree() {
    let rule = r#"<rule context="item">
      <report test="count(namespace::xml/.. | /) = 1">own tree</report>
      <report test="count(namespace::xml/.. | /) != 1">foreign tree</report>
    </rule>"#;
    let direct = support::compile_schema(
        format!("<schema><pattern>{rule}</pattern></schema>"),
        |_| None,
    )
    .unwrap();
    let through = support::compile_schema(
        format!("<schema><pattern documents=\"'aux.xml'\">{rule}</pattern></schema>"),
        |_| None,
    )
    .unwrap();
    let parse = |xml: &str| Document::parse(StringEventReader::from_str(xml)).unwrap();
    let texts = |report: ValidationReport| {
        report
            .messages()
            .map(|message| message.text().to_owned())
            .collect::<Vec<_>>()
    };
    let direct = texts(complete(direct.validate(&parse("<aux><item/></aux>"))).unwrap());
    let through = texts(complete(through.validate(&parse("<doc/>"))).unwrap());
    assert_eq!(direct, ["own tree"]);
    assert_eq!(through, direct);
}

#[test]
fn auxiliary_budgets_are_exact_and_cache_counts_each_uri_once() {
    let schema = auxiliary_schema();
    let main = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let auxiliary = || Document::parse(StringEventReader::from_str("<aux/>")).unwrap();
    let serialized = auxiliary().to_xml_string().unwrap().len();
    for bytes in [serialized, serialized - 1, 0] {
        let mut validator = schema.validate_with_options(
            &main,
            ValidationOptions::new()
                .with_max_referenced_documents(1)
                .with_max_referenced_serialized_bytes(bytes),
        );
        let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
            panic!("auxiliary")
        };
        request.provide(auxiliary()).unwrap();
        let result = complete(validator);
        if bytes == serialized {
            let report = result.unwrap();
            assert!(report.is_valid());
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert!(error.to_string().contains("byte limit"));
        }
    }
    let error = schema
        .validate_with_options(
            &main,
            ValidationOptions::new().with_max_referenced_documents(0),
        )
        .next()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert!(error.to_string().contains("count limit"));
    let calls = Cell::new(0);
    assert!(
        support::validate_documents(&schema, &main, None, |_| {
            calls.set(calls.get() + 1);
            Some("<aux/>".to_owned())
        })
        .unwrap()
        .is_valid()
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn per_node_xpath_work_uses_one_default_validation_allowance() {
    let schema = support::compile_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="count(/r/item[count(/r/item) > 0]) = count(/r/item)">unexpected count</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    for (count, succeeds) in [(12, true), (240, false), (12, true)] {
        let xml = format!("<r>{}</r>", "<item/>".repeat(count));
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let result = complete(schema.validate(&doc));
        if succeeds {
            assert!(result.unwrap().is_valid());
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert_eq!(
                error.context(),
                Some("Schematron validation work limit exceeded")
            );
        }
    }
}

#[test]
fn dom_validation_work_limit_is_exact_for_each_rule_context() {
    let schema = support::compile_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="@code = 'a'">bad code</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    // Measured: validating the document costs 1 unit, and each item that matches the rule and
    // passes its assertion costs 5 more (including borrowed `@code` text read metering).
    for items in [1, 4, 16] {
        let xml = format!("<r>{}</r>", "<item code='a'/>".repeat(items));
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let error = crate::work_budget::assert_exact_work_limit(1 + 5 * items as u64, |limit| {
            complete(
                schema.validate_with_options(&doc, ValidationOptions::new().with_max_work(limit)),
            )
            .map(|report| assert!(report.is_valid(), "{items} items"))
        });
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert_eq!(
            error.context(),
            Some("Schematron validation work limit exceeded")
        );
    }
}

#[test]
fn include_chain_expansion_work_limit_is_exact() {
    let resolve = |href: &str| {
        match href {
            "rule.sch" => Some(r#"<rule context="item"><include href="assert.sch"/></rule>"#),
            "assert.sch" => Some(r#"<assert test="true()">ok</assert>"#),
            _ => None,
        }
        .map(str::to_owned)
    };
    let compile = |comments: usize, elements: usize| {
        support::compile_schema(
            format!(
                r#"<schema>{}{}<pattern><include href="rule.sch"/></pattern></schema>"#,
                "<!---->".repeat(comments),
                "<p/>".repeat(elements)
            ),
            resolve,
        )
    };
    // Measured: loading and expanding the two-level include chain costs 56 units of the fixed
    // 100,000-unit expansion allowance, each comment 5 more, and each empty element 7 more.
    compile(19_986, 2).unwrap();
    assert!(matches!(
        compile(19_982, 5),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::ExpansionWork,
            limit: 100_000,
            ..
        })
    ));
}

#[test]
fn validation_work_does_not_restart_for_each_xpath_expression() {
    let schema = support::compile_schema(
        r#"<schema><pattern><rule context="item">
          <assert test="count(/r/item) = 100">unexpected count</assert>
        </rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let xml = format!("<r>{}</r>", "<item/>".repeat(100));
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = ValidationOptions::new().with_max_work(4_000);
    let mut validator = schema.validate_with_options(&doc, options);
    let error = validator.next().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        error.context(),
        Some("Schematron validation work limit exceeded")
    );
    assert!(validator.next().is_none());
    assert!(validator.next().is_none());
    assert!(complete(schema.validate(&doc)).unwrap().is_valid());
}

#[test]
fn xpath_work_allowance_survives_auxiliary_document_requests() {
    let rule = r#"<rule context="r">
      <assert test="count(/r/item[count(/r/item) > 0]) = 300">unexpected count</assert>
    </rule>"#;
    let schema = support::compile_schema(
        format!("<schema><pattern>{rule}</pattern><pattern documents=\"'aux.xml'\">{rule}</pattern></schema>"),
        |_| None,
    )
    .unwrap();
    let xml = format!("<r>{}</r>", "<item/>".repeat(300));
    let parse = || Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let main = parse();
    for (limit, succeeds) in [(150_000, false), (10_000_000, true)] {
        let mut validator =
            schema.validate_with_options(&main, ValidationOptions::new().with_max_work(limit));
        let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
            panic!("local XPath work must finish before the auxiliary request");
        };
        assert_eq!(request.location(), "aux.xml");
        request.provide(parse()).unwrap();
        let result = complete(validator);
        if succeeds {
            assert!(result.unwrap().is_valid());
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert_eq!(
                error.context(),
                Some("Schematron validation work limit exceeded")
            );
        }
    }
}

#[test]
fn documents_expressions_rewrite_literal_document_calls_and_request_the_selected_uris() {
    let schema = support::compile_schema(
        r#"<schema><pattern documents="document('index.xml')/index/ref">
          <rule context="aux"><report test="true()">selected</report></rule>
        </pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let main = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut requested = Vec::new();
    let mut messages = Vec::new();
    for item in schema.validate(&main) {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                requested.push(request.location().to_owned());
                let xml = match request.location() {
                    "index.xml" => "<index><ref>aux.xml</ref></index>",
                    "aux.xml" => "<aux/>",
                    other => panic!("unexpected resource {other}"),
                };
                request
                    .provide(Document::parse(StringEventReader::from_str(xml)).unwrap())
                    .unwrap();
            }
            ValidationItem::Message(message) => messages.push(message.text().to_owned()),
        }
    }
    assert_eq!(requested, ["index.xml", "aux.xml"]);
    assert_eq!(messages, ["selected"]);
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn malformed_auxiliary_trees_report_the_uri_and_preserve_terminal_state() {
    use exemel::dom::Document;
    let schema = auxiliary_schema();
    let main = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut auxiliary = Document::parse(StringEventReader::from_str("<aux/>")).unwrap();
    let root = auxiliary.document_element().unwrap().handle();
    auxiliary
        .edit_element(root)
        .unwrap()
        .append_text("\0")
        .unwrap();
    let mut validator = schema.validate(&main);
    assert!(format!("{validator:?}").contains("finished: false"));
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary request")
    };
    request.provide(auxiliary).unwrap();
    let error = validator.next().unwrap().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot serialize Schematron auxiliary document \"aux.xml\""),
        "{error}"
    );
    assert!(validator.next().is_none());
    assert!(validator.next().is_none());
    assert!(format!("{validator:?}").contains("finished: true"));
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn auxiliary_trees_that_exhaust_generated_prefixes_keep_the_resource_limit() {
    use core::fmt::Write as _;
    use exemel::dom::Document;
    let schema = auxiliary_schema();
    let main = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut declarations = String::new();
    for index in 0..64 {
        write!(declarations, " xmlns:ns{index}='urn:{index}'").unwrap();
    }
    let mut auxiliary = Document::parse(StringEventReader::from_str(&format!(
        "<aux{declarations}/>"
    )))
    .unwrap();
    let root = auxiliary.document_element().unwrap().handle();
    let _ = auxiliary
        .edit_element(root)
        .unwrap()
        .set_attribute_ns(Some("urn:x"), None, "a", "v")
        .unwrap();
    let mut validator = schema.validate(&main);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary request")
    };
    request.provide(auxiliary).unwrap();
    let error = validator.next().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit, "{error}");
    assert!(!error.to_string().contains("cannot serialize"), "{error}");
    assert!(validator.next().is_none());
}

#[test]
fn auxiliary_count_and_byte_limits_apply_across_all_answers() {
    let schema = support::compile_schema(
        r#"<schema><pattern documents="/doc/ref"><rule context="aux">
          <assert test="true()">ok</assert></rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let main = Document::parse(StringEventReader::from_str(
        "<doc><ref>one.xml</ref><ref>two.xml</ref></doc>",
    ))
    .unwrap();
    let auxiliary = || Document::parse(StringEventReader::from_str("<aux/>")).unwrap();
    let bytes = auxiliary().to_xml_string().unwrap().len();
    let mut validator = schema.validate_with_options(
        &main,
        ValidationOptions::new().with_max_referenced_documents(1),
    );
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("first resource");
    };
    request.provide(auxiliary()).unwrap();
    assert!(
        validator
            .next()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("count limit")
    );
    for budget in [bytes * 2, bytes * 2 - 1] {
        let mut validator = schema.validate_with_options(
            &main,
            ValidationOptions::new()
                .with_max_referenced_documents(2)
                .with_max_referenced_serialized_bytes(budget),
        );
        let ValidationItem::Document(first) = validator.next().unwrap().unwrap() else {
            panic!("first resource");
        };
        first.provide(auxiliary()).unwrap();
        let ValidationItem::Document(second) = validator.next().unwrap().unwrap() else {
            panic!("second resource");
        };
        assert_eq!(second.location(), "two.xml");
        second.provide(auxiliary()).unwrap();
        let result = complete(validator);
        if budget == bytes * 2 {
            let report = result.unwrap();
            assert!(report.is_valid());
        } else {
            assert!(result.unwrap_err().to_string().contains("byte limit"));
        }
    }
}

#[test]
fn compilation_rebases_literal_auxiliary_uris_but_dynamic_uris_remain_verbatim() {
    let schema = support::compile_schema(
        r#"<schema><include href="catalog/rules.sch"/></schema>"#,
        |uri| {
            (uri == "catalog/rules.sch").then(|| {
                r#"<pattern><rule context="doc">
            <assert test="count(document('data.xml')/aux) = 1">data</assert>
        </rule></pattern>"#
                    .to_owned()
            })
        },
    )
    .unwrap();
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary");
    };
    assert_eq!(request.location(), "catalog/data.xml");
    request
        .provide(Document::parse(StringEventReader::from_str("<aux/>")).unwrap())
        .unwrap();
    let report = complete(validator).unwrap();
    assert!(report.is_valid());
}

#[test]
fn unavailable_and_original_loading_errors_are_terminal() {
    let schema = auxiliary_schema();
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("resource")
    };
    assert!(
        request
            .unavailable()
            .unwrap_err()
            .to_string()
            .contains("aux.xml")
    );
    validator.next().unwrap().unwrap_err();
    assert!(validator.next().is_none());
    let original =
        Error::invalid_encoding(Position::new(17, 3, 5)).with_context("loader original context");
    let expected = original.clone();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("resource")
    };
    let failed = request.fail(original).unwrap_err();
    assert_eq!(failed, expected);
    assert!(failed.is_invalid_encoding());
    assert_eq!(failed.context(), Some("loader original context"));
    assert_eq!(failed.position(), Position::new(17, 3, 5));
    assert_eq!(validator.next().unwrap().unwrap_err(), expected);
    assert!(validator.next().is_none());
}

#[test]
fn borrowing_requests_leave_main_alive_when_answered_or_abandoned() {
    let schema = auxiliary_schema();
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let original = doc.to_xml_string().unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let main = TrackedNavigator {
        document: &doc,
        dropped: Arc::clone(&dropped),
    };
    let main = SourceDocument::new(main).unwrap();
    let step = schema.validate(&main);
    assert!(!dropped.load(Ordering::SeqCst));
    drop(step);
    assert!(!dropped.load(Ordering::SeqCst));
    assert_eq!(main.provider().document.to_xml_string().unwrap(), original);
    drop(main);
    assert!(dropped.load(Ordering::SeqCst));
    let dropped = Arc::new(AtomicBool::new(false));
    let main = TrackedNavigator {
        document: &doc,
        dropped: Arc::clone(&dropped),
    };
    let main = SourceDocument::new(main).unwrap();
    let mut validator = schema.validate(&main);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary");
    };
    request
        .provide(Document::parse(StringEventReader::from_str("<aux/>")).unwrap())
        .unwrap();
    let report = complete(validator).unwrap();
    assert!(report.is_valid());
    assert!(!dropped.load(Ordering::SeqCst));
    assert_eq!(main.provider().document.to_xml_string().unwrap(), original);
    drop(main);
    assert!(dropped.load(Ordering::SeqCst));
}

struct TrackedNavigator<'a> {
    document: &'a Document,
    dropped: Arc<AtomicBool>,
}

impl Drop for TrackedNavigator<'_> {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl NodeProvider for TrackedNavigator<'_> {
    fn for_each_unparsed_entity(&self, _: &mut dyn FnMut(&str, &str)) {
        panic!("the borrowed primary document must not be copied");
    }
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.document, visitor);
    }
    fn root_handle(&self) -> NodeHandle {
        self.document.root().as_node().handle()
    }
    provider_reads!(self => self.document);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn borrowed_and_read_only_inputs_mix_without_losing_auxiliary_xpath_fidelity() {
    let schema = support::compile_schema(
        r#"<schema><ns prefix="p" uri="urn:parts"/>
          <pattern documents="'aux.xml'"><rule context="aux">
            <assert test="count(p:item) = 1 and count(comment()) = 1 and count(processing-instruction('status')) = 1">axes</assert>
            <assert test="count(id('declared')) = 1">DTD ID</assert>
            <assert test="p:item/@xml:id = 'xml-id' and count(p:item/namespace::p) = 1">names</assert>
          </rule></pattern>
        </schema>"#, |_| None
    ).unwrap();
    let xml = r#"<!DOCTYPE aux [<!ATTLIST item key ID #IMPLIED>]><aux xmlns:p="urn:parts"><p:item xml:id="xml-id"/><item key="declared"/><!--kept--><?status ok?></aux>"#;
    let expected = support::validate_documents(
        &schema,
        &Document::parse(StringEventReader::from_str("<doc/>")).unwrap(),
        None,
        |_| Some(xml.to_owned()),
    )
    .unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut validator = schema.validate(&read_only);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary")
    };
    request
        .provide(Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap();
    let report = complete(validator).unwrap();
    assert_eq!(report, expected);
    assert!(report.is_valid());
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary")
    };
    request
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap();
    let report = complete(validator).unwrap();
    assert_eq!(report, expected);
}

#[test]
fn pattern_documents_handles_nodes_and_scalars() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern documents="/doc/ref">
        <rule context="external"><assert test="@ok">external <value-of select="@id"/> needs ok</assert></rule>
      </pattern>
      <pattern documents="'scalar.xml'">
        <rule context="external"><assert test="@ok">scalar document needs ok</assert></rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        r"<doc><ref>good.xml</ref></doc>",
    ))
    .unwrap();
    let resolver = |href: &str| match href {
        "good.xml" => Some(r#"<root><external id="good"/></root>"#.to_string()),
        "scalar.xml" => Some("<root><external/></root>".to_string()),
        _ => None,
    };
    let report = support::validate_documents(&sch, &doc, None, resolver).unwrap();
    let texts: Vec<_> = report.messages().map(ValidationMessage::text).collect();
    assert_eq!(
        texts,
        vec!["external good needs ok", "scalar document needs ok"]
    );
}

#[test]
fn auxiliary_document_requests_propagate_base_uri_and_chain_relative_lookups() {
    let schema = support::compile_schema(
        r#"<schema><pattern documents="document('dir/index.xml')/index/ref">
          <rule context="aux"><report test="true()">chained</report></rule>
        </pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    let main = Document::parse_with_options(
        StringEventReader::from_str("<r/>"),
        &DocumentLoadOptions::default().with_base_uri("https://example.com/root/main.xml"),
        None,
    )
    .unwrap();
    let mut requests = Vec::new();
    let mut messages = Vec::new();
    for item in schema.validate(&main) {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                requests.push((
                    request.location().to_owned(),
                    request.base_uri().map(str::to_owned),
                ));
                let xml = match request.location() {
                    "https://example.com/root/dir/index.xml" => {
                        "<index><ref>nested/aux.xml</ref></index>"
                    }
                    "https://example.com/root/dir/nested/aux.xml" => "<aux/>",
                    other => panic!("unexpected location {other}"),
                };
                // Provide auxiliary documents without their own base_uri so the chained lookup
                // proves DocValidator recorded the resolved URI as the auxiliary tree's base URI.
                request
                    .provide(Document::parse(StringEventReader::from_str(xml)).unwrap())
                    .unwrap();
            }
            ValidationItem::Message(message) => messages.push(message.text().to_owned()),
        }
    }
    assert_eq!(
        requests,
        [
            (
                "https://example.com/root/dir/index.xml".to_owned(),
                Some("https://example.com/root/main.xml".to_owned()),
            ),
            (
                "https://example.com/root/dir/nested/aux.xml".to_owned(),
                Some("https://example.com/root/dir/index.xml".to_owned()),
            ),
        ]
    );
    assert_eq!(messages, ["chained"]);

    // Control characters in the active base URI must be rejected by check_request_location.
    let bad_base = Document::parse_with_options(
        StringEventReader::from_str("<r/>"),
        &DocumentLoadOptions::default().with_base_uri("https://example.com/bad\nbase/main.xml"),
        None,
    )
    .unwrap();
    let mut validator = schema.validate(&bad_base);
    let error = validator.next().unwrap().unwrap_err();
    assert!(
        error.to_string().contains("control characters"),
        "expected control-character rejection, got {error}"
    );
}

#[test]
fn external_patterns_keep_source_and_loaded_node_variables_in_one_arena() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="source_node" value="/doc/level/item"/>
      <let name="loaded" value="document('aux.xml')/aux/item"/>
      <pattern documents="'external.xml'">
        <rule context="external">
          <assert test="$source_node/@id = 'source' and $loaded/@id = 'aux' and /external and not(/doc)">
            wrong owning document
          </assert>
          <report test="$source_node/@id = 'source' and $loaded/@id = 'aux' and /external and not(/doc)">
            <value-of select="$source_node/@id"/> / <value-of select="$loaded/@id"/>
          </report>
        </rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><level><item id='source'/></level></doc>",
    ))
    .unwrap();
    for external in [
        "<external/>",
        "<external><level><item id='external'/></level></external>",
    ] {
        let resolver = |uri: &str| match uri {
            "aux.xml" => Some("<aux><item id='aux'/></aux>".to_string()),
            "external.xml" => Some(external.to_string()),
            _ => None,
        };
        let report = support::validate_documents(&sch, &doc, None, resolver).unwrap();
        assert!(report.is_valid(), "{report:?}");
        assert_eq!(report.messages().len(), 1, "{report:?}");
        assert_eq!(report.messages().next().unwrap().text(), "source / aux");
    }
}

#[test]
fn document_function_references_are_loaded_as_schema_variables() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="external_count" value="count(document(  'aux.xml'  )/aux/item)"/>
      <pattern>
        <rule context="doc">
          <assert test="$external_count = @expected">
            Expected <value-of select="@expected"/> external items, got <value-of select="$external_count"/>.
          </assert>
        </rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str(r#"<doc expected="3"/>"#)).unwrap();
    let report = support::validate_documents(&sch, &doc, None, |href| {
        (href == "aux.xml").then(|| "<aux><item/><item/></aux>".to_string())
    })
    .unwrap();
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().unwrap().text(),
        "Expected 3 external items, got 2."
    );
}

#[test]
fn document_call_resolves_against_include_base_uri() {
    // ISO §6.6 base-URI fixup: document('include.sch') inside a rule included from subdir/ must
    // resolve to subdir/include.sch, loaded via the resolver and navigable cross-document.
    let schema = r#"<sch:schema xmlns:sch="http://purl.oclc.org/dsdl/schematron">
        <sch:pattern><sch:include href="subdir/include.sch"/></sch:pattern></sch:schema>"#;
    let included = r#"<rule xmlns="http://purl.oclc.org/dsdl/schematron" context="/">
        <report test="local-name(document('include.sch')/*[1]) = 'rule'"/></rule>"#;
    let resolver = |href: &str| -> Option<String> {
        match href {
            "subdir/include.sch" => Some(included.to_string()),
            _ => None,
        }
    };
    let sch = support::compile_schema(schema, resolver).unwrap();
    let src = Document::parse(StringEventReader::from_str("<element/>")).unwrap();
    let report = support::validate_documents(&sch, &src, None, resolver).unwrap();
    assert_eq!(
        report.messages().len(),
        1,
        "document() should resolve to subdir/include.sch"
    );

    // A resolver that only knows the un-fixed-up path must fail with the base-resolved URI
    // (rather than silently suppressing the report or resolving the bare basename).
    let no_base = |href: &str| (href == "include.sch").then(|| included.to_string());
    let error = support::validate_documents(&sch, &src, None, no_base).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot resolve auxiliary document 'subdir/include.sch'"),
        "must require the base-resolved path: {error:?}"
    );
}

#[test]
fn navigator_validation_matches_document_with_phases_fragments_and_external_trees() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="checks">
      <phase id="checks"><active pattern="local"/><active pattern="external"/></phase>
      <let name="fragment"><expected xmlns="">yes</expected></let>
      <let name="source" value="/doc/item"/>
      <let name="loaded" value="document('aux.xml')/aux/item"/>
      <pattern id="local">
        <rule context="item">
          <assert test="$fragment/expected = @value and $loaded/@id = 'aux'">
            bad <name/>: <value-of select="@value"/>
          </assert>
        </rule>
      </pattern>
      <pattern id="external" documents="'external.xml'">
        <rule context="external">
          <report test="$source/@id = 'source' and $loaded/@id = 'aux' and /external">
            <name/> from <value-of select="$source/@id"/>
          </report>
        </rule>
      </pattern>
    </schema>"#;
    let source = r#"<doc><item id="source" value="bad"/></doc>"#;
    let resolver = |uri: &str| match uri {
        "aux.xml" => Some("<aux><item id='aux'/></aux>".to_string()),
        "external.xml" => Some("<external/>".to_string()),
        _ => None,
    };
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
    let expected = support::validate_documents(&sch, &doc, Some("checks"), resolver).unwrap();
    assert_eq!(expected.messages().len(), 2, "{expected:?}");
    let dynamic: &(dyn Navigator + Sync) = &doc;
    assert_eq!(
        support::validate_documents(&sch, dynamic, Some("checks"), resolver).unwrap(),
        expected
    );
    #[cfg(feature = "readwrite-dom")]
    {
        let mutable = dom::Document::from_document(&doc).unwrap();
        assert_eq!(
            support::validate_documents(
                &sch,
                &mutable.namespace_axis_view().unwrap(),
                Some("checks"),
                resolver
            )
            .unwrap(),
            expected
        );
    };
    #[cfg(feature = "readonly-dom")]
    {
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
        assert_eq!(
            support::validate_documents(&sch, &read_only, Some("checks"), resolver).unwrap(),
            expected
        );
        assert_eq!(
            support::validate_documents(&sch, &read_only, None, resolver).unwrap(),
            expected
        );
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_navigator_reports_namespaced_locations_and_resolver_errors() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="t" uri="urn:test"/>
      <pattern><rule context="t:item">
        <assert test="@ok and count(document('aux.xml')/aux/item) = 1">
          <name/> needs ok
        </assert>
      </rule></pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let xml = "<r xmlns:t='urn:test'><t:item/><t:item ok='yes'/></r>";
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let resolver = |uri: &str| (uri == "aux.xml").then(|| "<aux><item/></aux>".to_string());
    let expected = support::validate_documents(&sch, &doc, None, resolver).unwrap();
    assert_eq!(expected.messages().len(), 1);
    assert_eq!(
        support::validate_documents(&sch, &read_only, None, resolver).unwrap(),
        expected
    );
    sch.collect_validation(&read_only).unwrap_err();
    assert_eq!(
        sch.collect_validation(&read_only).unwrap_err(),
        sch.collect_validation(&doc).unwrap_err()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_navigator_without_auxiliary_trees_matches_document() {
    let sch = support::compile_schema(support::ORDER_SCHEMA, |_| None).unwrap();
    let xml = r#"<order><line qty="0"/></order>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(
        sch.collect_validation(&read_only).unwrap(),
        sch.collect_validation(&doc).unwrap()
    );
    assert_eq!(
        sch.collect_validation_with_options(
            &read_only,
            &ValidationOptions::new().with_phase("unknown")
        ),
        sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("unknown"))
    );
}

struct ForwardingNavigator<'a>(&'a dyn Navigator);

impl NodeProvider for ForwardingNavigator<'_> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.0, visitor);
    }
    provider_metadata!(self => self.0);
    provider_reads!(self => self.0);
}

#[test]
fn native_stores_report_the_same_findings_as_other_navigators() {
    let sch = support::compile_schema(
        r#"<schema>
          <ns prefix="p" uri="urn:parts"/>
          <let name="total" value="sum(//p:part/@qty)"/>
          <pattern id="parts">
            <rule context="p:part[@qty]">
              <let name="qty" value="number(@qty)"/>
              <assert test="$qty &gt; 0" diagnostics="d">
                part <value-of select="@id"/> on <name/> has <value-of select="$qty"/> of <value-of select="$total"/>
              </assert>
              <report test="preceding-sibling::p:part/@id = @id">duplicate <value-of select="@id"/></report>
            </rule>
            <rule context="p:part">
              <assert test="@qty">part at depth <value-of select="count(ancestor::*)"/> lacks qty</assert>
            </rule>
          </pattern>
          <pattern id="notes">
            <rule context="note[last()]">
              <report test="normalize-space(.) = ''">empty note in <value-of select="name(..)"/></report>
            </rule>
            <rule context="note">
              <assert test="string-length(.) &lt; 10"><value-of select="."/></assert>
            </rule>
          </pattern>
          <diagnostics><diagnostic id="d">in <value-of select="name(..)"/></diagnostic></diagnostics>
        </schema>"#,
        |_| None,
    )
    .unwrap();
    let xml = r#"<order xmlns:p="urn:parts"><p:part id="a" qty="2"/><p:part id="b" qty="0"/>
      <p:part id="a" qty="1"/><group><p:part id="c"/><note>a long note text</note><note> </note></group></order>"#;
    let read_only = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let forwarded = SourceDocument::new(ForwardingNavigator(&read_only)).unwrap();
    let dynamic: &dyn Navigator = &forwarded;
    let expected = sch.collect_validation(dynamic).unwrap();
    assert_eq!(expected.messages().len(), 5, "{expected:?}");
    assert_eq!(sch.collect_validation(&read_only).unwrap(), expected);
    #[cfg(feature = "readwrite-dom")]
    {
        let document = dom::Document::from_document(&read_only).unwrap();
        assert_eq!(sch.collect_validation(&document).unwrap(), expected);
    }
}

#[test]
fn quoted_document_text_does_not_request_a_document() {
    let schema = compile_schema(
        r#"<schema><let name="text" value="&quot;document('ghost')&quot;"/>
        <pattern><rule context="item"><assert test="$text = &quot;document('ghost')&quot;">changed literal</assert>
        </rule></pattern></schema>"#,
        |_| None,
    ).unwrap();
    let doc = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
    assert!(schema.collect_validation(&doc).unwrap().is_valid());
}

#[test]
fn included_document_uris_preserve_quotes_and_request_identity() {
    for (include, expression, expected) in [
        (
            "dir/rules.sch",
            "document(&quot;a'b.xml&quot;)",
            "dir/a'b.xml",
        ),
        ("dir's/rules.sch", "document('a.xml')", "dir's/a.xml"),
        (
            "dir's/rules.sch",
            "document('a&quot;b.xml')",
            "dir's/a\"b.xml",
        ),
    ] {
        let source = format!("<schema><include href=\"{include}\"/></schema>");
        let schema = compile_schema(source, |href| {
            assert_eq!(href, include);
            Some(format!("<pattern><rule context='item'><assert test=\"{expression}/aux\">missing</assert></rule></pattern>"))
        }).unwrap();
        let doc = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
        let report = validate_documents(&schema, &doc, None, |uri| {
            assert_eq!(uri, expected);
            Some("<aux/>".into())
        })
        .unwrap();
        assert!(report.is_valid());
    }
}

#[test]
fn disabling_auxiliary_resources_does_not_disable_string_evaluation() {
    let schema = compile_schema(
        "<schema><let name='value' value=\"concat('a','b')\"/><pattern><rule context='item'><assert test=\"$value = 'ab'\">value</assert></rule></pattern></schema>",
        |_| None,
    ).unwrap();
    let doc = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
    let options = ValidationOptions::new()
        .with_max_referenced_documents(0)
        .with_max_referenced_serialized_bytes(0);
    assert!(
        schema
            .collect_validation_with_options(&doc, &options)
            .unwrap()
            .is_valid()
    );
}

use crate::schematron_collected::CollectValidation;
use crate::support::{self, compile_schema, validate_documents};

#[cfg(feature = "schematron")]
#[test]
fn compiles_and_evaluates_custom_trees() {
    use crate::tiny_document::TinyDocument;

    use exemel::dom::Navigator;
    const XML: &str = "<r><item id='a'>42</item></r>";

    let schema = TinyDocument::parse(
        "<schema xmlns='http://purl.oclc.org/dsdl/schematron'><pattern><rule context='item'><assert test='@id'>missing id</assert></rule></pattern></schema>",
    );
    let schema = Schematron::compile(schema).unwrap().into_result().unwrap();
    assert!(
        schema
            .validate(&TinyDocument::parse(XML))
            .collect::<exemel::Result<Vec<_>>>()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        schema
            .validate(&TinyDocument::parse("<r><item/></r>") as &dyn Navigator)
            .collect::<exemel::Result<Vec<_>>>()
            .unwrap()
            .len(),
        1
    );
}
