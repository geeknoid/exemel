//! Signing options and the signatures they produce.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::c14n_collected::CollectCanonicalization as _;

use crate::dsig_crypto::{CryptoProvider, sign, verify_first};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
    C14N_EXCLUSIVE_COMMENTS, DIGEST_SHA256, SIGNATURE_ECDSA_SHA256,
};
use crate::support::hash;
use crate::support::mock_crypto::{
    MockCrypto, RejectVerifyCrypto, RejectingCrypto, SHA, SIG, StrictFnvCrypto,
    XmlDsig11MockCrypto, fnv1a, options,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use core::cell::Cell;
use core::fmt;
use core::iter;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dsig;
use exemel::dsig::SignatureStep;
use exemel::dsig::{
    CanonicalizationMethod, DerEncodedKeyValue, DigestMethod, DsaKeyValue, KeyInfo, KeyInfoItem,
    KeyInfoReference, KeyValue, ManifestReference, ManifestVerification, RetrievalMethod,
    RsaKeyValue, SignReference, SignatureMethod, SignedReference, SigningOptions, Verification,
    X509Data, X509DataItem, X509Digest,
};
use exemel::stream::adapters::StringEventReader;
use std::hash::Hash;

#[test]
fn reference_and_sign_option_accessors_report_configured_values() {
    let reference = SignReference::new("#before", DigestMethod::from_uri("urn:digest:before"))
        .with_uri("#payload")
        .with_enveloped(true)
        .with_digest_method(DigestMethod::from_uri("urn:digest:after"))
        .with_canonicalization_method(CanonicalizationMethod::Exclusive);
    assert_eq!(reference.uri(), "#payload");
    assert!(reference.enveloped());
    assert_eq!(reference.digest_method().as_str(), "urn:digest:after");
    assert_eq!(
        reference.canonicalization_method(),
        CanonicalizationMethod::Exclusive
    );

    let mut key_info = KeyInfo::new();
    key_info.push_key_name("signing-key");
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:signature"))
        .with_references(vec![reference])
        .with_key_info(Some(key_info.clone()));
    assert_eq!(
        options.canonicalization_method(),
        Some(CanonicalizationMethod::C14n10)
    );
    assert_eq!(
        options.signature_method().unwrap().as_str(),
        "urn:signature"
    );
    assert_eq!(options.references().len(), 1);
    assert_eq!(options.key_info(), Some(&key_info));
}

#[test]
fn enveloped_signature_round_trips() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>hello world</data></doc>",
    ))
    .unwrap();
    let sig_xml = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap();
    let signed = format!("<doc><data>hello world</data>{sig_xml}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let result = verify_first(&signed_doc, &MockCrypto).unwrap();
    assert!(result.signature_valid(), "signature mismatch");
    assert!(result.references_valid(), "reference digest mismatch");
    assert!(result.is_valid());
}

#[test]
fn inclusive_enveloped_signature_round_trips_under_inherited_context() {
    for method in [C14N_1_0, C14N_1_1] {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<doc xmlns:extra="urn:x" xml:lang="en"><data>hello world</data></doc>"#,
        ))
        .unwrap();
        let opts = options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .with_canonicalization_method(CanonicalizationMethod::try_from(method).unwrap());
        let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
        let signed = format!(
            r#"<doc xmlns:extra="urn:x" xml:lang="en"><data>hello world</data>{sig_xml}</doc>"#
        );
        let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
        let result = verify_first(&signed_doc, &MockCrypto).unwrap();
        assert!(result.is_valid(), "{method}: {result:?}");
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_source_matches_mutable_document() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<doc xmlns:extra="urn:x" xml:lang="en"><data id="p">payload</data></doc>"#,
    ))
    .unwrap();
    let read_only = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    for method in [C14N_1_0, C14N_EXCLUSIVE] {
        let options_for = |parent| {
            SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::try_from(method).unwrap())
                .with_signature_method(SignatureMethod::from_uri(SIG))
                .with_references(vec![SignReference::new("#p", DigestMethod::from_uri(SHA))])
                .with_signature_parent(parent)
        };
        let options = options_for(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
        let ro_options = options_for(
            read_only
                .cursor_first_child(read_only.root_handle().as_node())
                .unwrap(),
        );
        assert_eq!(
            sign(&read_only, &ro_options, &MockCrypto).unwrap(),
            sign(&doc, &options, &MockCrypto).unwrap()
        );

        let detached = options.with_detached_signature();
        let ro_detached = ro_options.with_detached_signature();
        assert_eq!(
            sign(&read_only, &ro_detached, &MockCrypto).unwrap(),
            sign(&doc, &detached, &MockCrypto).unwrap()
        );
    }
}

#[test]
fn detached_inclusive_signature_signs_standalone_signed_info() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<doc xmlns:extra="urn:x" xml:lang="en"><data id="p">payload</data></doc>"#,
    ))
    .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new("#p", DigestMethod::from_uri(SHA))])
        .with_detached_signature();

    let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
    let sig_doc = Document::parse(StringEventReader::from_str(&sig_xml)).unwrap();
    let sig = sig_doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let signed_info = sig_doc
        .child_elements(sig)
        .map(|element| element.as_node().handle())
        .find(|&n| sig_doc.local_name(n) == Some("SignedInfo"))
        .unwrap();
    let standalone_octets = (CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml10)
        .build())
    .collect_subtree(NavigatorExt::node(&sig_doc, signed_info).expect("retained source node"))
    .into_bytes();
    let start = sig_xml.find("<ds:SignatureValue>").unwrap() + "<ds:SignatureValue>".len();
    let end = sig_xml.find("</ds:SignatureValue>").unwrap();
    let signature_value = &sig_xml[start..end];

    assert_eq!(signature_value, STANDARD.encode(fnv1a(&standalone_octets)));
}

#[test]
fn xmldsig11_sha256_ecdsa_round_trips() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>hello xml signature 1.1</data></doc>",
    ))
    .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::EcdsaSha256)
        .with_references(vec![
            SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
        ])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &opts, &XmlDsig11MockCrypto).unwrap();
    assert!(sig_xml.contains(DIGEST_SHA256));
    assert!(sig_xml.contains(SIGNATURE_ECDSA_SHA256));

    let signed = format!("<doc><data>hello xml signature 1.1</data>{sig_xml}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let result = verify_first(&signed_doc, &XmlDsig11MockCrypto).unwrap();
    assert!(result.signature_valid());
    assert!(result.references_valid());
    assert!(result.is_valid());
}

#[test]
fn multiple_references_c14n_variants_and_escaped_key_info_round_trip() {
    let doc = Document::parse(StringEventReader::from_str(r#"<root><payload id="a" z="1">alpha</payload><payload Id="b"><v>beta</v></payload></root>"#))
    .unwrap();
    let mut key_info = KeyInfo::new();
    key_info.push_x509_data(X509Data::new(vec![X509DataItem::Digest(X509Digest::new(
        DigestMethod::from_uri("urn:test:&<>\""),
        vec![0, 1, 2],
    ))]));
    key_info.push_key_info_reference(KeyInfoReference::new("#key&<>\""));
    let ref_a = SignReference::new("#a", DigestMethod::Sha224)
        .with_canonicalization_method(CanonicalizationMethod::Exclusive);
    let ref_b = SignReference::new("#b", DigestMethod::Sha512)
        .with_canonicalization_method(CanonicalizationMethod::C14n11);
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n11)
        .with_signature_method(SignatureMethod::from_uri("urn:sig:&<>\""))
        .with_references([ref_a, ref_b].into_iter().rev())
        .with_key_info(Some(key_info.clone()))
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let digests = [DigestMethod::Sha224.as_str(), DigestMethod::Sha512.as_str()];
    let escaped_crypto = StrictFnvCrypto::new(&digests, &["urn:sig:&<>\""]);
    let sig_xml = sign(&doc, &opts, &escaped_crypto).unwrap();
    // Attribute values are escaped by Canonical XML's rules, which leave `>` literal — the
    // emitted SignedInfo is signed as written, so it must match what canonicalizing it produces.
    assert!(sig_xml.contains("urn:test:&amp;&lt;>&quot;"), "{sig_xml}");
    assert!(sig_xml.contains("#key&amp;&lt;>&quot;"), "{sig_xml}");
    assert!(sig_xml.contains(C14N_EXCLUSIVE));
    assert!(sig_xml.contains(C14N_1_1));

    let signed = format!(
        r#"<root><payload id="a" z="1">alpha</payload><payload Id="b"><v>beta</v></payload>{sig_xml}</root>"#
    );
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    assert!(sig_xml.contains("<ds:KeyInfo"));
    let verification = verify_first(&signed_doc, &escaped_crypto).unwrap();
    assert!(verification.is_valid(), "{verification:?}");
    assert_eq!(
        verification
            .references()
            .iter()
            .map(SignedReference::uri)
            .collect::<Vec<_>>(),
        ["#b", "#a"]
    );
}

#[test]
fn sign_rejects_invalid_inputs_and_unsupported_provider_algorithms() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data id=\"p\">x</data></doc>",
    ))
    .unwrap();
    let no_refs = options(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .with_references(iter::empty());
    let err = sign(&doc, &no_refs, &MockCrypto).expect_err("signing requires a Reference");
    assert_eq!(err.context(), Some("sign requires at least one reference"));

    let external = options(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .with_references(vec![SignReference::new(
        "https://example.invalid/data",
        DigestMethod::from_uri(SHA),
    )]);
    let external_err =
        sign(&doc, &external, &MockCrypto).expect_err("external references are unsupported");
    assert_eq!(
        external_err.context(),
        Some("external Reference URIs are not supported"),
        "external (non-fragment) URI must be rejected as external, not as a bad fragment",
    );

    let missing_id = options(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .with_references(vec![SignReference::new(
        "#missing",
        DigestMethod::from_uri(SHA),
    )]);
    let err = sign(&doc, &missing_id, &MockCrypto).expect_err("missing id must fail");
    assert_eq!(
        err.context(),
        Some("Reference URI fragment does not match any element id")
    );

    assert_eq!(
        CanonicalizationMethod::try_from("urn:unsupported-c14n")
            .unwrap_err()
            .context(),
        Some("unsupported canonicalization algorithm")
    );
    assert_eq!(
        CanonicalizationMethod::try_from("urn:bad-c14n")
            .unwrap_err()
            .context(),
        Some("unsupported canonicalization algorithm")
    );

    let no_placement = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new("#p", DigestMethod::from_uri(SHA))]);
    let placement_err =
        sign(&doc, &no_placement, &MockCrypto).expect_err("inclusive c14n needs placement");
    assert_eq!(
        placement_err.context(),
        Some(
            "inclusive SignedInfo canonicalization requires setting the signature parent or using exclusive canonicalization",
        ),
    );

    let err = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &RejectingCrypto,
    )
    .expect_err("unsupported digest method");
    assert_eq!(
        err.context(),
        Some("crypto provider does not implement the DigestMethod")
    );
    let err = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &RejectVerifyCrypto,
    )
    .expect_err("unsupported signature method");
    assert_eq!(
        err.context(),
        Some("crypto provider could not sign (unsupported SignatureMethod?)")
    );
}

#[test]
fn exclusive_signing_needs_no_placement() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="p">payload</data></doc>"#,
    ))
    .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![
            SignReference::new("#p", DigestMethod::from_uri(SHA))
                .with_canonicalization_method(CanonicalizationMethod::Exclusive),
        ]);

    let signature = sign(&doc, &options, &MockCrypto).expect("exclusive signing is standalone");
    assert!(signature.contains(&format!(
        r#"<ds:CanonicalizationMethod Algorithm="{C14N_EXCLUSIVE}">"#
    )));
}

/// A signature must verify against the implementation that produced it for *every* canonicalization
/// algorithm, including the `#WithComments` variants, over content that actually contains a comment.
///
/// The two sides derive the node-set differently: the reference *form* decides whether comment
/// nodes are in scope (a null or bare-name reference omits them), while the algorithm decides
/// whether an in-scope comment is emitted. Taking only the algorithm into account at signing time
/// digests a comment the verifier will not, so the round trip fails on the `#WithComments` rows.
#[test]
fn every_canonicalization_algorithm_round_trips_over_content_with_a_comment() {
    for c14n in [
        C14N_1_0,
        C14N_1_0_COMMENTS,
        C14N_1_1,
        C14N_1_1_COMMENTS,
        C14N_EXCLUSIVE,
        C14N_EXCLUSIVE_COMMENTS,
    ] {
        for uri in ["", "#d1"] {
            let body = r#"<d id="d1"><!-- a comment --><v>1</v></d>"#;
            let doc = Document::parse(StringEventReader::from_str(&(format!("<doc>{body}</doc>"))))
                .unwrap();
            let reference = SignReference::new(uri, DigestMethod::from_uri(SHA))
                .with_enveloped(true)
                .with_canonicalization_method(CanonicalizationMethod::try_from(c14n).unwrap());
            let opts = SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::C14n10)
                .with_signature_method(SignatureMethod::from_uri(SIG))
                .with_references(vec![reference])
                .with_signature_parent(
                    doc.document_element_handle()
                        .map(ElementHandle::as_node)
                        .unwrap(),
                );
            let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
            let signed_doc = Document::parse(StringEventReader::from_str(
                &(format!("<doc>{body}{sig_xml}</doc>")),
            ))
            .unwrap();
            assert!(
                verify_first(&signed_doc, &MockCrypto).unwrap().is_valid(),
                "round trip failed for algorithm {c14n} with URI {uri:?}"
            );
        }
    }
}

#[test]
fn value_types_support_equality_and_hashing_without_fabricating_verdict_defaults() {
    fn assert_value<T: Clone + fmt::Debug + Eq + Hash>() {}
    assert_value::<CanonicalizationMethod>();
    assert_value::<DigestMethod>();
    assert_value::<SignatureMethod>();
    assert_value::<SignReference>();
    assert_value::<SigningOptions>();
    assert_value::<KeyInfo>();
    assert_value::<KeyInfoItem>();
    assert_value::<KeyValue>();
    assert_value::<RsaKeyValue>();
    assert_value::<DsaKeyValue>();
    assert_value::<DerEncodedKeyValue>();
    assert_value::<KeyInfoReference>();
    assert_value::<RetrievalMethod>();
    assert_value::<X509Data>();
    assert_value::<X509DataItem>();
    assert_value::<X509Digest>();
    assert_value::<SignedReference>();
    assert_value::<Verification>();
    assert_value::<ManifestReference>();
    assert_value::<ManifestVerification>();
    let options = SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::RsaSha256,
    )
    .with_references(vec![SignReference::new("", DigestMethod::Sha256)]);
    assert_eq!(options, options.clone());
    assert_eq!(hash(&options), hash(&options.clone()));
    assert_ne!(
        options
            .clone()
            .with_signature_method(SignatureMethod::RsaSha384),
        options
    );
}

#[test]
fn accessors_preserve_typed_algorithms_and_unset_placement() {
    let defaults = SigningOptions::default();
    assert_eq!(defaults.canonicalization_method(), None);
    assert_eq!(defaults.signature_method(), None);
    assert_eq!(defaults.signature_parent(), None);
    assert!(!defaults.detached_signature());

    let reference = SignReference::new(String::from("#first"), DigestMethod::Sha256)
        .with_uri(String::from("#second"))
        .with_canonicalization_method(CanonicalizationMethod::C14n11);
    assert_eq!(reference.uri(), "#second");
    assert_eq!(reference.digest_method(), &DigestMethod::Sha256);
    assert_eq!(
        reference.canonicalization_method(),
        CanonicalizationMethod::C14n11
    );
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let options = SigningOptions::new(CanonicalizationMethod::C14n10, SignatureMethod::RsaSha256)
        .with_signature_parent(root);
    assert_eq!(
        options.canonicalization_method(),
        Some(CanonicalizationMethod::C14n10)
    );
    assert_eq!(
        options.signature_method(),
        Some(&SignatureMethod::RsaSha256)
    );
    assert_eq!(options.signature_parent(), Some(root));
    assert!(!options.detached_signature());
    let detached = options.with_detached_signature();
    assert_eq!(detached.signature_parent(), None);
    assert!(detached.detached_signature());
    let inserted = detached.with_signature_parent(root);
    assert_eq!(inserted.signature_parent(), Some(root));
    assert!(!inserted.detached_signature());
}

#[test]
fn incomplete_signing_configuration_fails_before_any_provider_call() {
    struct CountingProvider(Cell<usize>);
    impl CryptoProvider for CountingProvider {
        fn digest(&self, _: &str, _: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(vec![1])
        }
        fn verify(&self, _: &str, _: &[u8], _: &[u8]) -> bool {
            self.0.set(self.0.get() + 1);
            false
        }
        fn sign(&self, _: &str, _: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(vec![2])
        }
    }
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let provider = CountingProvider(Cell::new(0));
    let reference = SignReference::new("", DigestMethod::Sha256);
    for (options, message) in [
        (SigningOptions::default(), "at least one reference"),
        (
            SigningOptions::default().with_references(vec![reference.clone()]),
            "canonicalization method",
        ),
        (
            SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::Exclusive)
                .with_references(vec![reference.clone()]),
            "signature method",
        ),
        (
            SigningOptions::new(CanonicalizationMethod::C14n10, SignatureMethod::RsaSha256)
                .with_references(vec![reference]),
            "signature parent",
        ),
    ] {
        let error = sign(&doc, &options, &provider).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        assert_eq!(provider.0.get(), 0);
    }
}

fn drive_sign_with_empty<T: fmt::Debug>(
    mut step: SignatureStep<'_, T>,
    empty_digest: bool,
) -> Error {
    use exemel::dsig::CryptoRequest;
    loop {
        match step {
            SignatureStep::Crypto(CryptoRequest::Digest(r)) if empty_digest => {
                return r.provide(Vec::new()).unwrap_err();
            }
            SignatureStep::Crypto(CryptoRequest::Digest(r)) => {
                step = r.provide(vec![1, 2, 3]).unwrap();
            }
            SignatureStep::Crypto(CryptoRequest::DigestStart(r)) => {
                step = r.provide(()).unwrap();
            }
            SignatureStep::Crypto(CryptoRequest::DigestUpdate(r)) => {
                step = r.provide(()).unwrap();
            }
            SignatureStep::Crypto(CryptoRequest::DigestFinish(r)) if empty_digest => {
                return r.provide(Vec::new()).unwrap_err();
            }
            SignatureStep::Crypto(CryptoRequest::DigestFinish(r)) => {
                step = r.provide(vec![1, 2, 3]).unwrap();
            }
            SignatureStep::Crypto(CryptoRequest::Sign(r)) => {
                return r.provide(Vec::new()).unwrap_err();
            }
            other => {
                assert!(
                    matches!(other, SignatureStep::Crypto(_)),
                    "unexpected step: {other:?}"
                );
                unreachable!("covered every CryptoRequest variant");
            }
        }
    }
}

#[test]
fn dom_signing_rejects_empty_digest_and_signature_without_mutating_document() {
    use bytesbuf::mem::GlobalPool;
    use exemel::dsig::{
        sign as start_sign, sign_and_insert, sign_and_insert_incremental, sign_incremental,
    };

    let xml = r#"<root><item Id="a">payload</item></root>"#;
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new("#a", DigestMethod::from_uri(SHA))]);
    let memory = GlobalPool::new();
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();

    for empty_digest in [true, false] {
        let err = drive_sign_with_empty(start_sign(&doc, opts.clone()).unwrap(), empty_digest);
        assert_eq!(err.category(), ErrorCategory::InvalidInput);

        let err = drive_sign_with_empty(
            sign_incremental(&doc, opts.clone(), &memory).unwrap(),
            empty_digest,
        );
        assert_eq!(err.category(), ErrorCategory::InvalidInput);

        for incremental in [false, true] {
            let mut target = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let before = target.to_xml_string().unwrap();
            let rev = target.revision();
            let root = target.document_element_handle().unwrap().as_node();
            let err = if incremental {
                drive_sign_with_empty(
                    sign_and_insert_incremental(&mut target, root, opts.clone(), &memory).unwrap(),
                    empty_digest,
                )
            } else {
                drive_sign_with_empty(
                    sign_and_insert(&mut target, root, opts.clone()).unwrap(),
                    empty_digest,
                )
            };
            assert_eq!(err.category(), ErrorCategory::InvalidInput);
            assert_eq!(target.to_xml_string().unwrap(), before);
            assert_eq!(target.revision(), rev);
        }
    }
}

fn illegal_xml10_key_infos(bad: &str, bad_fffe: &str) -> Vec<KeyInfo> {
    let mut ki_name = KeyInfo::new();
    ki_name.push_key_name(bad);
    let mut ki_retrieval_uri = KeyInfo::new();
    ki_retrieval_uri.push_retrieval_method(RetrievalMethod::new(bad));
    let mut ki_retrieval_type = KeyInfo::new();
    ki_retrieval_type.push_retrieval_method(RetrievalMethod::new("#k").with_type_uri(bad_fffe));
    let mut ki_retrieval_transform = KeyInfo::new();
    ki_retrieval_transform
        .push_retrieval_method(RetrievalMethod::new("#k").with_transforms(vec![bad.to_string()]));
    let mut ki_ref = KeyInfo::new();
    ki_ref.push_key_info_reference(KeyInfoReference::new(bad));
    let mut ki_x509_subject = KeyInfo::new();
    ki_x509_subject.push_x509_data(X509Data::new(vec![X509DataItem::SubjectName(
        bad.to_string(),
    )]));
    let mut ki_x509_issuer = KeyInfo::new();
    ki_x509_issuer.push_x509_data(X509Data::new(vec![X509DataItem::IssuerSerial {
        issuer_name: bad.to_string(),
        serial_number: "1".to_string(),
    }]));
    let mut ki_x509_serial = KeyInfo::new();
    ki_x509_serial.push_x509_data(X509Data::new(vec![X509DataItem::IssuerSerial {
        issuer_name: "CN=test".to_string(),
        serial_number: bad_fffe.to_string(),
    }]));
    let mut ki_x509_digest = KeyInfo::new();
    ki_x509_digest.push_x509_data(X509Data::new(vec![X509DataItem::Digest(X509Digest::new(
        DigestMethod::from_uri(bad),
        vec![1, 2, 3],
    ))]));
    vec![
        ki_name,
        ki_retrieval_uri,
        ki_retrieval_type,
        ki_retrieval_transform,
        ki_ref,
        ki_x509_subject,
        ki_x509_issuer,
        ki_x509_serial,
        ki_x509_digest,
    ]
}

#[test]
fn signing_rejects_illegal_xml10_characters_in_metadata_before_crypto() {
    struct CountingProvider(Cell<usize>);
    impl CryptoProvider for CountingProvider {
        fn digest(&self, _alg: &str, data: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(fnv1a(data))
        }
        fn sign(&self, _alg: &str, data: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(fnv1a(data))
        }
        fn verify(&self, _alg: &str, _data: &[u8], _sig: &[u8]) -> bool {
            false
        }
    }

    let doc = Document::parse(StringEventReader::from_str("<root><item Id='a'/></root>")).unwrap();
    let bad = "urn:bad\u{000B}char";
    let bad_fffe = "urn:bad\u{FFFE}char";

    let base = || {
        SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri(SIG))
            .with_references(vec![SignReference::new("#a", DigestMethod::from_uri(SHA))])
    };
    let mut bad_options = vec![
        base().with_signature_method(SignatureMethod::from_uri(bad)),
        base().with_signature_method(SignatureMethod::from_uri("urn:nul\0char")),
        SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri(SIG))
            .with_references(vec![SignReference::new("#a", DigestMethod::from_uri(bad))]),
        SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri(SIG))
            .with_references(vec![SignReference::new(
                format!("#{bad}"),
                DigestMethod::from_uri(SHA),
            )]),
    ];
    for ki in illegal_xml10_key_infos(bad, bad_fffe) {
        bad_options.push(base().with_key_info(Some(ki)));
    }

    for opts in bad_options {
        let provider = CountingProvider(Cell::new(0));
        let err = sign(&doc, &opts, &provider).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::InvalidInput, "{err}");
        assert_eq!(
            provider.0.get(),
            0,
            "illegal XML 1.0 metadata must be rejected before issuing crypto"
        );
    }

    // Streaming EventSigner must also reject illegal XML 1.0 characters in method URIs.
    let memory = bytesbuf::mem::GlobalPool::new();
    let stream_bad = SigningOptions::default()
        .with_signature_method(SignatureMethod::from_uri(bad))
        .with_references(vec![SignReference::new("", DigestMethod::from_uri(SHA))]);
    let err = dsig::sign_events(stream_bad, &memory).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::InvalidInput, "{err}");
    let stream_bad_digest = SigningOptions::default()
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new(
            "",
            DigestMethod::from_uri(bad_fffe),
        )]);
    let err = dsig::sign_events(stream_bad_digest, &memory).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::InvalidInput, "{err}");
}
