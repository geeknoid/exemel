//! Explicit navigator digest streaming preserves the collected APIs and their semantics.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::dsig_crypto::{TRANSFORM_BASE64, TRANSFORM_ENVELOPED, TRANSFORM_XPATH};
use crate::support::algorithms::{C14N_1_0, C14N_EXCLUSIVE};
use std::num::NonZeroUsize;

use crate::support::fixture::{
    fixture, manifest_fixture, named, reference, seal, sign_info, transform, xpath,
};
use crate::support::mock_crypto::fnv1a;
use bytesbuf::mem::GlobalPool;
use exemel::ErrorCategory;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dsig::VerificationOptions;
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, DigestMethod, SignReference,
    SignatureMethod, SignatureStep, SigningOptions, TransformBudget,
};
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, Position, Result};
use std::collections::BTreeMap;

#[derive(Default)]
struct Cpu {
    contexts: BTreeMap<usize, (String, Vec<u8>)>,
    digests: Vec<(String, Vec<u8>)>,
    updates: Vec<Vec<u8>>,
    starts: Vec<usize>,
    requests: Vec<&'static str>,
}

impl Cpu {
    fn answer<'a, T>(&mut self, request: CryptoRequest<'a, T>) -> Result<SignatureStep<'a, T>> {
        match request {
            CryptoRequest::Digest(request) => {
                self.requests.push("digest");
                self.digests
                    .push((request.algorithm().into(), request.data().to_vec()));
                let digest = fnv1a(request.data());
                request.provide(digest)
            }
            CryptoRequest::DigestStart(request) => {
                self.requests.push("start");
                self.starts.push(request.id());
                assert!(
                    self.contexts
                        .insert(request.id(), (request.algorithm().into(), Vec::new()))
                        .is_none()
                );
                request.provide(())
            }
            CryptoRequest::DigestUpdate(request) => {
                self.requests.push("update");
                assert_ne!(request.data(), b"");
                assert!(request.data().len() <= 65_536);
                self.contexts
                    .get_mut(&request.id())
                    .unwrap()
                    .1
                    .extend_from_slice(request.data());
                self.updates.push(request.data().to_vec());
                request.provide(())
            }
            CryptoRequest::DigestFinish(request) => {
                self.requests.push("finish");
                let (algorithm, bytes) = self.contexts.remove(&request.id()).unwrap();
                let digest = fnv1a(&bytes);
                self.digests.push((algorithm, bytes));
                request.provide(digest)
            }
            CryptoRequest::Sign(request) => {
                self.requests.push("sign");
                let signature = fnv1a(request.data());
                request.provide(signature)
            }
            CryptoRequest::Verify(request) => {
                self.requests.push("verify");
                let valid = fnv1a(request.data()) == request.signature();
                request.provide(valid)
            }
        }
    }

    fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> Result<T> {
        loop {
            step = match step {
                SignatureStep::Complete(value) => {
                    assert!(self.contexts.is_empty());
                    return Ok(value);
                }
                SignatureStep::Crypto(request) => self.answer(request)?,
            };
        }
    }
}

fn options(doc: &Document, method: C14n) -> SigningOptions {
    SigningOptions::new(method, SignatureMethod::from_uri("urn:test:signature"))
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .with_references(vec![
            SignReference::new(
                "#xpointer(id('p'))",
                DigestMethod::from_uri("urn:test:digest"),
            )
            .with_canonicalization_method(method),
        ])
}

#[test]
fn configured_incremental_digest_limits_preserve_navigator_signatures() {
    let memory = GlobalPool::new();
    for limit in [1, 2, 7, 65_536] {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<root><payload Id='p'>é😀 &amp; text</payload></root>",
        ))
        .unwrap();
        let size = NonZeroUsize::new(limit).unwrap();
        let config = options(&doc, C14n::Exclusive).with_output_chunk_size(size);
        let expected = Cpu::default()
            .drive(dsig::sign(&doc, config.clone()).unwrap())
            .unwrap();
        let mut cpu = Cpu::default();
        let signature = cpu
            .drive(dsig::sign_incremental(&doc, config, &memory).unwrap())
            .unwrap();
        assert_eq!(signature, expected);
        assert!(
            cpu.updates
                .iter()
                .all(|bytes| !bytes.is_empty() && bytes.len() <= limit)
        );
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        doc.edit(root)
            .unwrap()
            .append_events(StringEventReader::from_str(&signature.to_xml()))
            .unwrap();
        let config = dsig::VerificationOptions::new().with_output_chunk_size(size);
        let mut cpu = Cpu::default();
        assert!(
            cpu.drive(dsig::verify_first_incremental_with_options(&doc, &config, &memory).unwrap())
                .unwrap()
                .is_valid()
        );
        assert!(
            cpu.updates
                .iter()
                .all(|bytes| !bytes.is_empty() && bytes.len() <= limit)
        );
    }
}

#[test]
fn signing_and_verification_match_all_canonical_modes_with_retained_chunks() {
    for method in [
        C14n::C14n10,
        C14n::C14n10Comments,
        C14n::C14n11,
        C14n::C14n11Comments,
        C14n::Exclusive,
        C14n::ExclusiveComments,
    ] {
        let mut doc = Document::parse(StringEventReader::from_str(&(format!(
            "<root xmlns:p='urn:p' xml:lang='en'><payload Id='p' a='A&#xD;&amp;'><!--signed--><p:text>{}&#xD;&amp;</p:text></payload></root>",
            "data".repeat(40_000),
        )))).unwrap();
        let memory = GlobalPool::new();
        let mut collected = Cpu::default();
        let mut incremental = Cpu::default();
        let config = options(&doc, method);
        let expected = collected
            .drive(dsig::sign(&doc, config.clone()).unwrap())
            .unwrap();
        let actual = incremental
            .drive(dsig::sign_incremental(&doc, config, &memory).unwrap())
            .unwrap();
        assert_eq!(expected, actual);
        assert_eq!(collected.digests, incremental.digests);
        assert_eq!(collected.requests, ["digest", "sign"]);
        assert_eq!(incremental.starts, [0]);
        assert!(incremental.updates.len() >= 3);
        let retained = incremental.updates.clone();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        doc.edit(root)
            .unwrap()
            .append_events(StringEventReader::from_str(&actual.to_xml()))
            .unwrap();
        let expected = Cpu::default()
            .drive(dsig::verify_first(&doc).unwrap())
            .unwrap();
        let mut verifier = Cpu::default();
        let actual = verifier
            .drive(dsig::verify_first_incremental(&doc, &memory).unwrap())
            .unwrap();
        assert_eq!(expected, actual);
        assert!(actual.is_valid());
        assert_eq!(verifier.requests.first(), Some(&"verify"));
        assert_eq!(verifier.digests, incremental.digests);
        assert_eq!(retained, incremental.updates);
    }
}

#[test]
fn incremental_enveloped_references_match_whole_document_and_empty_self_selections() {
    let memory = GlobalPool::new();
    for uri in ["", "#signature"] {
        let mut doc = fixture(
            "<target Id='t'>payload</target>",
            &reference(uri, &transform(TRANSFORM_ENVELOPED)),
        );
        let signature = named(&doc, "Signature");
        doc.edit(signature)
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute("Id", "signature")
            .unwrap();
        seal(&mut doc);
        let mut collected = Cpu::default();
        let expected = collected.drive(dsig::verify_first(&doc).unwrap()).unwrap();
        let mut incremental = Cpu::default();
        let actual = incremental
            .drive(dsig::verify_first_incremental(&doc, &memory).unwrap())
            .unwrap();
        assert!(actual.is_valid());
        assert_eq!(actual, expected);
        assert_eq!(incremental.digests, collected.digests);
        assert_eq!(incremental.starts, [0]);
        assert!(!incremental.requests.contains(&"digest"));
        assert!(!actual.covers(signature));
        if uri.is_empty() {
            assert!(actual.covers(named(&doc, "target")));
        } else {
            assert_eq!(incremental.digests[0].1, [] as [u8; 0]);
            assert_eq!(actual.references()[0].nodes(), Some([].as_slice()));
        }
    }
}

#[test]
fn incremental_verification_rejects_documents_without_signatures() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let memory = GlobalPool::new();
    let error = dsig::verify_all_incremental(&doc, &memory).unwrap_err();
    assert_eq!(
        error.context(),
        Some("no ds:Signature element found in the document")
    );
    let error = dsig::verify_first_incremental(&doc, &memory).unwrap_err();
    assert_eq!(
        error.context(),
        Some("no ds:Signature element found in the document")
    );
}

#[test]
fn verification_streams_filtered_nodes_and_falls_back_for_octet_chains() {
    for chain in [
        xpath("not(ancestor-or-self::omit)"),
        xpath("self::text() and parent::keep") + &transform(TRANSFORM_BASE64),
        transform(C14n::C14n10.as_str()) + &transform(C14n::Exclusive.as_str()),
    ] {
        let mut doc = fixture(
            r#"<target Id="t"><keep>Zg==</keep><omit>excluded</omit></target>"#,
            &reference("#t", &chain),
        );
        seal(&mut doc);
        let memory = GlobalPool::new();
        let mut expected_cpu = Cpu::default();
        let expected = expected_cpu
            .drive(dsig::verify_first(&doc).unwrap())
            .unwrap();
        let mut cpu = Cpu::default();
        let actual = cpu
            .drive(
                dsig::verify_incremental_with_options(
                    NavigatorExt::node(&doc, named(&doc, "Signature"))
                        .expect("retained source node"),
                    &dsig::VerificationOptions::default()
                        .with_transform_budget(TransformBudget::default()),
                    &memory,
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(expected, actual);
        assert_eq!(expected_cpu.digests, cpu.digests);
        if chain == xpath("not(ancestor-or-self::omit)") {
            assert_eq!(cpu.starts, [0]);
            assert!(!cpu.requests.contains(&"digest"));
        } else {
            assert_eq!(cpu.starts, [] as [usize; 0]);
            assert!(cpu.requests.contains(&"digest"));
        }
    }
}

#[test]
fn verify_all_and_manifest_keep_ids_admission_and_per_signature_budgets() {
    let mut doc = manifest_fixture("true()", &xpath("true()"));
    let memory = GlobalPool::new();
    let core = Cpu::default()
        .drive(
            dsig::verify_first_incremental_with_options(
                &doc,
                &dsig::VerificationOptions::default()
                    .with_transform_budget(TransformBudget::default()),
                &memory,
            )
            .unwrap(),
        )
        .unwrap();
    let manifest = NavigatorExt::node(&doc, named(&doc, "Manifest")).unwrap();
    let expected = Cpu::default()
        .drive(core.verify_manifest(manifest).unwrap())
        .unwrap();
    let actual = Cpu::default()
        .drive(core.verify_manifest_incremental(manifest, &memory).unwrap())
        .unwrap();
    assert_eq!(expected, actual);
    assert_eq!(
        actual,
        Cpu::default()
            .drive(
                core.verify_manifest_incremental_with_options(
                    manifest,
                    &VerificationOptions::default()
                        .with_transform_budget(TransformBudget::default()),
                    &memory
                )
                .unwrap()
            )
            .unwrap()
    );

    let mut unsigned = manifest_fixture("not(name()='URI')", &xpath("true()"));
    let core = Cpu::default()
        .drive(dsig::verify_first(&unsigned).unwrap())
        .unwrap();
    core.verify_manifest_incremental(
        NavigatorExt::node(&unsigned, named(&unsigned, "Manifest")).expect("retained source node"),
        &memory,
    )
    .unwrap_err();
    unsigned
        .edit(named(&unsigned, "Reference"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("URI", "#changed")
        .unwrap();
    drop(unsigned);

    let signature = dsig::sign(
        &doc,
        SigningOptions::new(
            C14n::Exclusive,
            SignatureMethod::from_uri("urn:test:signature"),
        )
        .with_references(vec![SignReference::new(
            "#t",
            DigestMethod::from_uri("urn:test:digest"),
        )]),
    );
    let signature = Cpu::default().drive(signature.unwrap()).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&signature.to_xml()))
        .unwrap();
    let expected = Cpu::default()
        .drive(dsig::verify_all(&doc).unwrap())
        .unwrap();
    let mut cpu = Cpu::default();
    let actual = cpu
        .drive(dsig::verify_all_incremental(&doc, &memory).unwrap())
        .unwrap();
    assert_eq!(expected, actual);
    assert_eq!(cpu.starts, [0, 1]);
    assert_eq!(
        actual,
        Cpu::default()
            .drive(
                dsig::verify_all_incremental_with_options(
                    &doc,
                    &VerificationOptions::default()
                        .with_transform_budget(TransformBudget::default()),
                    &memory
                )
                .unwrap()
            )
            .unwrap()
    );
}

/// Sealed documents whose content or `DigestValue` changed afterwards, for each digest path.
fn tampered_references() -> Vec<(String, Document)> {
    let mut cases = Vec::new();
    for transforms in [transform(C14N_EXCLUSIVE), xpath("true()")] {
        for tamper_digest in [false, true] {
            let mut doc = fixture("<target Id='t'>a</target>", &reference("#t", &transforms));
            seal(&mut doc);
            if tamper_digest {
                let value = named(&doc, "DigestValue");
                let digest = NavigatorExt::node(&doc, value)
                    .unwrap()
                    .string_value()
                    .into_owned();
                let first = if digest.starts_with('A') { 'B' } else { 'A' };
                doc.edit(value)
                    .unwrap()
                    .into_element()
                    .unwrap()
                    .set_text(format!("{first}{}", &digest[1..]))
                    .unwrap();
                sign_info(&mut doc);
            } else {
                doc.edit(named(&doc, "target"))
                    .unwrap()
                    .into_element()
                    .unwrap()
                    .set_text("b")
                    .unwrap();
            }
            cases.push((format!("{transforms} digest={tamper_digest}"), doc));
        }
    }
    cases
}

fn assert_tamper_rejected(verification: &dsig::Verification, doc: &Document, case: &str) {
    assert!(verification.signature_valid(), "{case}");
    assert!(!verification.references_valid(), "{case}");
    assert!(!verification.is_valid(), "{case}");
    assert!(!verification.covers(named(doc, "target")), "{case}");
}

#[test]
fn verify_first_incremental_rejects_tampered_references() {
    let memory = GlobalPool::new();
    for (case, doc) in tampered_references() {
        let verification = Cpu::default()
            .drive(dsig::verify_first_incremental(&doc, &memory).unwrap())
            .unwrap();
        assert_tamper_rejected(&verification, &doc, &case);
    }
}

#[test]
fn verify_all_incremental_rejects_tampered_references() {
    let memory = GlobalPool::new();
    for (case, doc) in tampered_references() {
        let all = Cpu::default()
            .drive(dsig::verify_all_incremental(&doc, &memory).unwrap())
            .unwrap();
        assert_eq!(all.len(), 1);
        assert_tamper_rejected(&all[0], &doc, &case);
    }
}

#[test]
fn verify_manifest_incremental_rejects_a_tampered_reference() {
    let memory = GlobalPool::new();
    let mut doc = manifest_fixture("true()", &xpath("true()"));
    doc.edit(named(&doc, "target"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text("tampered")
        .unwrap();
    let core = Cpu::default()
        .drive(dsig::verify_first(&doc).unwrap())
        .unwrap();
    assert!(core.is_valid());
    let manifest = NavigatorExt::node(&doc, named(&doc, "Manifest")).unwrap();
    let checked = Cpu::default()
        .drive(core.verify_manifest_incremental(manifest, &memory).unwrap())
        .unwrap();
    assert!(!checked.all_matched());
    assert!(checked.references()[0].resolved());
    assert!(checked.references()[0].covered().is_none());
}

fn fail<T>(request: CryptoRequest<'_, T>, error: Error) -> Result<SignatureStep<'_, T>> {
    match request {
        CryptoRequest::Digest(request) => request.fail(error),
        CryptoRequest::DigestStart(request) => request.fail(error),
        CryptoRequest::DigestUpdate(request) => request.fail(error),
        CryptoRequest::DigestFinish(request) => request.fail(error),
        CryptoRequest::Sign(request) => request.fail(error),
        CryptoRequest::Verify(request) => request.fail(error),
    }
}

#[test]
fn insertion_rolls_back_at_every_failed_or_cancelled_request() {
    let memory = GlobalPool::new();
    let xml = format!(
        "<root><payload Id='p'>{}</payload></root>",
        "x".repeat(9000)
    );
    for size in [
        dsig::VerificationOptions::default().output_chunk_size(),
        NonZeroUsize::new(4096).unwrap(),
    ] {
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let parent = doc.document_element_handle().unwrap().as_node();
        let config = options(&doc, C14n::C14n10).with_output_chunk_size(size);
        let mut completed = Cpu::default();
        let signature = completed
            .drive(dsig::sign_and_insert_incremental(&mut doc, parent, config, &memory).unwrap())
            .unwrap();
        for kind in ["start", "update", "finish", "sign"] {
            assert!(completed.requests.contains(&kind));
        }
        assert!(
            Cpu::default()
                .drive(
                    dsig::verify_incremental(
                        NavigatorExt::node(&doc, signature).expect("retained source node"),
                        &memory
                    )
                    .unwrap()
                )
                .unwrap()
                .is_valid()
        );
        for fail_response in [false, true] {
            for boundary in 0..completed.requests.len() {
                let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                let parent = doc.document_element_handle().unwrap().as_node();
                let config = options(&doc, C14n::C14n10).with_output_chunk_size(size);
                let before = doc.to_xml_string().unwrap();
                let error = Error::well_formedness(Position::START).with_context("caller failure");
                let mut cpu = Cpu::default();
                {
                    let mut step =
                        dsig::sign_and_insert_incremental(&mut doc, parent, config, &memory)
                            .unwrap();
                    for _ in 0..boundary {
                        let SignatureStep::Crypto(request) = step else {
                            panic!("missing request");
                        };
                        step = cpu.answer(request).unwrap();
                    }
                    let SignatureStep::Crypto(request) = step else {
                        panic!("missing request");
                    };
                    if fail_response {
                        assert_eq!(fail(request, error.clone()).unwrap_err(), error);
                    } else {
                        drop(request);
                    }
                }
                cpu.contexts.clear();
                assert_eq!(doc.to_xml_string().unwrap(), before);
            }
        }
    }
}

#[test]
fn failed_authentication_does_not_start_digests_or_run_transforms() {
    let doc = fixture(
        "<target Id='t'/>",
        &reference(
            "#t",
            &format!(
                "<ds:Transform Algorithm='{TRANSFORM_XPATH}'><ds:XPath>$unbound</ds:XPath></ds:Transform>",
            ),
        ),
    );
    let memory = GlobalPool::new();
    let mut cpu = Cpu::default();
    let result = cpu
        .drive(
            dsig::verify_first_incremental_with_options(
                &doc,
                &dsig::VerificationOptions::default()
                    .with_transform_budget(TransformBudget::new(0)),
                &memory,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(!result.is_valid());
    assert_eq!(cpu.requests, ["verify"]);
    assert!(cpu.contexts.is_empty());
}

#[test]
fn empty_selection_and_budget_failures_keep_their_exact_semantics() {
    let memory = GlobalPool::new();
    let mut empty = fixture(
        "<target Id='t'>omitted</target>",
        &reference("#t", &xpath("false()")),
    );
    seal(&mut empty);
    let mut cpu = Cpu::default();
    let result = cpu
        .drive(dsig::verify_first_incremental(&empty, &memory).unwrap())
        .unwrap();
    assert!(result.is_valid());
    assert_eq!(cpu.requests, ["verify", "start", "finish"]);
    assert_eq!(cpu.digests[0].1, [] as [u8; 0]);
    assert_eq!(result.references()[0].nodes(), Some([].as_slice()));

    let mut doc = fixture("<target Id='t'>payload</target>", &reference("#t", ""));
    seal(&mut doc);
    let expected = Cpu::default()
        .drive(
            dsig::verify_first_with_options(
                &doc,
                &dsig::VerificationOptions::default()
                    .with_transform_budget(TransformBudget::new(0)),
            )
            .unwrap(),
        )
        .unwrap_err();
    let mut cpu = Cpu::default();
    let actual = cpu
        .drive(
            dsig::verify_first_incremental_with_options(
                &doc,
                &dsig::VerificationOptions::default()
                    .with_transform_budget(TransformBudget::new(0)),
                &memory,
            )
            .unwrap(),
        )
        .unwrap_err();
    assert_eq!(actual, expected);
    assert_eq!(cpu.requests, ["verify"]);
}

#[test]
fn unknown_signed_info_canonicalization_is_rejected_by_every_verification_entry_point() {
    let memory = GlobalPool::new();
    let mut doc = fixture("<target Id='t'/>", &reference("#t", ""));
    let method = named(&doc, "CanonicalizationMethod");
    doc.edit(method)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("Algorithm", "urn:unsupported")
        .unwrap();
    let expected = C14n::try_from("urn:unsupported").unwrap_err();
    assert_eq!(dsig::verify_first(&doc).unwrap_err(), expected);
    assert_eq!(dsig::verify_all(&doc).unwrap_err(), expected);
    assert_eq!(
        dsig::verify_first_incremental(&doc, &memory).unwrap_err(),
        expected
    );
    assert_eq!(
        dsig::verify_all_incremental(&doc, &memory).unwrap_err(),
        expected
    );
}

#[test]
fn each_reference_budget_boundary_reports_exhaustion_or_a_valid_signature() {
    let memory = GlobalPool::new();
    for (content, transforms) in [
        ("text", xpath("true()")),
        (
            "text",
            format!(
                "{}{}",
                transform("http://www.w3.org/TR/2001/REC-xml-c14n-20010315"),
                transform("http://www.w3.org/TR/2001/REC-xml-c14n-20010315")
            ),
        ),
        ("eA==", transform(TRANSFORM_BASE64)),
    ] {
        let mut doc = fixture(
            &format!("<target Id='t' xmlns:p='urn:p' p:a='value'>{content}</target>"),
            &reference("#t", &transforms),
        );
        seal(&mut doc);
        for incremental in [false, true] {
            let mut completed = false;
            for steps in 0..=4096 {
                let options = dsig::VerificationOptions::new()
                    .with_transform_budget(TransformBudget::new(steps));
                let operation = if incremental {
                    dsig::verify_first_incremental_with_options(&doc, &options, &memory)
                } else {
                    dsig::verify_first_with_options(&doc, &options)
                }
                .unwrap();
                match Cpu::default().drive(operation) {
                    Ok(result) => {
                        assert!(result.is_valid(), "{transforms}, budget {steps}");
                        completed = true;
                        break;
                    }
                    Err(error) => assert_eq!(
                        error.context(),
                        Some("signature transform budget exhausted"),
                        "{transforms}, budget {steps}: {error}"
                    ),
                }
            }
            assert!(completed, "small reference must fit its work allowance");
        }
    }
}

#[test]
fn orphan_xml_attribute_inheritance_charges_canonical_bytes_to_the_budget() {
    // Dropping the apex makes every child an orphan that re-emits the long `xml:lang`, so the
    // canonical output is about 256 times the attribute while selection work stays small.
    let memory = GlobalPool::new();
    let mut doc = fixture(
        &format!(
            "<r Id='t' xml:lang='{}'>{}</r>",
            "l".repeat(4096),
            "<x/>".repeat(256)
        ),
        &reference("#t", &xpath("not(self::r)")),
    );
    seal(&mut doc);
    let budget: usize = 64 * 1024;
    let options =
        dsig::VerificationOptions::new().with_transform_budget(TransformBudget::new(budget as u64));
    for incremental in [false, true] {
        let mut cpu = Cpu::default();
        let operation = if incremental {
            dsig::verify_first_incremental_with_options(&doc, &options, &memory)
        } else {
            dsig::verify_first_with_options(&doc, &options)
        }
        .unwrap();
        let error = cpu.drive(operation).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        assert_eq!(cpu.digests.len(), 0);
        assert!(cpu.updates.iter().map(Vec::len).sum::<usize>() <= budget);
    }
}

#[test]
fn verifier_failures_and_cancellation_release_every_suspended_context() {
    let memory = GlobalPool::new();
    let mut doc = fixture(
        &format!("<target Id='t'>{}</target>", "x".repeat(9000)),
        &reference("#t", ""),
    );
    seal(&mut doc);
    let before = doc.to_xml_string().unwrap();
    for size in [
        dsig::VerificationOptions::default().output_chunk_size(),
        NonZeroUsize::new(4096).unwrap(),
    ] {
        let options = dsig::VerificationOptions::default().with_output_chunk_size(size);
        let mut completed = Cpu::default();
        assert!(
            completed
                .drive(
                    dsig::verify_first_incremental_with_options(&doc, &options, &memory).unwrap()
                )
                .unwrap()
                .is_valid()
        );
        for kind in ["verify", "start", "update", "finish"] {
            assert!(completed.requests.contains(&kind));
        }
        for refuse in [false, true] {
            for boundary in 0..completed.requests.len() {
                let mut cpu = Cpu::default();
                let mut step =
                    dsig::verify_first_incremental_with_options(&doc, &options, &memory).unwrap();
                for _ in 0..boundary {
                    let SignatureStep::Crypto(request) = step else {
                        panic!("missing request");
                    };
                    step = cpu.answer(request).unwrap();
                }
                let SignatureStep::Crypto(request) = step else {
                    panic!("missing request");
                };
                if refuse {
                    let error = Error::well_formedness(Position::START)
                        .with_context("verify caller failure");
                    assert_eq!(fail(request, error.clone()).unwrap_err(), error);
                } else {
                    drop(request);
                }
                cpu.contexts.clear();
            }
        }
    }
    assert_eq!(doc.to_xml_string().unwrap(), before);
}

#[test]
fn external_references_and_unsupported_transforms_preserve_collected_outcomes() {
    let memory = GlobalPool::new();
    for (uri, transforms) in [
        ("https://example.test/external", String::new()),
        ("https://example.test/external", transform(TRANSFORM_BASE64)),
        ("#t", transform("urn:unsupported")),
        ("#absent", transform(TRANSFORM_BASE64)),
        ("#xpointer(/", String::new()),
    ] {
        let mut doc = fixture("<target Id='t'/>", &reference(uri, &transforms));
        sign_info(&mut doc);
        let expected = Cpu::default().drive(dsig::verify_first(&doc).unwrap());
        let mut cpu = Cpu::default();
        let actual = cpu.drive(dsig::verify_first_incremental(&doc, &memory).unwrap());
        assert_eq!(actual, expected);
        if uri == "#absent" {
            assert_eq!(
                actual.unwrap_err().context(),
                Some("Reference URI fragment does not match any element id")
            );
        } else if uri == "#xpointer(/" {
            assert_eq!(
                actual.unwrap_err().context(),
                Some("unsupported XPointer expression")
            );
        }
        assert_eq!(cpu.requests, ["verify"]);
    }
}

#[cfg(feature = "dsig-xslt")]
#[test]
fn xslt_transform_retains_the_collected_fallback() {
    let memory = GlobalPool::new();
    let chain = format!(
        "<ds:Transform Algorithm='{}'><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='text'/><xsl:template match='/'>signed-output</xsl:template></xsl:stylesheet></ds:Transform>",
        crate::dsig_crypto::TRANSFORM_XSLT,
    );
    let mut doc = fixture("<target Id='t'/>", &reference("#t", &chain));
    doc.edit(named(&doc, "DigestValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(crate::support::fixture::base64_encode(fnv1a(
            b"signed-output",
        )))
        .unwrap();
    sign_info(&mut doc);
    let mut denied = Cpu::default();
    assert_eq!(
        denied
            .drive(dsig::verify_first_incremental(&doc, &memory).unwrap())
            .unwrap_err()
            .context(),
        Some("XSLT signature transforms require runtime opt-in"),
    );
    assert_eq!(denied.requests, ["verify"]);
    let mut cpu = Cpu::default();
    let config = dsig::VerificationOptions::new().with_xslt_transforms(true);
    let actual = cpu
        .drive(dsig::verify_first_incremental_with_options(&doc, &config, &memory).unwrap())
        .unwrap();
    assert!(actual.is_valid());
    assert_eq!(cpu.requests, ["verify", "digest"]);
    assert_eq!(cpu.digests[0].1, b"signed-output");
}

#[cfg(feature = "dsig-xslt")]
#[test]
fn manifest_xslt_permission_is_local_to_each_verification_operation() {
    let chain = format!(
        "<ds:Transform Algorithm='{}'><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='text'/><xsl:template match='/'>signed-output</xsl:template></xsl:stylesheet></ds:Transform>",
        crate::dsig_crypto::TRANSFORM_XSLT,
    );
    let mut doc = manifest_fixture("true()", &chain);
    let digest = named(&doc, "DigestValue");
    doc.edit(digest)
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(crate::support::fixture::base64_encode(fnv1a(
            b"signed-output",
        )))
        .unwrap();
    seal(&mut doc);
    let verification = Cpu::default()
        .drive(dsig::verify_first(&doc).unwrap())
        .unwrap();
    let memory = GlobalPool::new();
    let manifest = NavigatorExt::node(&doc, named(&doc, "Manifest")).unwrap();
    let allowed = dsig::VerificationOptions::new().with_xslt_transforms(true);
    for incremental in [false, true] {
        let mut cpu = Cpu::default();
        let denied = if incremental {
            verification.verify_manifest_incremental(manifest, &memory)
        } else {
            verification.verify_manifest(manifest)
        };
        assert_eq!(
            denied.err().unwrap().context(),
            Some("XSLT signature transforms require runtime opt-in")
        );
        let step = if incremental {
            verification
                .verify_manifest_incremental_with_options(manifest, &allowed, &memory)
                .unwrap()
        } else {
            verification
                .verify_manifest_with_options(manifest, &allowed)
                .unwrap()
        };
        assert!(cpu.drive(step).unwrap().all_matched());
        assert_eq!(cpu.digests[0].1, b"signed-output");
    }
}

#[test]
fn verify_all_shares_reference_work_but_keeps_per_signature_limits() {
    use crate::c14n_collected::CollectCanonicalization as _;
    use exemel::dom::NavigatorExt as _;

    let payload = "QUFB".repeat(1024);
    let mut source = fixture(
        &format!("<target Id='t'>{payload}</target>"),
        &reference("#t", &transform(TRANSFORM_BASE64)),
    );
    seal(&mut source);
    let engine = CanonicalizationEngine::builder().build();
    let signature = engine.collect_subtree(source.node(named(&source, "Signature")).unwrap());
    let info_len = engine
        .collect_subtree(source.node(named(&source, "SignedInfo")).unwrap())
        .len();
    let doc = Document::parse(StringEventReader::from_str(&format!(
        "<root><target Id='t'>{payload}</target>{signature}{signature}</root>"
    )))
    .unwrap();
    let memory = GlobalPool::new();
    let options = dsig::VerificationOptions::new()
        .with_transform_budget(TransformBudget::new(8192))
        .with_operation_budget(TransformBudget::new((2 * info_len + 4800) as u64));
    for incremental in [false, true] {
        let mut cpu = Cpu::default();
        let step = if incremental {
            dsig::verify_all_incremental_with_options(&doc, &options, &memory).unwrap()
        } else {
            dsig::verify_all_with_options(&doc, &options).unwrap()
        };
        assert!(cpu.drive(step).unwrap_err().to_string().contains("budget"));
        assert_eq!(cpu.requests, ["verify", "digest", "verify"]);

        let generous = options.with_operation_budget(TransformBudget::new(100_000));
        let mut cpu = Cpu::default();
        let step = if incremental {
            dsig::verify_all_incremental_with_options(&doc, &generous, &memory).unwrap()
        } else {
            dsig::verify_all_with_options(&doc, &generous).unwrap()
        };
        let results = cpu.drive(step).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(dsig::Verification::is_valid));

        let narrow = generous.with_transform_budget(TransformBudget::new(1));
        let mut cpu = Cpu::default();
        let step = if incremental {
            dsig::verify_all_incremental_with_options(&doc, &narrow, &memory).unwrap()
        } else {
            dsig::verify_all_with_options(&doc, &narrow).unwrap()
        };
        assert!(cpu.drive(step).unwrap_err().to_string().contains("budget"));
        assert_eq!(cpu.requests, ["verify"]);
    }
}

#[test]
fn verify_all_charges_signed_info_even_when_authentication_fails() {
    use crate::c14n_collected::CollectCanonicalization as _;

    let source = fixture("<target Id='t'/>", &reference("#t", ""));
    let memory = GlobalPool::new();
    let first = dsig::verify_first(&source).unwrap();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = first else {
        panic!("authentication request");
    };
    // Include SignedInfo descendant checks, algorithm strings, encoded binary leaves, and
    // reference metadata scanned before authentication.
    let metadata = 7
        + C14N_1_0.len()
        + 1
        + "urn:test:signature".len()
        + 1
        + 2 * "AA==".len()
        + "#t".len()
        + "urn:test:digest".len();
    let length = (request.data().len() + metadata) as u64;
    let options =
        dsig::VerificationOptions::new().with_operation_budget(TransformBudget::new(length - 1));
    let error = dsig::verify_all_with_options(&source, &options).unwrap_err();
    assert!(error.to_string().contains("budget"));
    let error = dsig::verify_all_incremental_with_options(&source, &options, &memory).unwrap_err();
    assert!(error.to_string().contains("budget"));
    let options = options.with_operation_budget(TransformBudget::new(length));
    let mut cpu = Cpu::default();
    let verdict = cpu
        .drive(dsig::verify_all_with_options(&source, &options).unwrap())
        .unwrap();
    assert!(!verdict[0].signature_valid());
    assert_eq!(cpu.requests, ["verify"]);
    let xml = CanonicalizationEngine::builder()
        .build()
        .collect_document(&source);
    let repeated = Document::parse(StringEventReader::from_str(&format!(
        "<document>{xml}{xml}</document>"
    )))
    .unwrap();
    for incremental in [false, true] {
        let mut cpu = Cpu::default();
        let step = if incremental {
            dsig::verify_all_incremental_with_options(&repeated, &options, &memory).unwrap()
        } else {
            dsig::verify_all_with_options(&repeated, &options).unwrap()
        };
        assert!(cpu.drive(step).unwrap_err().to_string().contains("budget"));
        assert_eq!(cpu.requests, ["verify"]);
    }
}

#[test]
fn empty_signature_provider_response_is_rejected_without_panicking() {
    let memory = GlobalPool::new();
    for incremental in [false, true] {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<doc><item Id='p'>body</item></doc>",
        ))
        .unwrap();
        let parent = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let opts = SigningOptions::new(
            C14n::C14n10,
            SignatureMethod::from_uri("urn:test:signature"),
        )
        .with_references(vec![SignReference::new(
            "#p",
            DigestMethod::from_uri("urn:test:digest"),
        )]);
        let mut step = if incremental {
            dsig::sign_and_insert_incremental(&mut doc, parent, opts, &memory).unwrap()
        } else {
            dsig::sign_and_insert(&mut doc, parent, opts).unwrap()
        };
        let mut cpu = Cpu::default();
        let outcome = loop {
            match step {
                SignatureStep::Complete(_) => panic!("empty signature must fail"),
                SignatureStep::Crypto(CryptoRequest::Sign(req)) => break req.provide(Vec::new()),
                SignatureStep::Crypto(other) => step = cpu.answer(other).unwrap(),
            }
        };
        let error = outcome.expect_err("empty signature must return an error");
        assert_eq!(
            error.context(),
            Some("signature provider returned empty signature")
        );
    }
}

#[test]
fn signatures_outside_signed_info_remain_in_reference_bytes() {
    let mut doc = fixture("<target Id='t'/>", &reference("#t", ""));
    let signature = named(&doc, "Signature");
    doc.edit(signature).unwrap().append_events(
        StringEventReader::from_str(
            "<ds:Object xmlns:ds='http://www.w3.org/2000/09/xmldsig#' Id='nested'><ds:Signature/></ds:Object>",
        ),
    ).unwrap();
    doc.edit(named(&doc, "Reference"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("URI", "#nested")
        .unwrap();
    seal(&mut doc);
    let memory = GlobalPool::new();
    for incremental in [false, true] {
        let mut cpu = Cpu::default();
        let step = if incremental {
            dsig::verify_first_incremental(&doc, &memory).unwrap()
        } else {
            dsig::verify_first(&doc).unwrap()
        };
        assert!(cpu.drive(step).unwrap().is_valid());
        assert!(
            String::from_utf8(cpu.digests[0].1.clone())
                .unwrap()
                .contains("<ds:Signature>")
        );
    }
}
