#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration test assertions")]

use core::cell::Cell;
use exemel::dom::{
    DocumentFilter, DocumentLoadOptions, DocumentOptions, Navigator, NodeHandle, ParserItem,
    ReadOnlyByteParser as ByteParser, ReadOnlyDocument, ReadOnlyDocument as Document,
};

use core::ptr;
use exemel::Position;
use exemel::compile::CompilationStep;
use exemel::compile::DocumentRequest;
use exemel::dom::NodeProvider;
use exemel::schematron::{CompilationError, CompilationResource, Schematron, SchematronOptions};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;
#[cfg(feature = "std")]
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic;

fn compile_document<N: Navigator + Send + Sync + 'static>(
    document: impl Navigator + Send + 'static,
    mut resolver: impl FnMut(&str) -> exemel::Result<Option<N>>,
) -> Result<Schematron, CompilationError> {
    let mut step = Schematron::compile(document)?;
    loop {
        match step {
            CompilationStep::Complete(schema) => return Ok(schema),
            CompilationStep::Document(request) => {
                let answer = resolver(request.location());
                step = match answer {
                    Ok(Some(document)) => request.provide(document)?,
                    Ok(None) => request.unavailable()?,
                    Err(error) => request.fail(error)?,
                };
            }
        }
    }
}

const SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
<pattern><rule context="item"><assert test="@id">café needs id</assert></rule></pattern>
</schema>"#;
const INCLUDED: &str = r#"<schema><include href="child.sch"/></schema>"#;

fn compiler(xml: &str) -> CompilationStep<Schematron, CompilationError> {
    Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()).unwrap()
}

fn with_options(
    xml: &str,
    options: SchematronOptions,
) -> Result<CompilationStep<Schematron, CompilationError>, CompilationError> {
    Schematron::compile_with_options(
        ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap(),
        &options,
    )
}

fn request(
    step: CompilationStep<Schematron, CompilationError>,
) -> DocumentRequest<'static, CompilationStep<Schematron, CompilationError>, CompilationError> {
    match step {
        CompilationStep::Document(request) => request,
        CompilationStep::Complete(_) => panic!("expected a referenced document"),
    }
}

fn complete(step: CompilationStep<Schematron, CompilationError>) -> Schematron {
    match step {
        CompilationStep::Complete(schema) => schema,
        CompilationStep::Document(_) => panic!("expected completed compilation"),
    }
}

fn resource(xml: &str) -> exemel::Result<Option<Document>> {
    ReadOnlyDocument::parse(StringEventReader::from_str(xml)).map(Some)
}

#[test]
fn caller_driven_compilation_resolves_nested_includes_and_extends_once() {
    let main = r#"<schema><include href="dir/rules.sch"/><include href="dir/rules.sch"/></schema>"#;
    let pending = request(
        with_options(
            main,
            SchematronOptions::new().with_max_referenced_documents(3),
        )
        .unwrap(),
    );
    assert_eq!(pending.location(), "dir/rules.sch");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<schema><include href="part.sch"/></schema>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "dir/part.sch");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<pattern><rule context="item"><extends href="assert.sch"/></rule></pattern>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "dir/assert.sch");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<rule context="unused"><assert test="@id">id required</assert></rule>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    let schema = complete(compiler);
    let report = schema
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().len(), 2);
    assert!(
        report
            .messages()
            .all(|message| message.text() == "id required")
    );
}

#[test]
fn include_and_extends_share_one_owned_document_request() {
    let main = r#"<schema><pattern><include href="rule.sch"/>
        <rule context="item"><extends href="rule.sch"/></rule></pattern></schema>"#;
    let pending = request(
        with_options(
            main,
            SchematronOptions::new().with_max_referenced_documents(1),
        )
        .unwrap(),
    );
    assert_eq!(pending.location(), "rule.sch");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<rule context="unused"><assert test="@id">id required</assert></rule>"#,
            ))
            .unwrap(),
        )
        .unwrap();
    let schema = complete(compiler);
    let report = schema
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "id required");
}

#[test]
fn dropped_request_abandons_compilation_and_releases_all_owned_sources() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let drops = Arc::new(AtomicUsize::new(0));
    let compiler = Schematron::compile(
        RetainedNavigator {
            document: Arc::new(
                ReadOnlyDocument::parse(StringEventReader::from_str(INCLUDED)).unwrap(),
            ),
            drops: Arc::clone(&drops),
        }
        .adapt(),
    )
    .unwrap();
    let compiler = request(compiler)
        .provide(
            RetainedNavigator {
                document: Arc::new(
                    ReadOnlyDocument::parse(StringEventReader::from_str(
                        r#"<schema><include href="nested.sch"/></schema>"#,
                    ))
                    .unwrap(),
                ),
                drops: Arc::clone(&drops),
            }
            .adapt(),
        )
        .unwrap();
    let step = compiler;
    let CompilationStep::Document(pending) = &step else {
        panic!("expected a referenced document");
    };
    assert_eq!(pending.location(), "nested.sch");
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(step);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn terminal_resource_answers_release_the_compiler_and_supplied_navigator() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for answer in 0..3 {
        let drops = Arc::new(AtomicUsize::new(0));
        let compiler = Schematron::compile(
            RetainedNavigator {
                document: Arc::new(
                    ReadOnlyDocument::parse(StringEventReader::from_str(INCLUDED)).unwrap(),
                ),
                drops: Arc::clone(&drops),
            }
            .adapt(),
        )
        .unwrap();
        let pending = request(compiler);
        let result = match answer {
            0 => pending.unavailable(),
            1 => pending.fail(
                exemel::Error::invalid_encoding(Position::START).with_context("loading failed"),
            ),
            _ => pending.provide(
                RetainedNavigator {
                    document: Arc::new(
                        Document::from_document(&crate::tiny_document::TinyDocument::empty())
                            .unwrap(),
                    ),
                    drops: Arc::clone(&drops),
                }
                .adapt(),
            ),
        };
        result.unwrap_err();
        assert_eq!(
            drops.load(Ordering::SeqCst),
            if answer == 2 { 2 } else { 1 }
        );
    }
}

#[test]
fn compile_completes_without_references_and_reports_schema_errors() {
    let schema = complete(compiler(SCHEMA));
    assert!(
        !schema
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap()
            )
            .unwrap()
            .is_valid()
    );
    Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<schema><pattern><rule context="item"><assert>missing test</assert></rule></pattern></schema>"#)).unwrap()).unwrap_err();
}

#[test]
fn providing_the_final_resource_compiles_and_reports_schema_errors() {
    let error = request(compiler(INCLUDED))
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<pattern><rule context="item"><assert>missing test</assert></rule></pattern>"#,
            ))
            .unwrap(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("test"), "{error}");
}

#[test]
fn failed_request_preserves_original_error_classification_and_position() {
    use core::error::Error as _;

    let position = Position::new(17, 3, 8);
    let original = exemel::Error::invalid_encoding(position).with_context("decoding failed");
    let immediate = request(compiler(INCLUDED)).fail(original).unwrap_err();
    let CompilationError::Loading { location, error } = &immediate else {
        panic!("{immediate}")
    };
    assert_eq!(location.as_deref(), Some("child.sch"));
    assert!(error.is_invalid_encoding());
    assert_eq!(error.position(), position);
    assert_eq!(error.context(), Some("decoding failed"));
    assert!(ptr::eq(
        immediate
            .source()
            .unwrap()
            .downcast_ref::<exemel::Error>()
            .unwrap(),
        error
    ));
    assert!(immediate.to_string().contains("child.sch"));
    assert!(!immediate.to_string().contains("decoding failed"));
    assert!(error.to_string().contains("decoding failed"));
}

#[test]
fn missing_and_invalid_resources_fail_immediately() {
    let immediate = request(compiler(INCLUDED))
        .unavailable()
        .unwrap_err()
        .to_string();
    assert!(
        immediate.contains("could not resolve a Schematron <include> href"),
        "{immediate}"
    );

    let original = exemel::Error::well_formedness(Position::START).with_context("fetch failed");
    let error = request(compiler(INCLUDED)).fail(original).unwrap_err();
    assert!(error.to_string().contains("child.sch"), "{error}");
    let cause = Error::source(&error).unwrap().to_string();
    assert!(cause.contains("fetch failed"), "{cause}");

    let error = request(compiler(INCLUDED))
        .fail(ReadOnlyDocument::parse(StringEventReader::from_str("<not-closed")).unwrap_err())
        .unwrap_err()
        .to_string();
    assert!(error.contains("child.sch"), "{error}");
    assert!(error.contains("Schematron resolver failed"), "{error}");

    let immediate = request(compiler(INCLUDED))
        .provide(Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap())
        .unwrap_err()
        .to_string();
    assert!(immediate.contains("empty"), "{immediate}");
}

#[cfg(feature = "readonly-dom")]
#[test]
fn referenced_answers_accept_different_concrete_navigator_types() {
    let mut compiler =
        compiler(r#"<schema><include href="one.sch"/><include href="two.sch"/></schema>"#);
    let mut requests = 0;
    let schema = loop {
        let pending = match compiler {
            CompilationStep::Document(request) => request,
            CompilationStep::Complete(schema) => break schema,
        };
        requests += 1;
        compiler = if pending.location() == "one.sch" {
            pending.provide(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern><rule context="item"><assert test="@one">one required</assert></rule></pattern>"#)).unwrap()).unwrap()
        } else {
            assert_eq!(pending.location(), "two.sch");
            pending.provide(
                ReadOnlyDocument::parse(StringEventReader::from_str(r#"<pattern><rule context="item"><assert test="@two">two required</assert></rule></pattern>"#))
                .unwrap(),
            ).unwrap()
        };
    };
    assert_eq!(requests, 2);
    let report = schema
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().len(), 2);
    assert!(
        schema
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str(r#"<item one="" two=""/>"#))
                    .unwrap()
            )
            .unwrap()
            .is_valid()
    );
}

#[test]
fn synchronous_compilation_preserves_fallible_resolver_errors() {
    let position = Position::new(17, 3, 8);
    let error = compile_document(
        ReadOnlyDocument::parse(StringEventReader::from_str(INCLUDED)).unwrap(),
        |_| {
            Err::<Option<Document>, _>(
                exemel::Error::invalid_encoding(position).with_context("fetch failed"),
            )
        },
    )
    .unwrap_err();
    let CompilationError::Loading {
        error: original, ..
    } = &error
    else {
        panic!("{error}")
    };
    assert!(original.is_invalid_encoding());
    assert_eq!(original.position(), position);
    assert!(error.to_string().contains("child.sch"), "{error}");
    assert!(original.to_string().contains("fetch failed"), "{original}");
}

#[test]
fn recursive_include_and_extends_keep_the_depth_limit_and_cached_requests() {
    for schema in [
        r#"<schema><include href="loop.sch"/></schema>"#,
        r#"<schema><pattern><rule context="item"><extends href="loop.sch"/></rule></pattern></schema>"#,
    ] {
        let calls = Cell::new(0);
        let target = if schema.contains("extends") {
            r#"<rule><extends href="loop.sch"/></rule>"#
        } else {
            schema
        };
        let error = compile_document(
            ReadOnlyDocument::parse(StringEventReader::from_str(schema)).unwrap(),
            |_| {
                calls.set(calls.get() + 1);
                resource(target)
            },
        )
        .unwrap_err();
        assert_eq!(calls.get(), 1);
        assert!(
            matches!(
                error,
                CompilationError::ResourceLimit {
                    resource: CompilationResource::ReferenceDepth,
                    limit: 16,
                    ..
                }
            ),
            "{error}"
        );
    }
}

#[test]
fn reference_depth_limit_admits_exactly_16_nested_includes() {
    for (levels, admitted) in [(16, true), (17, false)] {
        let requests = Cell::new(0);
        let result = compile_document(
            Document::parse(StringEventReader::from_str(
                r#"<schema><include href="1.sch"/></schema>"#,
            ))
            .unwrap(),
            |href| {
                requests.set(requests.get() + 1);
                let level: usize = href.strip_suffix(".sch").unwrap().parse().unwrap();
                if level == levels {
                    resource(SCHEMA)
                } else {
                    resource(&format!(
                        r#"<schema><include href="{}.sch"/></schema>"#,
                        level + 1
                    ))
                }
            },
        );
        match result {
            Ok(_) => assert!(admitted, "{levels} nested includes must be refused"),
            Err(error) => {
                assert!(!admitted, "{levels} nested includes must compile: {error}");
                assert!(
                    matches!(
                        error,
                        CompilationError::ResourceLimit {
                            resource: CompilationResource::ReferenceDepth,
                            limit: 16,
                            ..
                        }
                    ),
                    "{error}"
                );
            }
        }
        // The 17th reference is refused before it is requested.
        assert_eq!(requests.get(), 16, "{levels} nested includes");
    }
}

#[test]
fn caller_driven_compilation_enforces_main_and_resource_budgets() {
    let error = with_options(
        INCLUDED,
        SchematronOptions::new().with_max_referenced_documents(0),
    )
    .unwrap_err();
    assert!(error.to_string().contains("count limit"));

    let immediate = request(
        with_options(
            INCLUDED,
            SchematronOptions::new().with_max_referenced_serialized_bytes(2),
        )
        .unwrap(),
    )
    .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
    .unwrap_err()
    .to_string();
    assert!(immediate.contains("byte limit"), "{immediate}");
    assert!(
        with_options(
            INCLUDED,
            SchematronOptions::new().with_max_main_document_serialized_bytes(1)
        )
        .unwrap_err()
        .to_string()
        .contains("size limit")
    );
}

#[test]
fn resource_count_and_byte_limits_are_cumulative_across_steps() {
    let main = r#"<schema><include href="one.sch"/><include href="two.sch"/></schema>"#;
    let limited = request(
        with_options(
            main,
            SchematronOptions::new().with_max_referenced_documents(1),
        )
        .unwrap(),
    )
    .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
    .unwrap_err();
    assert!(limited.to_string().contains("count limit"));

    let size = ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>"))
        .unwrap()
        .to_xml_string()
        .unwrap()
        .len();
    let limited = request(
        with_options(
            main,
            SchematronOptions::new().with_max_referenced_serialized_bytes(size * 2 - 1),
        )
        .unwrap(),
    )
    .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
    .unwrap();
    let error = request(limited)
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
        .unwrap_err();
    assert!(error.to_string().contains("byte limit"));

    let limited = request(
        with_options(
            main,
            SchematronOptions::new().with_max_referenced_serialized_bytes(size * 2),
        )
        .unwrap(),
    )
    .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
    .unwrap();
    let limited = request(limited)
        .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<pattern/>")).unwrap())
        .unwrap();
    complete(limited);
}

#[test]
fn budgets_measure_serialized_dom_not_original_source_length() {
    let source = "<schema    ></schema>";
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
    let size = doc.to_xml_string().unwrap().len();
    assert!(size < source.len());
    complete(
        Schematron::compile_with_options(
            doc,
            &SchematronOptions::new().with_max_main_document_serialized_bytes(size),
        )
        .unwrap(),
    );
    with_options(
        source,
        SchematronOptions::new().with_max_main_document_serialized_bytes(size - 1),
    )
    .unwrap_err();

    let source = "<pattern    ></pattern>";
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
    let size = doc.to_xml_string().unwrap().len();
    let limited = request(
        with_options(
            INCLUDED,
            SchematronOptions::new().with_max_referenced_serialized_bytes(size),
        )
        .unwrap(),
    )
    .provide(doc)
    .unwrap();
    complete(limited);
}

#[test]
fn missing_extends_fails_immediately() {
    let missing = compiler(
        r#"<schema><pattern><rule context="item"><extends href="missing.sch"/></rule></pattern></schema>"#,
    );
    let pending = request(missing);
    assert_eq!(pending.location(), "missing.sch");
    let immediate = pending.unavailable().unwrap_err().to_string();
    assert!(immediate.contains("<extends>"), "{immediate}");
}

#[test]
fn request_debug_does_not_expose_source() {
    let compiler = compiler(INCLUDED);
    let debug = format!("{compiler:?}");
    assert!(debug.contains("DocumentRequest"), "{debug}");
    assert!(!debug.contains("<schema"), "{debug}");
    assert!(debug.contains("child.sch"), "{debug}");
}

#[test]
fn parsed_root_and_query_binding_are_checked_at_construction() {
    for source in [
        "<other/>",
        "<s:schema xmlns:s='urn:other'/>",
        "<schema queryBinding='xslt2'/>",
    ] {
        Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap_err();
    }
    Schematron::compile(
        Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap(),
    )
    .unwrap_err();
    for source in [
        "<schema/>",
        "<schema queryBinding='xpath'/>",
        "<schema queryBinding='xslt'/>",
    ] {
        complete(compiler(source));
    }
}

#[test]
fn filtering_preserves_mixed_messages_fragments_and_namespaces() {
    let source = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:a="urn:a">
        <!-- ignored --><?compiler ignored?>
        <ns prefix="a" uri="urn:a"/>
        <let name="data"> before <a:entry><!--retained--><?fragment retained?>payload</a:entry> after </let>
        <pattern><rule context="item">
            <assert test="$data/a:entry = 'payload'">fragment failed</assert>
            <assert test="count($data/a:entry/comment()) = 1">fragment comment lost</assert>
            <assert test="count($data/a:entry/processing-instruction()) = 1">fragment PI lost</assert>
            <assert test="false()"> before <value-of select="$data/a:entry"/> after </assert>
        </rule></pattern>
    </schema>"#;
    let full = complete(
        Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap(),
    );
    let filtered = complete(
        Schematron::compile(
            {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                    DocumentOptions::default().with_filter(DocumentFilter::SCHEMATRON),
                );
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        source,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap(),
        )
        .unwrap(),
    );
    let full = full
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    let filtered = filtered
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(full, filtered);
    assert_eq!(filtered.messages().len(), 1);
    assert_eq!(
        filtered.messages().next().unwrap().text(),
        "before payload after"
    );
}

#[test]
fn let_fragments_omit_top_level_comments_and_pis_but_keep_nested_ones() {
    let source = r#"<schema><let name="data"><!--not retained--><?top not-retained?>
        <data><!--retained--><?nested retained?><entry>payload</entry></data>
        </let><pattern><rule context="item">
        <assert test="count($data/comment()) = 0">top-level comment should be omitted</assert>
        <assert test="count($data/processing-instruction()) = 0">top-level PI should be omitted</assert>
        <assert test="$data/data/comment() = 'retained'">nested comment lost</assert>
        <assert test="$data/data/processing-instruction('nested') = 'retained'">nested PI lost</assert>
        </rule></pattern></schema>"#;
    let compiled = complete(
        Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap(),
    );
    assert!(
        compiled
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap()
            )
            .unwrap()
            .is_valid()
    );
}

#[test]
fn include_expansion_applies_inside_fragments_and_message_markup() {
    let source = r#"<schema><let name="data"><include href="data.xml"/></let>
        <pattern><rule context="item">
        <assert test="$data/data/entry = 'payload'">fragment include lost</assert>
        <assert test="false()">before <emph><include href="message.xml"/></emph> after</assert>
        </rule></pattern></schema>"#;
    let compiled = compile_document(
        ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap(),
        |href| match href {
            "data.xml" => resource("<data><entry>payload</entry></data>"),
            "message.xml" => resource("<emph>included</emph>"),
            _ => Ok(None),
        },
    )
    .unwrap();
    let report = compiled
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().unwrap().text(),
        "before included after"
    );
}

#[test]
fn included_abstract_rules_patterns_and_message_text_are_compiled_in_place() {
    let source = r#"<schema><include href="defs.sch"/>
        <pattern id="actual" is-a="base"><param name="test" value="@id"/></pattern></schema>"#;
    let included = r#"<schema><pattern id="base" abstract="true">
        <rule id="shared" abstract="true"><assert test="$test">before <name/> after</assert></rule>
        <rule context="item"><extends rule="shared"/></rule>
    </pattern></schema>"#;
    let compiled = compile_document(
        ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap(),
        |_| resource(included),
    )
    .unwrap();
    let report = compiled
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(
        report.messages().next().unwrap().text(),
        "before item after"
    );
    assert!(
        compiled
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item id='ok'/>")).unwrap()
            )
            .unwrap()
            .is_valid()
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn readonly_main_and_references_work_without_conversion_to_mutable_dom() {
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<schema><include href="rules.sch"/></schema>"#,
    ))
    .unwrap();
    let included = r#"<schema><let name="data"><entry>retained</entry></let>
        <pattern><rule context="item"><assert test="false()"><value-of select="$data/entry"/></assert>
        </rule></pattern></schema>"#;
    let compiled = compile_document(main, |_| {
        Ok(Some(ReadOnlyDocument::parse(StringEventReader::from_str(
            included,
        ))?))
    })
    .unwrap();
    assert_eq!(
        compiled
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap()
            )
            .unwrap()
            .messages()
            .next()
            .unwrap()
            .text(),
        "retained"
    );
}

#[test]
fn compiled_schema_and_steps_are_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Schematron>();
    assert_send_sync::<
        DocumentRequest<'static, CompilationStep<Schematron, CompilationError>, CompilationError>,
    >();
    assert_send_sync::<CompilationStep<Schematron, CompilationError>>();
}

struct RetainedNavigator<N = Document> {
    document: Arc<N>,
    drops: Arc<atomic::AtomicUsize>,
}

impl<N> Drop for RetainedNavigator<N> {
    fn drop(&mut self) {
        self.drops.fetch_add(1, atomic::Ordering::SeqCst);
    }
}

impl<N: Navigator> RetainedNavigator<N> {
    fn adapt(self) -> SourceDocument<Self> {
        SourceDocument::new(self).unwrap()
    }
}

use crate::legacy_dom::node_provider;
use exemel::dom::SourceDocument;
use node_provider::{provider_links, provider_metadata, provider_reads, provider_values};

impl<N: Navigator> NodeProvider for RetainedNavigator<N> {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(self.document.as_ref(), visitor);
    }
    provider_metadata!(self => self.document.as_ref());
    provider_reads!(self => self.document.as_ref());
}

#[test]
fn custom_owned_sources_are_retained_for_fragments_not_copied_during_compilation() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let drops = Arc::new(AtomicUsize::new(0));
    let main = RetainedNavigator {
        document: Arc::new(ReadOnlyDocument::parse(StringEventReader::from_str(r#"<schema><let name="main"><entry>main</entry></let><include href="rules.sch"/></schema>"#)).unwrap()),
        drops: Arc::clone(&drops),
    }.adapt();
    let compiled = compile_document(main, |_| {
        Ok(Some(
            RetainedNavigator {
                document: Arc::new(ReadOnlyDocument::parse(StringEventReader::from_str(
                    r#"<schema><let name="included"><entry>included</entry></let>
                <pattern><rule context="item"><assert test="false()">
                <value-of select="$main/entry"/> <value-of select="$included/entry"/>
                </assert></rule></pattern></schema>"#,
                ))?),
                drops: Arc::clone(&drops),
            }
            .adapt(),
        ))
    })
    .unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let report = compiled
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().next().unwrap().text(), "main included");
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(compiled);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn compilation_releases_main_and_referenced_sources_without_element_content_fragments() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let main = Arc::new(ReadOnlyDocument::parse(StringEventReader::from_str(INCLUDED)).unwrap());
    let included = Arc::new(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<schema><let name="required" value="'id'"/>
            <pattern><rule context="item"><assert test="@id">id required</assert></rule></pattern>
            </schema>"#,
        ))
        .unwrap(),
    );
    let weak_main = Arc::downgrade(&main);
    let weak_included = Arc::downgrade(&included);
    let drops = Arc::new(AtomicUsize::new(0));
    let compiled = compile_document(
        RetainedNavigator {
            document: Arc::clone(&main),
            drops: Arc::clone(&drops),
        }
        .adapt(),
        |_| {
            Ok(Some(
                RetainedNavigator {
                    document: Arc::clone(&included),
                    drops: Arc::clone(&drops),
                }
                .adapt(),
            ))
        },
    )
    .unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    drop(main);
    drop(included);
    assert!(weak_main.upgrade().is_none());
    assert!(weak_included.upgrade().is_none());
    let report = compiled
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert_eq!(report.messages().next().unwrap().text(), "id required");
}

#[cfg(feature = "readonly-dom")]
#[test]
fn filtered_readonly_fragment_retains_observable_nodes_after_caller_references_drop() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let xml = String::from(
        r#"<schema><let name="data">
        <data><!--retained comment--><?retained retained-pi?><entry>payload</entry></data>
        </let><pattern><rule context="item">
        <assert test="count($data/data/comment()) = 1">comment missing</assert>
        <assert test="$data/data/comment() = 'retained comment'">comment changed</assert>
        <assert test="count($data/data/processing-instruction('retained')) = 1">PI missing</assert>
        <assert test="$data/data/processing-instruction('retained') = 'retained-pi'">PI changed</assert>
        <assert test="$data/data/entry = 'payload'">element content missing</assert>
        </rule></pattern></schema>"#,
    );
    let source = Arc::new(
        {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::SCHEMATRON),
            );
            ReadOnlyDocument::parse_with_options(
                StringEventReader::from_str_with_options(
                    &xml,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap(),
    );
    let weak_source = Arc::downgrade(&source);
    let drops = Arc::new(AtomicUsize::new(0));
    let compiled = complete(
        Schematron::compile(
            RetainedNavigator {
                document: Arc::clone(&source),
                drops: Arc::clone(&drops),
            }
            .adapt(),
        )
        .unwrap(),
    );
    drop(source);
    drop(xml);
    assert!(weak_source.upgrade().is_some());
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    let report = compiled
        .collect_validation(
            &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap(),
        )
        .unwrap();
    assert!(report.is_valid(), "{report:?}");
    drop(compiled);
    assert!(weak_source.upgrade().is_none());
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn encoding_is_parsed_by_document_before_compilation() {
    let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>{SCHEMA}");
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    let mut parser = ByteParser::new().unwrap();
    assert!(parser.push(bytes).unwrap().next_item().is_none());
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(document) = completion.next_item().unwrap().unwrap() else {
        panic!("unexpected resource request");
    };
    assert!(completion.next_item().is_none());
    let compiled = complete(Schematron::compile(document).unwrap());
    assert_eq!(
        compiled
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap()
            )
            .unwrap()
            .messages()
            .next()
            .unwrap()
            .text(),
        "café needs id"
    );
}

#[cfg(feature = "std")]
#[test]
fn reader_and_file_parsing_belong_to_document() {
    let document = Document::parse(IoEventReader::from_reader(SCHEMA.as_bytes())).unwrap();
    let compiled = complete(Schematron::compile(document).unwrap());
    assert_eq!(
        compiled
            .collect_validation(
                &ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap()
            )
            .unwrap()
            .messages()
            .next()
            .unwrap()
            .text(),
        "café needs id"
    );
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schematron/data/constructor_schema.sch");
    complete(
        Schematron::compile(
            IoEventReader::from_file(&path)
                .and_then(ReadOnlyDocument::parse)
                .unwrap(),
        )
        .unwrap(),
    );
    IoEventReader::from_file(path.with_extension("missing"))
        .and_then(ReadOnlyDocument::parse)
        .unwrap_err();
}

#[test]
fn document_size_early_rejects_when_text_lower_bound_exceeds_remaining_budget() {
    let source = "<schema><title>01234567890123456789</title></schema>";
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
    let error = Schematron::compile_with_options(
        doc,
        &SchematronOptions::new().with_max_main_document_serialized_bytes(20),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::MainDocumentSerializedBytes,
                limit: 20,
                ..
            }
        ),
        "{error}"
    );
}

use crate::schematron_collected::CollectValidation;
