#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]
use crate::xslt_collected::CollectTransform as _;
use crate::xslt_collected::memory;
use core::fmt::Write as _;
use std::mem;
use std::task::Poll;
use std::task::Waker;

use std::sync::Mutex;

use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::Navigator;
use exemel::dom::NodeRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Value};
use exemel::xslt::{
    ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
};
use exemel::{Error, Position};
use std::future;
use std::iter::FusedIterator;
use std::task;

fn compile(body: &str) -> Stylesheet {
    super::support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:h="urn:host" exclude-result-prefixes="h">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             {body}
           </xsl:stylesheet>"#
    ))
    .unwrap()
}

#[derive(Default)]
struct Host(Mutex<Vec<String>>);

impl ExtensionFunctions for Host {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        &[ExtensionFunction {
            namespace: "urn:host",
            local: "trace",
            arity: Arity::Exactly(1),
            id: 0,
        }]
    }

    fn call(
        &self,
        _: usize,
        args: &[Value],
        _: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        let Value::Str(value) = &args[0] else {
            panic!("expected a trace string")
        };
        self.0.lock().unwrap().push(value.clone());
        Ok(Some(args[0].clone()))
    }
}

#[test]
fn nested_dynamic_requests_preserve_completed_host_calls() {
    let sheet = compile(
        r#"<xsl:template match="/">
        <out><xsl:value-of select="concat(h:trace('before:'), string(document(document(/r/@href)/refs/uri)/data), h:trace(':after'))"/></out>
    </xsl:template>"#,
    );
    let host = Host::default();
    let options = TransformationOptions::new().with_functions(&host);
    let doc = Document::parse(StringEventReader::from_str("<r href='first.xml'/>")).unwrap();
    let locations = Mutex::new(Vec::new());
    let result = sheet
        .collect_transform_with_documents(&doc, &options, &|location| {
            assert_eq!(*host.0.lock().unwrap(), ["before:"]);
            locations.lock().unwrap().push(location.to_owned());
            Some(match location {
                "first.xml" => "<refs><uri>second.xml</uri></refs>".to_owned(),
                "second.xml" => "<data>payload</data>".to_owned(),
                _ => panic!("unexpected request"),
            })
        })
        .unwrap();
    assert_eq!(*locations.lock().unwrap(), ["first.xml", "second.xml"]);
    assert_eq!(result.output(), "<out>before:payload:after</out>");
    assert_eq!(*host.0.lock().unwrap(), ["before:", ":after"]);
}

#[test]
fn mixed_primary_and_secondary_descendant_lookups_never_duplicate_indexed_nodes() {
    let sheet = compile(
        r#"<xsl:template match="/"><out>
          <xsl:variable name="roots" select="/ | document('other.xml')"/>
          <xsl:for-each select="$roots/descendant::item">
            <xsl:value-of select="@id"/><xsl:text>|</xsl:text>
          </xsl:for-each>
        </out></xsl:template>"#,
    );
    let document =
        Document::parse(StringEventReader::from_str("<r><item id='source'/></r>")).unwrap();
    let requests = Mutex::new(Vec::new());
    let result = sheet
        .collect_transform_with_documents(&document, &TransformationOptions::new(), &|location| {
            requests.lock().unwrap().push(location.to_owned());
            Some("<r><item id='secondary'/></r>".to_owned())
        })
        .unwrap();
    assert_eq!(result.output(), "<out>source|secondary|</out>");
    assert_eq!(*requests.lock().unwrap(), ["other.xml"]);
}

#[test]
fn empty_document_base_node_sets_never_request_the_resource() {
    let sheet = compile(
        r#"<xsl:template match="/"><out>
          <xsl:value-of select="count(document('unused.xml', /r/missing))"/>
        </out></xsl:template>"#,
    );
    let document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let result = sheet
        .collect_transform_with_documents(&document, &TransformationOptions::new(), &|location| {
            panic!("an empty base node-set must not load {location}")
        })
        .unwrap();
    assert_eq!(result.output(), "<out>0</out>");
}

#[test]
fn missing_documents_are_cached_without_repeating_requests() {
    let sheet = compile(
        r#"<xsl:template match="/"><out>
        <xsl:value-of select="count(document('missing'))"/>
        <xsl:value-of select="count(document('missing'))"/>
    </out></xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let requests = Mutex::new(Vec::new());
    let result = sheet
        .collect_transform_with_documents(&doc, &TransformationOptions::new(), &|location| {
            requests.lock().unwrap().push(location.to_owned());
            None
        })
        .unwrap();
    assert_eq!(*requests.lock().unwrap(), ["missing"]);
    assert_eq!(result.output(), "<out>00</out>");
}

#[test]
fn globals_and_avts_suspend_without_repeating_messages_or_output() {
    let sheet = compile(
        r#"<xsl:variable name="g" select="document('global')/d"/>
        <xsl:template match="/">
          <xsl:message>before</xsl:message>
          <out name="{concat(h:trace('attribute:'), string(document('attribute')/d))}">
            <xsl:value-of select="$g"/>
            <xsl:value-of select="document('body')/d"/>
          </out>
          <xsl:message>after</xsl:message>
        </xsl:template>"#,
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let host = Host::default();
    let options = TransformationOptions::new().with_functions(&host);
    let mut transform = sheet.transform_with_options(&source, options, memory());
    let mut locations = Vec::new();
    let mut messages = Vec::new();
    let mut output = Vec::new();
    loop {
        match transform.next().transpose().unwrap() {
            Some(TransformationItem::Message(message)) => messages.push(message),
            Some(TransformationItem::Document(request)) => {
                let location = request.location().to_owned();
                locations.push(location.clone());
                request
                    .provide(
                        Document::parse(StringEventReader::from_str(
                            &(format!("<d>{location}</d>")),
                        ))
                        .unwrap(),
                    )
                    .unwrap();
            }
            Some(TransformationItem::Output(mut chunk)) => {
                assert!(!chunk.is_empty());
                assert!(chunk.len() <= 4096);
                chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            None => break,
        }
    }
    assert_eq!(locations, ["global", "attribute", "body"]);
    assert_eq!(
        output,
        b"<out name=\"attribute:attribute\">globalbody</out>"
    );
    assert_eq!(messages, ["before", "after"]);
    assert_eq!(*host.0.lock().unwrap(), ["attribute:"]);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn supplied_read_only_documents_preserve_identity_and_strip_space() {
    let sheet = compile(
        r#"<xsl:strip-space elements="*"/>
        <xsl:template match="/"><out>
          <xsl:value-of select="count(document('doc') | document('doc'))"/>
          <xsl:value-of select="count(document('doc')/r/node())"/>
        </out></xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut transform = sheet.transform(&doc, memory());
    let mut output = Vec::new();
    let mut requests = 0;
    loop {
        match transform.next().transpose().unwrap() {
            Some(TransformationItem::Message(_)) => {}
            Some(TransformationItem::Document(request)) => {
                requests += 1;
                assert_eq!(request.location(), "doc");
                request
                    .provide(
                        ReadOnlyDocument::parse(StringEventReader::from_str("<r> <a/> </r>"))
                            .unwrap(),
                    )
                    .unwrap();
            }
            Some(TransformationItem::Output(mut chunk)) => {
                chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            None => break,
        }
    }
    assert_eq!(requests, 1);
    assert_eq!(output, b"<out>11</out>");
}

#[test]
fn short_circuiting_does_not_request_unreached_documents() {
    let sheet = compile(
        r#"<xsl:template match="/"><out>
        <xsl:value-of select="true() or document('unused')"/>
    </out></xsl:template>"#,
    );
    let options = TransformationOptions::new().with_max_secondary_documents(0);
    assert_eq!(
        sheet
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &options
            )
            .unwrap()
            .into_output(),
        "<out>true</out>"
    );
}

#[test]
fn loading_failure_preserves_the_original_error() {
    let sheet = compile(
        r#"<xsl:template match="/"><xsl:value-of select="document('bad')"/></xsl:template>"#,
    );
    let position = Position::new(17, 3, 5);
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for original in [
        Error::invalid_encoding(position).with_context("caller loading failed"),
        Error::malformed_tag(position),
    ] {
        let mut transform = sheet.transform(&doc, memory());
        loop {
            match transform.next().transpose().unwrap() {
                Some(TransformationItem::Document(request)) => {
                    assert_eq!(request.location(), "bad");
                    let expected = original.clone();
                    assert_eq!(request.fail(original).unwrap_err(), expected);
                    break;
                }
                Some(TransformationItem::Output(_) | TransformationItem::Message(_)) => {}
                None => panic!("missing request"),
            }
        }
    }
}

#[test]
fn loading_failure_is_yielded_once_and_then_the_iterator_is_fused() {
    let sheet = compile(
        r#"<xsl:template match="/"><xsl:value-of select="document('bad')"/></xsl:template>"#,
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let position = Position::new(17, 3, 5);
    for original in [
        Error::invalid_encoding(position).with_context("caller loading failed"),
        Error::malformed_tag(position),
    ] {
        let expected = original.clone();
        let mut transform = sheet.transform(&source, memory());
        let error = loop {
            match transform.next().transpose().unwrap() {
                Some(TransformationItem::Document(request)) => {
                    let location = request.location().to_owned();
                    let error = request.fail(original).unwrap_err();
                    assert_eq!(location, "bad");
                    break error;
                }
                Some(TransformationItem::Output(_) | TransformationItem::Message(_)) => {}
                None => panic!("missing request"),
            }
        };
        assert_eq!(error, expected);
        assert_eq!(transform.next().transpose().unwrap_err(), expected);
        for _ in 0..3 {
            assert_eq!(transform.next(), None);
        }
    }
}

#[test]
fn dropping_an_owned_request_abandons_instead_of_replaying() {
    let sheet = compile(
        r#"<xsl:template match="/"><xsl:value-of select="document('doc')"/></xsl:template>"#,
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut transform = sheet.transform(&source, memory());
    loop {
        match transform.next().transpose().unwrap() {
            Some(TransformationItem::Output(_) | TransformationItem::Message(_)) => {}
            Some(TransformationItem::Document(request)) => {
                drop(request);
                break;
            }
            None => panic!("missing request"),
        }
    }
    let error = transform.next().transpose().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Cancelled);
    assert!(error.to_string().contains("abandoned"));
    assert!(error.to_string().contains("doc"));
    assert_eq!(transform.next(), None);
}

#[test]
fn resuming_with_a_live_request_fails_once_and_rejects_every_late_answer() {
    fn fused<T: FusedIterator>(_: &T) {}

    let sheet = compile(
        r#"<xsl:template match="/"><xsl:value-of select="concat(h:trace('before'), string(document('pending')/d), h:trace('after'))"/></xsl:template>"#,
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for answer in 0..3 {
        let host = Host::default();
        let options = TransformationOptions::new().with_functions(&host);
        let mut transform = sheet.transform_with_options(&source, options, memory());
        fused(&transform);
        let Some(Ok(TransformationItem::Document(request))) = transform.next() else {
            panic!("expected document request");
        };
        assert_eq!(request.location(), "pending");
        assert_eq!(*host.0.lock().unwrap(), ["before"]);
        let error = transform.next().unwrap().unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert!(error.to_string().contains("unanswered"));
        assert!(error.to_string().contains("pending"));
        let late = match answer {
            0 => request
                .provide(Document::parse(StringEventReader::from_str("<d>too late</d>")).unwrap()),
            1 => request.unavailable(),
            _ => request.fail(Error::invalid_encoding(Position::new(17, 3, 5))),
        };
        let error = late.unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert!(error.to_string().contains("cancelled"));
        assert!(error.to_string().contains("pending"));
        for _ in 0..3 {
            assert_eq!(transform.next(), None);
        }
        assert_eq!(*host.0.lock().unwrap(), ["before"]);
    }
}

#[test]
fn requests_can_outlive_borrowed_inputs_but_cannot_answer_a_dropped_iterator() {
    for answer in 0..3 {
        let request = {
            let sheet = compile(
                r#"<xsl:template match="/"><xsl:value-of select="document('late')/d"/></xsl:template>"#,
            );
            let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
            let pool = bytesbuf::mem::GlobalPool::new();
            let mut transform = sheet.transform(&source, &pool);
            let Some(Ok(TransformationItem::Document(request))) = transform.next() else {
                panic!("expected document request");
            };
            request
        };
        assert_eq!(request.location(), "late");
        let late = match answer {
            0 => request
                .provide(Document::parse(StringEventReader::from_str("<d>too late</d>")).unwrap()),
            1 => request.unavailable(),
            _ => request.fail(Error::malformed_tag(Position::START)),
        };
        let error = late.unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert!(error.to_string().contains("cancelled"));
        assert!(error.to_string().contains("late"));
    }
}

#[test]
fn dynamic_requests_reject_locations_with_control_characters() {
    let sheet = compile(
        r#"<xsl:template match="/"><xsl:value-of select="document(/r/@href)/d"/></xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str(
        "<r href='first&#10;X-Injected: 1'/>",
    ))
    .unwrap();
    let error = sheet
        .collect_transform_with_documents(&doc, &TransformationOptions::new(), &|location| {
            panic!("unexpected request for {location:?}")
        })
        .unwrap_err();
    assert!(error.context().unwrap().contains("control characters"));
}

#[test]
fn dynamic_requests_obey_count_and_tree_byte_limits() {
    let sheet = compile(
        r#"<xsl:template match="/">
        <xsl:value-of select="document(/r/@href)/d"/>
        <xsl:value-of select="document('second')/d"/>
    </xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str("<r href='first'/>")).unwrap();
    let options = TransformationOptions::new().with_max_secondary_documents(1);
    let error = sheet
        .collect_transform_with_documents(&doc, &options, &|location| {
            assert_eq!(location, "first");
            Some("<d>one</d>".to_owned())
        })
        .unwrap_err();
    assert!(error.to_string().contains("secondary document count limit"));

    let options = TransformationOptions::new().with_max_secondary_tree_bytes(1);
    let error = sheet
        .collect_transform_with_documents(&doc, &options, &|location| {
            assert_eq!(location, "first");
            Some("<d>oversized</d>".to_owned())
        })
        .unwrap_err();
    assert!(error.to_string().contains("secondary document byte limit"));
}

#[test]
fn fragment_and_sort_requests_retain_each_source_focus() {
    let sheet = compile(
        r#"<xsl:template match="/">
        <xsl:variable name="fragment"><piece><xsl:value-of select="document('fragment')/d"/></piece></xsl:variable>
        <out><xsl:copy-of select="$fragment"/>
          <xsl:for-each select="/r/item">
            <xsl:sort select="document(concat(@id, '.xml'))/d"/>
            <xsl:value-of select="@id"/>
          </xsl:for-each>
        </out>
    </xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str(
        "<r><item id='b'/><item id='a'/></r>",
    ))
    .unwrap();
    let locations = Mutex::new(Vec::new());
    let result = sheet
        .collect_transform_with_documents(&doc, &TransformationOptions::new(), &|location| {
            let value = match location {
                "fragment" => "fragment",
                "a.xml" => "1",
                "b.xml" => "2",
                _ => panic!("unexpected document {location}"),
            };
            locations.lock().unwrap().push(location.to_owned());
            Some(format!("<d>{value}</d>"))
        })
        .unwrap();
    assert_eq!(*locations.lock().unwrap(), ["fragment", "b.xml", "a.xml"]);
    assert_eq!(result.output(), "<out><piece>fragment</piece>ab</out>");
}

#[test]
fn batched_sort_keys_keep_row_order_focus_and_failures_across_awaits() {
    async fn run(host: &Host, fail: bool) -> exemel::Result<String> {
        let sheet = compile(
            r#"<xsl:template match="/"><out><xsl:for-each select="/r/item">
              <xsl:sort select="concat(substring(h:trace(concat('k1:',@id,':',position(),':',last())),1,0),document(concat(@id,'.xml'))/d)"/>
              <xsl:sort select="h:trace(concat('k2:',@id,':',position(),':',last()))"/>
              <xsl:value-of select="@id"/>
            </xsl:for-each></out></xsl:template>"#,
        );
        let document = Document::parse(StringEventReader::from_str(
            "<r><item id='b'/><item id='a'/></r>",
        ))?;
        let options = TransformationOptions::new().with_functions(host);
        let mut output = Vec::new();
        let mut requests = 0;
        for item in sheet.transform_with_options(&document, options, memory()) {
            match item? {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                TransformationItem::Document(request) => {
                    requests += 1;
                    assert_eq!(
                        request.location(),
                        if requests == 1 { "b.xml" } else { "a.xml" }
                    );
                    let mut suspended = false;
                    future::poll_fn(|_| {
                        if mem::replace(&mut suspended, true) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    if fail && requests == 2 {
                        return Err(request
                            .fail(
                                Error::resource_limit(Position::START)
                                    .with_context("sort secondary input failed"),
                            )
                            .unwrap_err());
                    }
                    request.provide(Document::parse(StringEventReader::from_str(
                        if requests == 1 {
                            "<d>2</d>"
                        } else {
                            "<d>1</d>"
                        },
                    ))?)?;
                }
                TransformationItem::Message(_) => panic!("unexpected message"),
            }
        }
        assert_eq!(requests, 2);
        Ok(String::from_utf8(output).unwrap())
    }

    use exemel::stream::adapters::StringEventReader;

    for fail in [false, true] {
        let host = Host::default();
        let mut future = Box::pin(run(&host, fail));
        let mut context = task::Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(*host.0.lock().unwrap(), ["k1:b:1:2"]);
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(
            *host.0.lock().unwrap(),
            ["k1:b:1:2", "k2:b:1:2", "k1:a:2:2"]
        );
        let Poll::Ready(result) = future.as_mut().poll(&mut context) else {
            panic!("both requests completed");
        };
        if fail {
            assert_eq!(
                result.unwrap_err().context(),
                Some("sort secondary input failed")
            );
            assert_eq!(
                *host.0.lock().unwrap(),
                ["k1:b:1:2", "k2:b:1:2", "k1:a:2:2"]
            );
        } else {
            assert_eq!(result.unwrap(), "<out>ab</out>");
            assert_eq!(
                *host.0.lock().unwrap(),
                ["k1:b:1:2", "k2:b:1:2", "k1:a:2:2", "k2:a:2:2"]
            );
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "the suspended sort and its complete trace oracle share one test lifecycle"
)]
fn second_sort_batch_suspends_and_fails_without_replaying_or_skipping_keys() {
    const ROWS: usize = 521;

    fn trace_prefix(last_row: usize) -> Vec<String> {
        (0..=last_row)
            .flat_map(|id| (1..=8).map(move |key| format!("k{key}:{id}:{}:{ROWS}", id + 1)))
            .collect()
    }

    async fn run(host: &Host, fail: bool) -> exemel::Result<String> {
        use exemel::stream::adapters::StringEventReader;

        let mut sorts = String::new();
        for key in 1..=8 {
            let value = if key == 8 {
                "if (@id = 512 or @id = 514) then document(concat(@id, '.xml'))/d else @rank"
            } else {
                "'0'"
            };
            write!(
                sorts,
                r#"<xsl:sort data-type="number" select="concat(substring(h:trace(concat('k{key}:', @id, ':', position(), ':', last())), 1, 0), {value})"/>"#
            )
            .unwrap();
        }
        let sheet = compile(&format!(
            r#"<xsl:template match="/"><out><xsl:for-each select="/r/item">
            {sorts}<xsl:value-of select="@id"/><xsl:text>,</xsl:text>
            </xsl:for-each></out></xsl:template>"#
        ));
        let mut items = String::new();
        for id in 0..ROWS {
            write!(items, r#"<item id="{id}" rank="{}"/>"#, (id * 37) % 23).unwrap();
        }
        let document = Document::parse(StringEventReader::from_str(&format!("<r>{items}</r>")))?;
        let options = TransformationOptions::new().with_functions(host);
        let mut output = Vec::new();
        let mut requests = 0;
        for item in sheet.transform_with_options(&document, options, memory()) {
            match item? {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                TransformationItem::Document(request) => {
                    let id = match requests {
                        0 => 512,
                        1 => 514,
                        _ => panic!("unexpected sort request"),
                    };
                    requests += 1;
                    assert_eq!(request.location(), format!("{id}.xml"));
                    assert_eq!(*host.0.lock().unwrap(), trace_prefix(id));
                    let mut suspended = false;
                    future::poll_fn(|_| {
                        if mem::replace(&mut suspended, true) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    if fail && requests == 2 {
                        let error = Error::resource_limit(Position::START)
                            .with_context("second sort batch input failed");
                        assert_eq!(request.fail(error.clone()).unwrap_err(), error);
                    } else {
                        request.provide(Document::parse(StringEventReader::from_str(
                            &format!("<d>{}</d>", (id * 37) % 23),
                        ))?)?;
                    }
                }
                TransformationItem::Message(_) => panic!("unexpected sort message"),
            }
        }
        assert_eq!(requests, 2);
        Ok(String::from_utf8(output).unwrap())
    }

    for fail in [false, true] {
        let host = Host::default();
        let mut future = Box::pin(run(&host, fail));
        let mut context = task::Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(*host.0.lock().unwrap(), trace_prefix(512));
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(*host.0.lock().unwrap(), trace_prefix(514));
        let Poll::Ready(result) = future.as_mut().poll(&mut context) else {
            panic!("both second-batch requests were answered");
        };
        if fail {
            assert_eq!(
                result.unwrap_err(),
                Error::resource_limit(Position::START)
                    .with_context("second sort batch input failed")
            );
            assert_eq!(*host.0.lock().unwrap(), trace_prefix(514));
        } else {
            let mut ids: Vec<_> = (0..ROWS).collect();
            ids.sort_by_key(|id| (id * 37) % 23);
            let mut expected = String::new();
            for id in &ids {
                write!(expected, "{id},").unwrap();
            }
            assert_eq!(result.unwrap(), format!("<out>{expected}</out>"));
            assert_eq!(*host.0.lock().unwrap(), trace_prefix(ROWS - 1));
        }
    }
}

#[test]
fn owned_request_suspends_across_await_without_replaying_host_calls() {
    async fn run() -> exemel::Result<String> {
        let sheet = compile(
            r#"<xsl:template match="/"><out><xsl:value-of select="concat(h:trace('before:'), string(document('async')/d), string(document('async')/d), h:trace(':after'))"/></out></xsl:template>"#,
        );
        let doc = Document::parse(StringEventReader::from_str("<r/>"))?;
        let host = Host::default();
        let options = TransformationOptions::new().with_functions(&host);
        let mut output = Vec::new();
        let mut requests = 0;
        for item in sheet.transform_with_options(&doc, options, memory()) {
            match item? {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                TransformationItem::Message(_) => {}
                TransformationItem::Document(request) => {
                    requests += 1;
                    assert_eq!(request.location(), "async");
                    assert_eq!(*host.0.lock().unwrap(), ["before:"]);
                    let mut suspended = false;
                    let doc = future::poll_fn(|_| {
                        assert_eq!(*host.0.lock().unwrap(), ["before:"]);
                        if mem::replace(&mut suspended, true) {
                            Poll::Ready(Document::parse(StringEventReader::from_str(
                                "<d>loaded</d>",
                            )))
                        } else {
                            Poll::Pending
                        }
                    })
                    .await?;
                    request.provide(doc)?;
                }
            }
        }
        assert_eq!(requests, 1);
        assert_eq!(*host.0.lock().unwrap(), ["before:", ":after"]);
        Ok(String::from_utf8(output).unwrap())
    }
    let mut future = Box::pin(run());
    assert!(
        future
            .as_mut()
            .poll(&mut task::Context::from_waker(task::Waker::noop()))
            .is_pending()
    );
    let result = future
        .as_mut()
        .poll(&mut task::Context::from_waker(Waker::noop()));
    assert!(
        matches!(result, task::Poll::Ready(Ok(ref output)) if output == "<out>before:loadedloaded:after</out>")
    );
}

#[test]
fn owned_requests_and_output_chunks_compose_with_suspended_sinks() {
    async fn run() -> exemel::Result<Vec<u8>> {
        let sheet = compile(
            r#"<xsl:template match="/"><out><xsl:value-of select="document('async')/d"/></out></xsl:template>"#,
        );
        let source = Document::parse(StringEventReader::from_str("<r/>"))?;
        let mut output = Vec::new();
        for item in sheet.transform(&source, memory()) {
            match item? {
                TransformationItem::Message(_) => {}
                TransformationItem::Document(request) => {
                    request.provide(Document::parse(StringEventReader::from_str(
                        "<d>loaded</d>",
                    ))?)?;
                }

                TransformationItem::Output(mut chunk) => {
                    let mut suspended = false;
                    future::poll_fn(|_| {
                        if !mem::replace(&mut suspended, true) {
                            return Poll::Pending;
                        }
                        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                        Poll::Ready(())
                    })
                    .await;
                }
            }
        }
        Ok(output)
    }
    let mut future = Box::pin(run());
    let mut suspensions = 0;
    let result = loop {
        let result = future
            .as_mut()
            .poll(&mut task::Context::from_waker(Waker::noop()));
        if result.is_ready() {
            break result;
        }
        suspensions += 1;
        assert!(suspensions < 10);
    };
    assert!(suspensions > 0);
    assert!(matches!(result, task::Poll::Ready(Ok(ref output)) if output == b"<out>loaded</out>"));
}

#[test]
fn byte_limits_charge_empty_nodes_and_accept_the_exact_boundary() {
    let sheet = compile(
        r#"<xsl:template match="/"><out>
        <xsl:value-of select="count(document('doc')/r/comment())"/>
    </out></xsl:template>"#,
    );
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (xml, limit, succeeds) in [
        ("<r/>", 42, false),
        ("<r/>", 43, true),
        ("<r><!----></r>", 43, false),
        ("<r><!----></r>", 44, true),
    ] {
        let options = TransformationOptions::new().with_max_secondary_tree_bytes(limit);
        let requests = Mutex::new(Vec::new());
        let result = sheet.collect_transform_with_documents(&doc, &options, &|location| {
            requests.lock().unwrap().push(location.to_owned());
            Some(xml.to_owned())
        });
        assert_eq!(*requests.lock().unwrap(), ["doc"]);
        if succeeds {
            assert_eq!(
                result.unwrap().into_output(),
                if xml == "<r/>" {
                    "<out>0</out>"
                } else {
                    "<out>1</out>"
                }
            );
        } else {
            let error = result.unwrap_err();
            assert!(
                error.to_string().contains("secondary document byte limit"),
                "{error}"
            );
        }
    }
}
