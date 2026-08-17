//! Signing and verification read straight from event readers.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test assertions"
)]

use crate::support::algorithms::{HMAC_SHA1, SHA1};
use crate::support::loading::{
    Crypto, KEY, PAYLOAD, document, events, memory, options, signed_xml,
};
use crate::support::reader_options;
use exemel::dom::NavigatorExt;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions, TransformBudget,
    VerificationOptions,
};
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{self, DtdPolicy, ReaderOptions};
use exemel::{Error, Position, Result};
use std::num::NonZeroUsize;
use std::rc::Rc;

struct Unread;

impl<'input> EventReader<'input> for Unread {
    fn next_event(&mut self) -> Option<Result<XmlEvent<'_, 'input>>> {
        panic!("authentication must succeed before reading any payload event")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OmittedMarker {
    None,
    Start,
    End,
}

struct FaultyReader {
    source: StringEventReader<'static>,
    omit_marker: OmittedMarker,
    failure: Option<Error>,
    failed: bool,
    reached_eof: bool,
}

impl EventReader<'static> for FaultyReader {
    fn next_event(&mut self) -> Option<Result<XmlEvent<'_, 'static>>> {
        assert!(!self.failed, "must stop at the first reader error");
        if self.omit_marker == OmittedMarker::Start {
            self.omit_marker = OmittedMarker::None;
            let first = self.source.next_event().unwrap().unwrap();
            assert!(matches!(first.kind(), EventKind::StartDocument { .. }));
        }
        let next = self.source.next_event();
        let next = match next {
            Some(Ok(event))
                if self.omit_marker == OmittedMarker::End
                    && matches!(event.kind(), EventKind::EndDocument) =>
            {
                self.failure.take().map(Err)
            }
            None => {
                self.reached_eof = true;
                self.failure.take().map(Err)
            }
            event => event,
        };
        self.failed = matches!(next, Some(Err(_)));
        next
    }
}

#[test]
fn roundtrip_keeps_exact_document_coverage_and_borrowed_crypto() {
    let key = KEY.to_vec();
    let mut crypto = Crypto::new(&key);
    let calls = Rc::clone(&crypto.calls);
    let doc = document(signed_xml(&mut crypto, 1)).unwrap();
    let verification = crypto.drive(dsig::verify_first(&doc).unwrap()).unwrap();
    assert!(verification.is_valid());
    let claim = doc.element_by_id("claim").unwrap().handle();
    assert!(verification.covers(claim.into()));
    assert!(doc.node(verification.signature()).is_ok());
    let cloned = doc.clone_deep().unwrap();
    let other_claim = cloned.element_by_id("claim").unwrap().handle();
    assert!(!verification.covers(other_claim.into()));
    assert!(cloned.node(verification.signature()).is_err());
    assert!(calls.get() >= 4);
}

#[test]
fn tampering_is_an_invalid_verdict_not_an_error() {
    let mut crypto = Crypto::new(KEY);
    let xml = signed_xml(&mut crypto, 1);
    let changed = document(xml.replace("hello", "tampered")).unwrap();
    let verdict = crypto.drive(dsig::verify_first(&changed).unwrap()).unwrap();
    assert!(!verdict.is_valid());
    assert!(verdict.signature_valid());
    assert!(!verdict.references_valid());
    assert_eq!(verdict.references(), []);
    let claim = changed.element_by_id("claim").unwrap().handle();
    assert!(!verdict.covers(claim.into()));

    let mut wrong_key = Crypto::new(b"a different caller-selected key");
    let doc = document(xml).unwrap();
    let verdict = wrong_key.drive(dsig::verify_first(&doc).unwrap()).unwrap();
    assert!(!verdict.signature_valid());
    assert_eq!(wrong_key.calls.get(), 1);
}

#[test]
fn all_signatures_preserve_order_and_missing_signatures_error() {
    let mut crypto = Crypto::new(KEY);
    let xml = signed_xml(&mut crypto, 2);
    let doc = document(&xml).unwrap();
    let verdicts = crypto.drive(dsig::verify_all(&doc).unwrap()).unwrap();
    assert_eq!(verdicts.len(), 2);
    assert!(verdicts.iter().all(dsig::Verification::is_valid));
    assert_ne!(verdicts[0].signature(), verdicts[1].signature());
    let mut other = Crypto::new(b"untrusted key");
    let payload = document(PAYLOAD).unwrap();
    let foreign = other
        .drive(dsig::sign(&payload, options()).unwrap())
        .unwrap();
    let doc = document(xml.replace("<root>", &format!("<root>{}", foreign.to_xml()))).unwrap();
    let verdicts = crypto.drive(dsig::verify_all(&doc).unwrap()).unwrap();
    assert_eq!(verdicts.len(), 3);
    assert!(!verdicts[0].is_valid());
    assert!(verdicts[1..].iter().all(dsig::Verification::is_valid));
    assert!(dsig::verify_first(&payload).is_err());
    assert!(dsig::verify_all(&payload).is_err());
}

#[test]
fn operation_options_and_crypto_errors_are_preserved() {
    let mut crypto = Crypto::new(KEY);
    let xml = signed_xml(&mut crypto, 1);
    let doc = document(&xml).unwrap();
    let error = Error::invalid_state(Position::new(71, 5, 9)).with_context("caller failure");
    let received = match dsig::verify_first(&doc).unwrap() {
        SignatureStep::Crypto(CryptoRequest::Verify(request)) => request.fail(error.clone()),
        _ => panic!("authentication must be first"),
    }
    .unwrap_err();
    assert_eq!(received, error);
    let budget = VerificationOptions::new().with_transform_budget(TransformBudget::new(0));
    assert!(
        dsig::verify_first_with_options(&doc, &budget)
            .and_then(|step| crypto.drive(step))
            .is_err()
    );
    assert!(
        dsig::verify_all_with_options(&doc, &budget)
            .and_then(|step| crypto.drive(step))
            .is_err()
    );
    let payload = document(PAYLOAD).unwrap();
    let unapproved = options().with_signature_method(SignatureMethod::RsaSha256);
    let error = dsig::sign(&payload, unapproved)
        .and_then(|step| crypto.drive(step))
        .unwrap_err();
    assert_eq!(error.context(), Some("caller rejected algorithm"));
    let malformed = document(xml.replace(HMAC_SHA1, "urn:not-approved")).unwrap();
    assert!(
        dsig::verify_first(&malformed)
            .and_then(|step| crypto.drive(step))
            .is_err()
    );
}

#[test]
fn placement_is_never_invented_or_transplanted() {
    let mut crypto = Crypto::new(KEY);
    let unspecified = SigningOptions::new(
        CanonicalizationMethod::C14n10,
        SignatureMethod::from_uri(HMAC_SHA1),
    )
    .with_references(options().references().to_vec());
    let payload = document(PAYLOAD).unwrap();
    assert!(dsig::sign(&payload, unspecified.clone()).is_err());
    let detached = unspecified.with_detached_signature();
    assert!(
        dsig::sign(&payload, detached)
            .and_then(|step| crypto.drive(step))
            .is_ok()
    );
    let doc = document(signed_xml(&mut crypto, 1)).unwrap();
    let parent = doc.document_element().unwrap().handle();
    let foreign = options().with_signature_parent(parent.into());
    assert!(dsig::sign(&payload, foreign.clone()).is_err());
    assert!(
        dsig::sign_reader(
            events(PAYLOAD),
            &foreign,
            &mut |r| crypto.answer(r),
            &memory()
        )
        .is_err()
    );
}

#[test]
fn dtds_and_external_resources_are_never_silently_omitted() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    for dtd in [
        "<!DOCTYPE root>",
        "<!DOCTYPE root [<!ENTITY value 'hello'>]>",
        "<!DOCTYPE root SYSTEM 'file:///unavailable-dsig-loading.dtd'>",
        "<!DOCTYPE root [<!ENTITY value SYSTEM 'https://example.invalid/value'>]>",
    ] {
        let payload = format!("{dtd}{PAYLOAD}");
        assert!(document(&payload).is_err());
        assert!(
            dsig::sign_reader(
                events(&payload),
                &options(),
                &mut |r| crypto.answer(r),
                &memory()
            )
            .is_err()
        );
        assert!(
            compiled
                .verify_reader(events(&payload), &mut |r| crypto.answer(r), &memory())
                .is_err()
        );
        assert!(document(format!("{dtd}{}", signature.to_xml())).is_err());
    }
    let external = options().with_references(vec![SignReference::new(
        "https://example.invalid/payload",
        DigestMethod::from_uri(SHA1),
    )]);
    let doc = document(PAYLOAD).unwrap();
    assert!(
        dsig::sign(&doc, external.clone())
            .and_then(|step| crypto.drive(step))
            .is_err()
    );
    assert!(
        dsig::sign_reader(
            events(PAYLOAD),
            &external,
            &mut |r| crypto.answer(r),
            &memory()
        )
        .is_err()
    );
}

#[test]
fn readers_reject_doctype_events_even_from_a_permissive_producer() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let payload = format!("<!DOCTYPE root>{PAYLOAD}");
    let permissive = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
    let error = dsig::sign_reader(
        stream::adapters::StringEventReader::from_str_with_options(&payload, &permissive),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap_err();
    assert_eq!(
        error.context(),
        Some("signature readers require DTD prohibition")
    );
    let error = compiled
        .verify_reader(
            stream::adapters::StringEventReader::from_str_with_options(&payload, &permissive),
            &mut |r| crypto.answer(r),
            &memory(),
        )
        .unwrap_err();
    assert_eq!(
        error.context(),
        Some("signature readers require DTD prohibition")
    );
}

#[test]
fn streaming_roundtrip_matches_collected_signing_and_bounds_updates() {
    let mut crypto = Crypto::new(KEY);
    let options = options().with_output_chunk_size(NonZeroUsize::new(7).unwrap());
    let payload = PAYLOAD.replace("hello", &"hello".repeat(500));
    let signature = dsig::sign_reader(
        events(&payload),
        &options,
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    assert!(crypto.starts > 0);
    assert_eq!(crypto.starts, crypto.finishes);
    assert!(crypto.hashes.is_empty());
    assert!(crypto.max_update <= 7);
    let doc = document(&payload).unwrap();
    let collected = crypto.drive(dsig::sign(&doc, options).unwrap()).unwrap();
    assert_eq!(signature.to_xml(), collected.to_xml());
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap())
        .unwrap()
        .with_output_chunk_size(NonZeroUsize::new(7).unwrap());
    let verdict = compiled
        .verify_reader(events(&payload), &mut |r| crypto.answer(r), &memory())
        .unwrap();
    assert!(verdict.is_valid());
    assert_eq!(verdict.references().len(), 1);
    assert_eq!(verdict.references()[0].uri(), "#claim");
    assert!(verdict.references()[0].start_event() < verdict.references()[0].end_event());
    let tampered = payload.replace("hello", "changed");
    let verdict = compiled
        .verify_reader(events(&tampered), &mut |r| crypto.answer(r), &memory())
        .unwrap();
    assert!(!verdict.is_valid());
    assert!(verdict.signature_valid());
    assert_eq!(verdict.references(), []);
    assert_eq!(crypto.starts, crypto.finishes);
    assert!(crypto.hashes.is_empty());
}

#[test]
fn streaming_initial_authentication_failure_skips_payload_and_digests() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let mut wrong_key = Crypto::new(b"wrong trusted key");
    let verdict = compiled
        .verify_reader(Unread, &mut |r| wrong_key.answer(r), &memory())
        .unwrap();
    assert!(!verdict.is_valid());
    assert!(!verdict.signature_valid());
    assert_eq!(verdict.references(), []);
    assert_eq!(wrong_key.starts, 0);
    assert_eq!(wrong_key.calls.get(), 1);
    let error = Error::invalid_state(Position::new(90, 7, 2)).with_context("remote crypto failed");
    let received = compiled
        .verify_reader(
            Unread,
            &mut |request| match request {
                CryptoRequest::Verify(request) => request.fail(error.clone()),
                _ => panic!("must authenticate before digesting"),
            },
            &memory(),
        )
        .unwrap_err();
    assert_eq!(received, error);
}

#[test]
fn borrowed_erased_and_dom_readers_match_and_consume_to_eof() {
    let mut crypto = Crypto::new(KEY);
    let mut reader = events(PAYLOAD);
    let signature = dsig::sign_reader(
        &mut reader,
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    assert!(reader.next_event().is_none());
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let mut reader = events(PAYLOAD);
    let erased: &mut dyn EventReader<'_> = &mut reader;
    let verdict = compiled
        .verify_reader(erased, &mut |r| crypto.answer(r), &memory())
        .unwrap();
    assert!(verdict.is_valid());
    assert!(reader.next_event().is_none());
    let mut reader = events(PAYLOAD);
    let erased: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(
        dsig::sign_reader(erased, &options(), &mut |r| crypto.answer(r), &memory())
            .unwrap()
            .to_xml(),
        signature.to_xml()
    );
    assert!(reader.next_event().is_none());
    let doc = document(PAYLOAD).unwrap();
    assert_eq!(
        dsig::sign_reader(
            doc.events(),
            &options(),
            &mut |r| crypto.answer(r),
            &memory()
        )
        .unwrap()
        .to_xml(),
        signature.to_xml()
    );
    let dom_verdict = compiled
        .verify_reader(doc.events(), &mut |r| crypto.answer(r), &memory())
        .unwrap();
    assert!(dom_verdict.is_valid());
    assert_eq!(dom_verdict.references(), verdict.references());
}

#[test]
fn custom_readers_require_markers_eof_and_preserve_late_errors() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let expected = Error::cancelled(Position::new(17, 3, 5)).with_context("reader stopped");
    for (omit_marker, failure) in [
        (OmittedMarker::None, None),
        (OmittedMarker::Start, None),
        (OmittedMarker::End, None),
        (OmittedMarker::End, Some(expected.clone())),
        (OmittedMarker::None, Some(expected)),
    ] {
        for signing in [false, true] {
            let mut reader = FaultyReader {
                source: events(PAYLOAD),
                omit_marker,
                failure: failure.clone(),
                failed: false,
                reached_eof: false,
            };
            let result = if signing {
                dsig::sign_reader(
                    &mut reader,
                    &options(),
                    &mut |r| crypto.answer(r),
                    &memory(),
                )
                .map(|_| ())
            } else {
                compiled
                    .verify_reader(&mut reader, &mut |r| crypto.answer(r), &memory())
                    .map(|v| assert!(v.is_valid()))
            };
            if let Some(expected) = &failure {
                assert_eq!(&result.unwrap_err(), expected);
                assert!(reader.failed);
            } else if omit_marker != OmittedMarker::None {
                assert!(result.is_err());
            } else {
                result.unwrap();
                assert!(reader.reached_eof);
            }
            crypto.hashes.clear();
        }
    }
}

#[test]
fn streaming_rejects_incomplete_trailing_and_malformed_payloads() {
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    for payload in [
        String::new(),
        PAYLOAD.replace("</root>", ""),
        PAYLOAD.replace("</claim>", "</wrong>"),
        format!("{PAYLOAD}<extra/>"),
        format!("{PAYLOAD}not-whitespace"),
        format!("{PAYLOAD}<!--unfinished"),
        "<root/>".into(),
    ] {
        assert!(
            compiled
                .verify_reader(events(&payload), &mut |r| crypto.answer(r), &memory())
                .is_err()
        );
        crypto.hashes.clear();
        assert!(
            dsig::sign_reader(
                events(&payload),
                &options(),
                &mut |r| crypto.answer(r),
                &memory()
            )
            .is_err()
        );
        crypto.hashes.clear();
        assert!(
            document(&payload)
                .and_then(|doc| dsig::sign(&doc, options()).and_then(|step| crypto.drive(step)))
                .is_err()
        );
    }
}

#[test]
fn caller_cleans_digest_contexts_after_parser_or_callback_failure() {
    let mut crypto = Crypto::new(KEY);
    let broken = "<root><claim xml:id=\"claim\">unfinished";
    assert!(
        dsig::sign_reader(
            events(broken),
            &options(),
            &mut |r| crypto.answer(r),
            &memory()
        )
        .is_err()
    );
    assert!(!crypto.hashes.is_empty());
    crypto.hashes.clear();
    let error = Error::invalid_state(Position::new(123, 4, 5)).with_context("digest update failed");
    let received = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |request| match request {
            CryptoRequest::DigestUpdate(request) => request.fail(error.clone()),
            other => crypto.answer(other),
        },
        &memory(),
    )
    .unwrap_err();
    assert_eq!(received, error);
    assert!(!crypto.hashes.is_empty());
    crypto.hashes.clear();
    assert!(
        dsig::sign_reader(
            events(PAYLOAD),
            &options(),
            &mut |r| crypto.answer(r),
            &memory()
        )
        .is_ok()
    );
    assert!(crypto.hashes.is_empty());
}

#[test]
fn callbacks_cannot_discard_requests_and_report_completion() {
    let error = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |_| Ok(SignatureStep::Complete(())),
        &memory(),
    )
    .unwrap_err();
    assert_eq!(
        error.context(),
        Some("crypto callback did not resume its request")
    );
    let mut crypto = Crypto::new(KEY);
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    let error = compiled
        .verify_reader(Unread, &mut |_| Ok(SignatureStep::Complete(())), &memory())
        .unwrap_err();
    assert_eq!(
        error.context(),
        Some("crypto callback did not resume its request")
    );
}

#[test]
fn parser_limits_and_streaming_profile_remain_enforced() {
    let mut crypto = Crypto::new(KEY);
    let reader = reader_options().with_max_document_size(10);
    assert!(
        dsig::sign_reader(
            stream::adapters::StringEventReader::from_str_with_options(PAYLOAD, &reader),
            &options(),
            &mut |r| crypto.answer(r),
            &memory()
        )
        .is_err()
    );
    crypto.hashes.clear();
    let xml = signed_xml(&mut crypto, 1);
    assert!(SignatureForStreaming::compile(document(&xml).unwrap()).is_err());
    let signature = dsig::sign_reader(
        events(PAYLOAD),
        &options(),
        &mut |r| crypto.answer(r),
        &memory(),
    )
    .unwrap();
    let compiled = SignatureForStreaming::compile(document(signature.to_xml()).unwrap()).unwrap();
    assert!(
        compiled
            .verify_reader(
                stream::adapters::StringEventReader::from_str_with_options(PAYLOAD, &reader),
                &mut |r| crypto.answer(r),
                &memory()
            )
            .is_err()
    );
    crypto.hashes.clear();
    let enveloped = options().with_references(vec![
        SignReference::new("#claim", DigestMethod::from_uri(SHA1)).with_enveloped(true),
    ]);
    assert!(dsig::sign_reader(Unread, &enveloped, &mut |r| crypto.answer(r), &memory()).is_err());
}
