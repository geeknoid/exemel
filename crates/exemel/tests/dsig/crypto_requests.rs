//! Resumable crypto requests, answered synchronously or from async services.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::legacy_dom::LegacyNavigatorExt;
use crate::support::algorithms::{HMAC_SHA1, SHA1};
use crate::support::hmac_sha1::{DIGEST, SIGNATURE, digest, drive, options, signature};
use core::future::poll_fn;
use core::pin::pin;
use core::task::{Context, Poll};
use exemel::Error;
use exemel::Position;
use exemel::Result;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions, sign, verify_all, verify_first,
};
use exemel::stream::adapters::StringEventReader;
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use std::task::Waker;

fn malformed_reference_document() -> Document {
    let doc = Document::parse(StringEventReader::from_str(
        "<root><item Id=\"x\">hello</item></root>",
    ))
    .unwrap();
    let signature = drive(
        sign(
            &doc,
            options().with_references(vec![SignReference::new(
                "#x",
                DigestMethod::from_uri(DIGEST),
            )]),
        )
        .unwrap(),
    )
    .unwrap();
    Document::parse(StringEventReader::from_str(
        &(format!(
            "<root><item Id=\"x\">hello</item>{}</root>",
            signature.to_xml().replace("URI=\"#x\"", "URI=\"#missing\"")
        )),
    ))
    .unwrap()
}

#[test]
fn raw_requests_have_exact_bytes_and_resume_without_repeating_work() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<root><item Id=\"x\">hello</item></root>",
    ))
    .unwrap();
    let options = options().with_references(vec![
        SignReference::new("#x", DigestMethod::from_uri(DIGEST)),
        SignReference::new("#x", DigestMethod::from_uri(DIGEST)),
    ]);
    let (completed, authenticated, signature_value) = {
        let step = sign(&doc, options.clone()).unwrap();
        drop(options);
        let SignatureStep::Crypto(CryptoRequest::Digest(first)) = step else {
            panic!("digest first")
        };
        assert_eq!(first.algorithm(), DIGEST);
        assert_eq!(first.data(), b"<item Id=\"x\">hello</item>");
        assert!(format!("{first:?}").contains("DigestRequest"));
        let digest_value = digest(first.data());
        let SignatureStep::Crypto(CryptoRequest::Digest(second)) =
            first.provide(digest_value.clone()).unwrap()
        else {
            panic!("exactly two digests")
        };
        assert_eq!(second.data(), b"<item Id=\"x\">hello</item>");
        let SignatureStep::Crypto(CryptoRequest::Sign(request)) =
            second.provide(digest_value).unwrap()
        else {
            panic!("sign after digests")
        };
        assert_eq!(request.algorithm(), SIGNATURE);
        let authenticated = request.data().to_vec();
        let signature_value = signature(request.data());
        let SignatureStep::Complete(completed) = request.provide(signature_value.clone()).unwrap()
        else {
            panic!("one signing answer must complete")
        };
        (completed, authenticated, signature_value)
    };
    assert_eq!(completed.signature_value(), signature_value);
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(parent)
        .unwrap()
        .append_events(StringEventReader::from_str(&completed.to_xml()))
        .unwrap();

    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = verify_first(&doc).unwrap() else {
        panic!("authenticate before reference work")
    };
    assert_eq!(request.data(), authenticated);
    assert_eq!(request.signature(), signature_value);
    assert_eq!(request.algorithm(), SIGNATURE);
    let verdict = drive(request.provide(true).unwrap()).unwrap();
    assert!(verdict.is_valid());
    assert_eq!(verdict.references().len(), 2);
}

#[test]
fn invalid_authentication_never_resolves_references_and_is_not_an_error() {
    let doc = malformed_reference_document();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = verify_first(&doc).unwrap() else {
        panic!("verification request")
    };
    let SignatureStep::Complete(verdict) = request.provide(false).unwrap() else {
        panic!("invalid authentication must not ask for a digest")
    };
    assert!(!verdict.is_valid());
    assert!(!verdict.signature_valid());
    assert!(!verdict.references_valid());
    assert_eq!(verdict.references(), []);

    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = verify_first(&doc).unwrap() else {
        panic!("verification request")
    };
    assert_eq!(
        request.provide(true).unwrap_err().context(),
        Some("Reference URI fragment does not match any element id")
    );
}

#[test]
fn caller_failures_are_preserved_separately_from_invalid_verdicts() {
    let doc = malformed_reference_document();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = verify_first(&doc).unwrap() else {
        panic!("verification request")
    };
    let error = Error::well_formedness(Position::START).with_context("hardware key unavailable");
    assert_eq!(
        request.fail(error).unwrap_err().context(),
        Some("hardware key unavailable")
    );

    let SignatureStep::Crypto(CryptoRequest::Digest(request)) = sign(&doc, options()).unwrap()
    else {
        panic!("digest request")
    };
    let error = Error::well_formedness(Position::START).with_context("digest device disconnected");
    assert_eq!(
        request.fail(error).unwrap_err().context(),
        Some("digest device disconnected")
    );
}

#[test]
fn digest_mismatch_completes_with_no_authenticated_coverage() {
    let mut doc = Document::parse(StringEventReader::from_str("<root>payload</root>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let signature = drive(dsig::sign_and_insert(&mut doc, root, options()).unwrap()).unwrap();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) =
        dsig::verify(NavigatorExt::node(&doc, signature).expect("retained source node")).unwrap()
    else {
        panic!("verification request")
    };
    let SignatureStep::Crypto(CryptoRequest::Digest(request)) = request.provide(true).unwrap()
    else {
        panic!("authenticated reference digest")
    };
    assert_eq!(request.data(), b"<root>payload</root>");
    let SignatureStep::Complete(verdict) = request.provide(vec![0]).unwrap() else {
        panic!("one digest completes the verdict")
    };
    assert!(verdict.signature_valid());
    assert!(!verdict.references_valid());
    assert!(!verdict.is_valid());
    assert!(!verdict.covers(root));
    assert_eq!(verdict.references(), []);
}

#[test]
fn dropping_a_request_releases_the_navigator_borrow() {
    let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let before = doc.to_xml_string().unwrap();
    drop(sign(&doc, options()).unwrap());
    assert_eq!(doc.to_xml_string().unwrap(), before);
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str("<after-cancellation/>"))
        .unwrap();
    assert_eq!(doc.child_elements(root).count(), 1);
}

#[test]
fn many_references_and_invalid_signatures_advance_iteratively() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let repeated =
        options().with_references(vec![
            SignReference::new("", DigestMethod::from_uri(DIGEST))
                .with_enveloped(true);
            1024
        ]);
    let completed = drive(sign(&doc, repeated).unwrap()).unwrap();
    assert_eq!(completed.references().len(), 1024);
    let external = completed
        .to_xml()
        .replace("URI=\"\"", "URI=\"urn:external\"");
    let all_external = Document::parse(StringEventReader::from_str(
        &(format!("<root>{external}</root>")),
    ))
    .unwrap();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) =
        verify_first(&all_external).unwrap()
    else {
        panic!("authentication first")
    };
    let SignatureStep::Complete(verdict) = request.provide(true).unwrap() else {
        panic!("external references do not request digests")
    };
    assert!(verdict.external_references_unresolved());
    assert!(!verdict.is_valid());
    assert_eq!(verdict.references(), []);
    let small = drive(sign(&doc, options()).unwrap()).unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        &(format!("<root>{}</root>", small.to_xml().repeat(128))),
    ))
    .unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    let configuration = dsig::VerificationOptions::new().with_max_signatures(128);
    for incremental in [false, true] {
        let rejected = if incremental {
            dsig::verify_all_incremental(&doc, &memory)
        } else {
            verify_all(&doc)
        };
        assert_eq!(
            rejected.err().unwrap().context(),
            Some("signature count exceeds 64")
        );
        let first = if incremental {
            dsig::verify_first_incremental(&doc, &memory).unwrap()
        } else {
            verify_first(&doc).unwrap()
        };
        let SignatureStep::Crypto(CryptoRequest::Verify(request)) = first else {
            panic!("verify_first must not count unrelated signatures")
        };
        let SignatureStep::Complete(verdict) = request.provide(false).unwrap() else {
            panic!("invalid first signature must not inspect later signatures")
        };
        assert!(!verdict.is_valid());
        let mut step = if incremental {
            dsig::verify_all_incremental_with_options(&doc, &configuration, &memory).unwrap()
        } else {
            dsig::verify_all_with_options(&doc, &configuration).unwrap()
        };
        let mut answers = 0;
        loop {
            match step {
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    answers += 1;
                    step = request.provide(false).unwrap();
                }
                SignatureStep::Complete(verdicts) => {
                    assert_eq!(answers, 128);
                    assert_eq!(verdicts.len(), 128);
                    assert!(verdicts.iter().all(|verdict| !verdict.is_valid()));
                    break;
                }
                SignatureStep::Crypto(_) => {
                    panic!("invalid signatures must never ask for digests")
                }
            }
        }
    }
}

async fn yield_once() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

fn mac(data: &[u8]) -> Hmac<Sha1> {
    let mut mac = Hmac::<Sha1>::new_from_slice(b"public async regression key")
        .expect("HMAC accepts this key");
    mac.update(data);
    mac
}

async fn digest_service(algorithm: &str, data: &[u8]) -> Vec<u8> {
    yield_once().await;
    assert_eq!(algorithm, SHA1);
    Sha1::digest(data).to_vec()
}

async fn signing_service(algorithm: &str, data: &[u8]) -> Vec<u8> {
    yield_once().await;
    assert_eq!(algorithm, HMAC_SHA1);
    mac(data).finalize().into_bytes().to_vec()
}

async fn verification_service(algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
    yield_once().await;
    assert_eq!(algorithm, HMAC_SHA1);
    mac(data).verify_slice(signature).is_ok()
}

async fn answer<T>(mut step: SignatureStep<'_, T>) -> Result<T> {
    loop {
        step = match step {
            SignatureStep::Complete(value) => return Ok(value),
            SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                let value = digest_service(request.algorithm(), request.data()).await;
                request.provide(value)?
            }
            SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                let value = signing_service(request.algorithm(), request.data()).await;
                request.provide(value)?
            }
            SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                let valid =
                    verification_service(request.algorithm(), request.data(), request.signature())
                        .await;
                request.provide(valid)?
            }
            SignatureStep::Crypto(
                CryptoRequest::DigestStart(_)
                | CryptoRequest::DigestUpdate(_)
                | CryptoRequest::DigestFinish(_),
            ) => panic!("navigator operations use one-shot crypto requests"),
        };
    }
}

fn complete<T>(future: impl Future<Output = Result<T>>) -> (T, usize) {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = pin!(future);
    for pending in 0..16 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return (value.expect("crypto operation completes"), pending);
        }
    }
    panic!("operation did not complete within the expected request count");
}

fn async_options() -> SigningOptions {
    SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(HMAC_SHA1),
    )
    .with_references(vec![SignReference::new("#p", DigestMethod::from_uri(SHA1))])
}

#[test]
fn signing_and_verification_suspend_with_borrowed_crypto_inputs() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><payload Id='p'>value</payload></r>",
    ))
    .expect("valid source");
    let (signature, sign_pending) = complete(answer(
        dsig::sign(&doc, async_options()).expect("signing starts"),
    ));
    assert_eq!(sign_pending, 2, "one digest and one signing service call");
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("root element");
    doc.edit(parent)
        .expect("root element")
        .append_events(StringEventReader::from_str(&signature.to_xml()))
        .expect("signature can be inserted");
    let (verdict, verify_pending) = complete(answer(
        dsig::verify_first(&doc).expect("verification starts"),
    ));
    assert_eq!(
        verify_pending, 2,
        "signature authentication precedes its digest"
    );
    assert!(verdict.is_valid());
    let payload = doc
        .child_elements(parent)
        .map(|element| element.as_node().handle())
        .next()
        .expect("payload element");
    assert!(verdict.covers(payload));
}

#[test]
fn dropping_a_pending_async_insert_leaves_source_nodes_unchanged() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><payload Id='p'>value</payload></r>",
    ))
    .expect("valid source");
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("root element");
    let nodes = doc
        .cursor_descendants(doc.root_handle().as_node())
        .collect::<Vec<_>>();
    {
        let options = async_options();
        let step =
            dsig::sign_and_insert(&mut doc, parent, options).expect("insertion signing starts");
        let mut future = pin!(answer(step));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
    };
    assert_eq!(
        doc.cursor_descendants(doc.root_handle().as_node())
            .collect::<Vec<_>>(),
        nodes
    );
    assert_eq!(doc.child_elements(parent).count(), 1);
}
