use super::*;
use crate::dom::{NodeAccessError, NodeStorage};
use core::cmp::Ordering;
use core::future;
use core::result;
use core::task;

fn fixture() -> (Stylesheet, Document) {
    (
        crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap(),
        Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap(),
    )
}

#[test]
fn streamed_text_partitions_preserve_output_and_work_across_bracket_boundaries() {
    let (_, source) = fixture();
    for cdata in [false, true] {
        let declaration = if cdata {
            " cdata-section-elements='out'"
        } else {
            ""
        };
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"{declaration}/><xsl:template match="/"/></xsl:stylesheet>"#
        )).unwrap();
        for value in [
            "]".into(),
            "]]".into(),
            "é]".into(),
            format!("{}]]>{}", "a".repeat(510), "é".repeat(5)),
            format!("{}]>{}", "a".repeat(511), "b".repeat(4)),
            format!("{}😀]>{}", "a".repeat(510), "b".repeat(4)),
            format!("{}😀{}", "a".repeat(511), "]".repeat(4)),
        ] {
            let mut runs = Vec::new();
            for framed in [false, true] {
                let charges = LockCell::new(Vec::new());
                let meter = |units| {
                    charges.borrow_mut().push(units);
                    Ok(())
                };
                let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
                tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
                tx.out.start_element("out");
                if framed {
                    let mut frames = ContentFrames::new(Vars::new());
                    frames.push_text(&mut tx, value.clone(), true).unwrap();
                    let mut completed = false;
                    for _ in 0..8 {
                        if !ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
                            completed = true;
                            break;
                        }
                    }
                    assert!(completed);
                } else {
                    let active = tx.out.begin_stream_text(&value, true).unwrap();
                    tx.out.stream_text_part(&value, true, active);
                    tx.out.end_stream_text(active);
                }
                tx.out.end_element("out");
                let output = tx.out.finish_checked().unwrap();
                let parsed = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    &output,
                ))
                .unwrap();
                assert_eq!(parsed.document_element().unwrap().as_node().string_value(), value);
                runs.push((output, charges.borrow_mut().clone()));
            }
            assert_eq!(runs[0], runs[1], "cdata={cdata}, value={value:?}");
        }
    }
}

fn answer<F: Future>(future: F, exchange: &SharedExchange, document: &OwnedNavigator) -> F::Output {
    let mut future = Box::pin(future);
    let mut context = task::Context::from_waker(task::Waker::noop());
    loop {
        match future.as_mut().poll(&mut context) {
            task::Poll::Ready(result) => return result,
            task::Poll::Pending => {
                // #[gamma::skip(cond.always_true, cond.negate, tag = "timeout", reason = "Recorded Dec12 targets 33c4d021dc88 and bcc016ca7139: treating document requests as output prevents answering them and polling never progresses.")]
                if record_item(exchange) {
                    continue;
                }
                assert!(exchange.borrow_mut().location.take().is_some());
                exchange.borrow_mut().answer = Some(Ok(Some(Arc::clone(document))));
            }
        }
    }
}

#[test]
fn dec12_answer_drains_output_before_answering_document_requests() {
    let (sheet, source) = fixture();
    let tx = new_tx(&sheet, &source, &BTreeMap::new());
    let exchange = Arc::clone(&tx.documents);
    let loaded = parsed("<loaded/>");
    let mut first = true;
    let future = future::poll_fn(|_| {
        if first {
            first = false;
            exchange.borrow_mut().output =
                Some(crate::xslt::TransformationItem::Message("observed".into()));
            task::Poll::Pending
        } else {
            assert!(exchange.borrow_mut().output.is_none());
            assert!(exchange.borrow_mut().answer.is_none());
            task::Poll::Ready(42)
        }
    });
    assert_eq!(answer(future, &exchange, &loaded), 42);
    assert!(messages(&tx).iter().any(|message| message == "observed"));
}

fn parsed(xml: &str) -> OwnedNavigator {
    Arc::new(Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap())
}

#[test]
fn prepared_name_dispatch_does_not_charge_an_unused_match_set() {
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">ok</xsl:template><xsl:template match="x">unused</xsl:template></xsl:stylesheet>"#
    )).unwrap();
    let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
        "<r><x/><x/><x/><x/></r>",
    ))
    .unwrap();
    let charges = LockCell::new(Vec::new());
    let meter = |units| {
        charges.borrow_mut().push(units);
        Ok(())
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    let exchange = SharedExchange::default();
    let mut tx = resolve(
        sheet.prepare_transform(
            Workspace::Owned(source),
            &options,
            BTreeMap::new(),
            Arc::clone(&exchange),
        ),
        &exchange,
        &|_| panic!("no document requests"),
    )
    .unwrap();
    assert_eq!(*charges.borrow_mut(), [1, 1, 1]);
    let root = tx.workspace.root_handle();
    ready!(
        tx,
        tx.apply_templates_to(root, None, None, &mut Vars::new())
    )
    .unwrap();
    assert_eq!(tx.out.finish_checked().unwrap(), "ok");
}

#[test]
fn secondary_document_work_and_prefixed_names_have_exact_boundaries() {
    const BYTES: usize = 67;
    let (sheet, source) = fixture();
    let document = parsed("<p:r xmlns:p='urn:p' p:a='v'/>");
    for limit in [BYTES - 1, BYTES, BYTES + 1] {
        let charges = LockCell::new(Vec::new());
        let meter = |units| {
            charges.borrow_mut().push(units);
            Ok(())
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.base_ctx = None;
        tx.work_meter = Some(&meter);
        tx.secondary_limits.1 = limit;
        let exchange = Arc::clone(&tx.documents);
        let result = answer(
            tx.fold_uri_with_base("external.xml".into(), None, false),
            &exchange,
            &document,
        );
        if limit < BYTES {
            let error = result.unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert_eq!(
                error.context(),
                Some("XSLT secondary document byte limit exceeded")
            );
            assert_eq!(tx.secondary_usage, (1, 0));
        } else {
            let root = result.unwrap().unwrap();
            assert_eq!(tx.secondary_usage, (1, BYTES));
            assert_eq!(*charges.borrow_mut(), [1, 1, 1, BYTES as u64]);
            let element = NodeRef::new(tx.source(), root)
                .child_elements()
                .next()
                .unwrap();
            assert_eq!(element.namespace_uri(), Some("urn:p"));
            let attribute = element.attributes().next().unwrap();
            assert_eq!(attribute.namespace_uri(), Some("urn:p"));
            assert_eq!(attribute.value(), "v");
            assert_eq!(
                ready!(
                    tx,
                    tx.fold_uri_with_base("external.xml".into(), None, false)
                )
                .unwrap(),
                Some(root)
            );
            assert_eq!(*charges.borrow_mut(), [1, 1, 1, BYTES as u64]);
        }
    }
    let failure = Error::cancelled(Position::START).with_context("secondary accounting cancelled");
    for fail_at in 1..=4 {
        let calls = U64Cell::new(0);
        let meter = |_units| {
            calls.set(calls.get() + 1);
            if calls.get() == fail_at {
                Err(failure.clone())
            } else {
                Ok(())
            }
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.base_ctx = None;
        tx.work_meter = Some(&meter);
        let exchange = Arc::clone(&tx.documents);
        assert_eq!(
            answer(
                tx.fold_uri_with_base("external.xml".into(), None, false),
                &exchange,
                &document
            )
            .unwrap_err(),
            failure
        );
        assert_eq!(calls.get(), fail_at);
        assert_eq!(tx.secondary_usage.1, 0);
    }
}

#[test]
fn secondary_entity_bytes_and_cumulative_documents_share_the_limit() {
    let (sheet, source) = fixture();
    let empty = parsed("<!DOCTYPE r [<!NOTATION binary SYSTEM 'application/octet-stream'>]><r/>");
    let entity = parsed(
        "<!DOCTYPE r [<!NOTATION binary SYSTEM 'application/octet-stream'><!ENTITY asset SYSTEM 'asset.bin' NDATA binary>]><r/>",
    );
    let usage = |document: &OwnedNavigator| {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.base_ctx = None;
        let exchange = Arc::clone(&tx.documents);
        answer(
            tx.fold_uri_with_base("one.xml".into(), None, false),
            &exchange,
            document,
        )
        .unwrap()
        .unwrap();
        tx.secondary_usage.1
    };
    let ordinary = usage(&empty);
    let bytes = usage(&entity);
    assert_eq!(bytes - ordinary, "asset".len() + "asset.bin".len());
    for limit in [bytes - 1, bytes, 2 * bytes - 1, 2 * bytes] {
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.base_ctx = None;
        tx.secondary_limits.1 = limit;
        let exchange = Arc::clone(&tx.documents);
        for (index, uri) in ["one.xml", "two.xml"].into_iter().enumerate() {
            let result = answer(
                tx.fold_uri_with_base(uri.into(), None, false),
                &exchange,
                &entity,
            );
            if (index + 1) * bytes > limit {
                let error = result.unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    error.context(),
                    Some("XSLT secondary document byte limit exceeded")
                );
                assert_eq!(tx.secondary_usage.1, index * bytes);
                break;
            }
            let root = result.unwrap().unwrap();
            assert_eq!(
                tx.document_entity_uri(NodeRef::new(tx.source(), root), "asset")
                    .as_deref(),
                Some("asset.bin")
            );
            assert_eq!(tx.secondary_usage.1, (index + 1) * bytes);
        }
    }
}

#[test]
fn intrinsic_and_caller_documents_keep_separate_identity_and_uri_bases() {
    let (_, source) = fixture();
    let mut sheet = crate::xslt::stylesheet_compiler::StylesheetCompiler::with_base_uri(
        parsed(&format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        )),
        crate::xslt::StylesheetOptions::new(),
        Some("https://example.test/main.xsl"),
    )
    .unwrap()
    .advance()
    .unwrap()
    .into_result()
    .unwrap();
    Arc::get_mut(&mut sheet.doc).unwrap()
        .add_module(
            parsed("<module>internal</module>"),
            "https://example.test/sub/lib.xsl".into(),
            &crate::xslt::StylesheetOptions::new(),
            false,
        )
        .unwrap();
    let key = "\0xslt-module:1";
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.base_ctx = None;
    let internal = ready!(tx, tx.fold_uri_with_base(key.into(), None, true))
        .unwrap()
        .unwrap();
    assert_eq!(tx.source().string_value(internal), "internal");
    assert_eq!(
        tx.document_base(NodeRef::new(tx.source(), internal)),
        "https://example.test/sub/lib.xsl"
    );
    let exchange = Arc::clone(&tx.documents);
    let error = ready!(tx, tx.fold_uri_with_base(key.into(), None, false)).unwrap_err();
    assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
    assert_eq!(
        error.context(),
        Some("document request location contains control characters")
    );
    assert_eq!(
        ready!(tx, tx.fold_uri_with_base(key.into(), None, true)).unwrap(),
        Some(internal)
    );
    let explicit_empty = answer(
        tx.fold_uri_with_base(String::new(), None, false),
        &exchange,
        &parsed("<caller>empty</caller>"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(tx.source().string_value(explicit_empty), "empty");
    assert_eq!(
        tx.document_base(NodeRef::new(tx.source(), explicit_empty)),
        ""
    );
    let intrinsic_empty = ready!(tx, tx.fold_uri_with_base(String::new(), None, true))
        .unwrap()
        .unwrap();
    assert_ne!(explicit_empty, intrinsic_empty);
    assert_eq!(
        tx.document_base(NodeRef::new(tx.source(), intrinsic_empty)),
        "https://example.test/main.xsl"
    );
}

#[test]
fn copy_frames_propagate_work_and_closing_writer_failures() {
    let (sheet, source) = fixture();
    let failure = Error::cancelled(Position::START).with_context("copy rejected");
    let reject = |_units| Err(failure.clone());
    let element = source.document_element_handle().unwrap().as_node();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.work_meter = Some(&reject);
    let mut frames = ContentFrames::new(Vars::new());
    frames.push_copy(vec![element], None, None);
    assert_eq!(ready!(tx, frames.step(&mut tx)).unwrap_err(), failure);

    let calls = U64Cell::new(0);
    let meter = |_units| {
        calls.set(calls.get() + 1);
        Ok(())
    };
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
    let mut frames = ContentFrames::new(Vars::new());
    frames.push_copy(vec![element], None, None);
    while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
    assert_eq!(tx.out.finish_checked().unwrap(), "<r></r>");
    let total = calls.get();
    assert!(total > 0);
    for fail_at in 1..=total {
        let calls = U64Cell::new(0);
        let meter = |_units| {
            calls.set(calls.get() + 1);
            if calls.get() == fail_at {
                Err(failure.clone())
            } else {
                Ok(())
            }
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
        let mut frames = ContentFrames::new(Vars::new());
        frames.push_copy(vec![element], None, None);
        let result = loop {
            match ready!(tx, frames.step(&mut tx)) {
                Ok(FrameProgress::Pending) => {}
                Ok(FrameProgress::Complete) => break tx.out.finish_checked(),
                Err(error) => break Err(error),
            }
        };
        assert_eq!(result.unwrap_err(), failure, "writer callback {fail_at}");
    }
}

#[test]
fn every_fallback_body_runs_and_admission_errors_propagate() {
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
            <e:unknown xmlns:e="urn:e" xsl:extension-element-prefixes="e">
                <xsl:fallback>A</xsl:fallback><xsl:fallback>B</xsl:fallback><xsl:fallback>C</xsl:fallback>
            </e:unknown></xsl:template></xsl:stylesheet>"#
    )).unwrap();
    let source =
        Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
    assert_eq!(sheet.collect_transform(&source).unwrap().output, "ABC");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("unknown"))
        .unwrap()
        .handle();
    let failure = Error::cancelled(Position::START).with_context("fallback admission rejected");
    let meter = |_units| Err(failure.clone());
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    let root = tx.workspace.root_handle();
    let mut frames = ContentFrames::new(Vars::new());
    frames
        .push_fallback(&tx, instruction, root, None, None)
        .unwrap();
    tx.work_meter = Some(&meter);
    assert_eq!(ready!(tx, frames.step(&mut tx)).unwrap_err(), failure);
    frames.unwind(&mut tx);
    assert_eq!(tx.depth, 0);
    drop(tx);
}

#[test]
fn computed_attribute_empty_namespace_and_namespace_avt_failures() {
    let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/">
            <out><xsl:attribute name="p:a" namespace="">value</xsl:attribute></out>
        </xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
    let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
        "<r><x/><x/></r>",
    ))
    .unwrap();
    let output = sheet.collect_transform(&source).unwrap().output;
    let result = Document::parse(crate::stream::adapters::StringEventReader::from_str(
        &output,
    ))
    .unwrap();
    let element = result.document_element().unwrap();
    let attribute = element.attributes().next().unwrap();
    assert_eq!(attribute.local_name(), "a");
    assert_eq!(attribute.namespace_uri(), None);
    assert_eq!(attribute.value(), "value");
    let instruction = sheet
        .doc
        .root()
        .descendants()
        .find(|node| node.local_name() == Some("attribute"))
        .unwrap()
        .handle();
    let failure = Error::cancelled(Position::START).with_context("namespace AVT rejected");
    let meter = |_units| Err(failure.clone());
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out.start_element("out");
    tx.work_meter = Some(&meter);
    let root = tx.workspace.root_handle();
    assert_eq!(
        ready!(
            tx,
            tx.xsl_attribute_instruction(
                instruction,
                root,
                "p:a",
                Some("{count(/r/x)}"),
                &Vars::new(),
                None,
                None,
            )
        )
        .unwrap_err(),
        failure
    );
}

#[test]
fn secondary_append_capacity_error_and_pending_output_error_propagate() {
    let (sheet, source) = fixture();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.base_ctx = None;
    let mut owned =
        Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
    owned
        .interner
        .set_capacity_limits(owned.interner.len(), owned.interner.stored_bytes());
    tx.workspace = Workspace::Owned(owned);
    let exchange = Arc::clone(&tx.documents);
    let error = answer(
        tx.fold_uri_with_base("external.xml".into(), None, false),
        &exchange,
        &parsed("<new-name/>"),
    )
    .unwrap_err();
    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    assert!(
        !tx.workspace_docs
            .contains_key(&(false, "external.xml".into()))
    );

    let failure = Error::cancelled(Position::START).with_context("pending output rejected");
    let meter = |_units| Err(failure.clone());
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
    tx.out.enable_streaming_with_method(None);
    tx.out.text("pending");
    let error = ready!(
        tx,
        tx.fold_uri_with_base("external.xml".into(), None, false)
    )
    .unwrap_err();
    assert_eq!(error, failure);
    assert!(tx.documents.borrow_mut().location.is_none());
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $result:ty;)*) => {$(
        fn $name(&self, $($arg: $ty),*) -> $result { self.document.$name($($arg),*) }
    )*};
}

struct InvalidIdMetadata {
    document: Document,
    invalid: crate::Atom,
}

impl NodeStorage for InvalidIdMetadata {
    forward! {
        local_len() -> usize;
        local_resolve(handle: NodeHandle) -> result::Result<usize, NodeAccessError>;
        local_handle(position: usize) -> NodeHandle;
        local_root() -> usize;
        local_kind(c: usize) -> NodeKind;
        local_parent(c: usize) -> Option<usize>;
        local_first_child(c: usize) -> Option<usize>;
        local_next_sibling(c: usize) -> Option<usize>;
        local_prev_sibling(c: usize) -> Option<usize>;
        local_first_attribute(c: usize) -> Option<usize>;
        local_next_attribute(c: usize) -> Option<usize>;
        local_first_namespace(c: usize) -> Option<usize>;
        local_next_namespace(c: usize) -> Option<usize>;
        local_same_node(a: usize, b: usize) -> bool;
        local_document_order(a: usize, b: usize) -> Ordering;
        local_expanded_name(c: usize) -> Option<crate::ExpandedName>;
        local_qname(c: usize) -> Option<crate::QName>;
        local_string_value(c: usize) -> Cow<'_, str>;
        local_interner() -> &crate::Interner;
        local_pi_target(c: usize) -> Option<&str>;
        local_namespace_node_name(c: usize) -> Option<&str>;
        local_namespace_binding(c: usize) -> Option<(Option<crate::Atom>, crate::Atom)>;
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(crate::ExpandedName)) {
        visit(crate::ExpandedName::new(None, self.invalid));
    }
}

#[test]
fn secondary_copy_rejects_invalid_navigator_id_metadata_without_panicking() {
    let (sheet, source) = fixture();
    let mut document =
        Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
    let invalid = document.interner.intern("not:a:local-name");
    let document: OwnedNavigator = Arc::new(InvalidIdMetadata { document, invalid });
    let expected: Error = Document::from_document(document.as_ref())
        .unwrap_err()
        .into();
    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
    tx.base_ctx = None;
    let exchange = Arc::clone(&tx.documents);
    let error = answer(
        tx.fold_uri_with_base("external.xml".into(), None, false),
        &exchange,
        &document,
    )
    .unwrap_err();
    assert_eq!(error, expected);
    assert!(
        !tx.workspace_docs
            .contains_key(&(false, "external.xml".into()))
    );
}
