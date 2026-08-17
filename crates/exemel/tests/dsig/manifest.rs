#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
//! Tests for `ds:Manifest` (§5.1), whose references are validated under different rules from
//! `SignedInfo`'s, and for `ds:Object` payloads such as `ds:SignatureProperties`.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::dsig_crypto::VerifyManifestWithCrypto as _;
use crate::dsig_crypto::{TRANSFORM_XPATH, drive, sign, verify_first};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::{C14N_1_0, C14N_EXCLUSIVE, DIGEST_SHA256};
use crate::support::fixture::{
    base64_encode, fixture, manifest_fixture, named, reference, seal, transform, xpath,
};
use crate::support::mock_crypto::{
    MockCrypto, RejectVerifyCrypto, RejectingCrypto, StrictAcceptingCrypto, fnv1a,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use exemel::ErrorCategory;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator, NodeHandle};
use exemel::dsig::TransformBudget;
use exemel::dsig::VerificationOptions;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, ManifestReference, SignReference, SignatureMethod,
    SigningOptions, Verification,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
const SIGNATURE_RSA_SHA256: &str = SignatureMethod::RsaSha256.as_str();

fn element_with_id(doc: &(impl Navigator + ?Sized), id: &str) -> NodeHandle {
    doc.cursor_descendants(doc.root_handle())
        .find(|&n| {
            doc.attribute(n, "Id").as_deref() == Some(id)
                || doc.attribute(n, "id").as_deref() == Some(id)
        })
        .unwrap_or_else(|| panic!("no element with id {id}"))
}

/// The `DigestValue` a same-document reference with no transforms must carry: Canonical XML 1.0
/// without comments over the referenced subtree, digested and base64-encoded.
fn digest_of(doc: &Document, node: NodeHandle) -> String {
    let octets = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(NavigatorExt::node(doc, node).expect("retained source node"))
        .into_bytes();
    STANDARD.encode(fnv1a(&octets))
}

const DS: &str = r#"xmlns:ds="http://www.w3.org/2000/09/xmldsig#""#;

/// Build a document whose `ds:Manifest` (id `m`) references `#a` and `#b`, and sign the manifest
/// itself. `body` supplies the two payload elements, so a test can perturb one of them.
///
/// The manifest sits in the document rather than in a `ds:Object` inside the signature — `sign`
/// does not emit `ds:Object`s — which changes nothing about the manifest's semantics: what matters
/// is that a `SignedInfo` reference covers the `ds:Manifest` element and nothing covers what its
/// own references point at.
fn signed_manifest_xml(body: &str) -> String {
    // The manifest's digests are over the payloads, which do not depend on the manifest's own
    // text, so they can be computed from a first parse with the values left blank.
    let skeleton = format!(
        r##"<doc {DS}>{body}<ds:Manifest Id="m"><ds:Reference URI="#a"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue></ds:DigestValue></ds:Reference><ds:Reference URI="#b"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue></ds:DigestValue></ds:Reference></ds:Manifest></doc>"##
    );
    let draft = Document::parse(StringEventReader::from_str(&skeleton)).unwrap();
    let digest_a = digest_of(&draft, element_with_id(&draft, "a"));
    let digest_b = digest_of(&draft, element_with_id(&draft, "b"));

    let xml = format!(
        r##"<doc {DS}>{body}<ds:Manifest Id="m"><ds:Reference URI="#a"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue>{digest_a}</ds:DigestValue></ds:Reference><ds:Reference URI="#b"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue>{digest_b}</ds:DigestValue></ds:Reference></ds:Manifest></doc>"##
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![SignReference::new("#m", DigestMethod::Sha256)])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &options, &MockCrypto).unwrap();

    xml.replace("</doc>", &format!("{sig_xml}</doc>"))
}

/// Parse a signed document and verify its signature.
fn verified(xml: &str) -> (Document, Verification) {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let verification = verify_first(&doc, &MockCrypto).unwrap();
    (doc, verification)
}

fn signed_manifest_document(body: &str) -> (Document, Verification) {
    verified(&signed_manifest_xml(body))
}

const INTACT_BODY: &str = r#"<payload Id="a">alpha</payload><payload Id="b">beta</payload>"#;

fn authenticated_manifest_with_references(references: &str) -> (Document, Verification) {
    let xml = format!("<doc {DS}><ds:Manifest Id='m'>{references}</ds:Manifest></doc>");
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::RsaSha256,
    )
    .with_references(vec![SignReference::new("#m", DigestMethod::Sha256)]);
    let signature = sign(&doc, &options, &MockCrypto).unwrap();
    verified(&xml.replace("</doc>", &format!("{signature}</doc>")))
}

#[test]
fn authenticated_manifests_enforce_the_reference_count_limit() {
    let reference = format!(
        "<ds:Reference URI='urn:external'><ds:DigestMethod Algorithm='{DIGEST_SHA256}'/>\
         <ds:DigestValue>AA==</ds:DigestValue></ds:Reference>"
    );
    for count in [1024, 1025] {
        let (doc, verification) = authenticated_manifest_with_references(&reference.repeat(count));
        assert!(verification.is_valid());
        let manifest = NavigatorExt::node(&doc, element_with_id(&doc, "m")).unwrap();
        let result = verification.verify_manifest(manifest);
        if count == 1024 {
            assert_eq!(
                drive(result.unwrap(), &MockCrypto)
                    .unwrap()
                    .references()
                    .len(),
                count
            );
        } else {
            assert_eq!(result.unwrap_err().category(), ErrorCategory::ResourceLimit);
        }
    }
}

#[test]
fn manifest_coverage_admission_precedes_reference_parsing_in_both_digest_modes() {
    let reference = format!(
        "<ds:Reference><ds:DigestMethod Algorithm='{DIGEST_SHA256}'/>\
         <ds:DigestValue>AA==</ds:DigestValue></ds:Reference>"
    );
    let (doc, verification) = authenticated_manifest_with_references(&reference);
    assert!(verification.is_valid());
    let manifest = NavigatorExt::node(&doc, element_with_id(&doc, "m")).unwrap();
    let options = VerificationOptions::new().with_transform_budget(TransformBudget::new(0));
    let memory = bytesbuf::mem::GlobalPool::new();
    for result in [
        verification.verify_manifest_with_options(manifest, &options),
        verification.verify_manifest_incremental_with_options(manifest, &options, &memory),
    ] {
        assert_eq!(result.unwrap_err().category(), ErrorCategory::ResourceLimit);
    }
}

// The fixed reference and signature values were computed using libxml2 C14N 1.0 and an
// independent FNV-1a implementation, not Exemel's signer or canonicalizer.
const INDEPENDENT_SIGNED_MANIFEST: &str = r##"<doc xmlns:p="urn:payload"><p:payload Id="a">alpha</p:payload><ds:Manifest xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="m"><ds:Reference URI="#a"><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>wW4SifY2t7M=</ds:DigestValue></ds:Reference></ds:Manifest><ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/><ds:SignatureMethod Algorithm="http://www.w3.org/2001/04/xmldsig-more#rsa-sha256"/><ds:Reference URI="#m"><ds:DigestMethod Algorithm="http://www.w3.org/2001/04/xmlenc#sha256"/><ds:DigestValue>0ELCKFEVq8s=</ds:DigestValue></ds:Reference></ds:SignedInfo><ds:SignatureValue>J5+4SmsBtYw=</ds:SignatureValue></ds:Signature></doc>"##;

#[test]
fn independently_canonicalized_signed_manifest_retains_inherited_namespace() {
    let (doc, verification) = verified(INDEPENDENT_SIGNED_MANIFEST);
    assert!(verification.is_valid());
    let manifest = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &MockCrypto)
        .unwrap();
    assert_eq!(manifest.references().len(), 1);
    assert_eq!(manifest.references()[0].uri(), "#a");
    assert!(manifest.references()[0].digest_matched());
}

#[test]
fn references_are_reported_individually() {
    let (doc, verification) = signed_manifest_document(INTACT_BODY);
    assert!(verification.is_valid());

    let manifest = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &MockCrypto)
        .unwrap();

    assert_eq!(manifest.manifest(), element_with_id(&doc, "m"));
    assert!(manifest.all_matched());
    let uris: Vec<&str> = manifest
        .references()
        .iter()
        .map(ManifestReference::uri)
        .collect();
    assert_eq!(uris, ["#a", "#b"]);
    let borrowed: Vec<_> = (&manifest).into_iter().cloned().collect();
    assert_eq!(borrowed.as_slice(), manifest.as_ref());
    assert_eq!(manifest.clone().into_iter().collect::<Vec<_>>(), borrowed);
    assert!(
        manifest
            .references()
            .iter()
            .all(ManifestReference::resolved)
    );
    // Each matched reference reports what it covered, as a `SignedInfo` reference does.
    let covered = manifest.references()[0].covered().unwrap();
    assert!(covered.covers(element_with_id(&doc, "a")));
    assert!(!covered.covers(element_with_id(&doc, "b")));
}

#[test]
#[cfg(feature = "readonly-dom")]
fn read_only_manifest_verification_retains_source_handles() {
    let (doc, _) = signed_manifest_document(INTACT_BODY);
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let verification = verify_first(&ro, &MockCrypto).unwrap();
    assert!(verification.is_valid());
    let manifest = verification
        .verify_manifest_with_crypto(&ro, element_with_id(&ro, "m"), &MockCrypto)
        .unwrap();
    assert!(manifest.all_matched());
    assert!(
        manifest.references()[0]
            .covered()
            .unwrap()
            .covers(element_with_id(&ro, "a"))
    );
}

const ACCEPTING_CONSTANT: StrictAcceptingCrypto = StrictAcceptingCrypto::with_constant_digest(0, 1);

#[test]
fn xpath_manifest_references_preserve_caller_node_ids() {
    let xml = format!(
        r##"<doc><outside/><payload Id="a" xmlns:p="urn:p"><p:item>alpha</p:item></payload>
        <ds:Manifest xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="m">
          <ds:Reference URI="#a"><ds:Transforms>
            <ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath>count(/doc/outside)=1 and (self::* or self::text() or (name()='p' and .='urn:p' and parent::*[namespace::p='urn:p']))</ds:XPath></ds:Transform>
            <ds:Transform Algorithm="{C14N_1_0}"/>
          </ds:Transforms><ds:DigestMethod Algorithm="{DIGEST_SHA256}"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>
        </ds:Manifest>
        <ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo>
          <ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>
          <ds:SignatureMethod Algorithm="{SIGNATURE_RSA_SHA256}"/>
          <ds:Reference URI="#m"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>
        </ds:SignedInfo><ds:SignatureValue>AA==</ds:SignatureValue></ds:Signature></doc>"##
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let verification = verify_first(&doc, &ACCEPTING_CONSTANT).unwrap();
    assert!(verification.is_valid());

    let result = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &ACCEPTING_CONSTANT)
        .unwrap();
    assert!(result.all_matched());
    let covered = result.references()[0].covered().unwrap();
    let payload = element_with_id(&doc, "a");
    let item = doc
        .child_elements(payload)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(covered.anchor(), Some(payload));
    assert!(covered.covers(payload));
    assert!(covered.covers(item));
    assert!(
        covered
            .nodes()
            .unwrap()
            .iter()
            .all(|&node| doc.cursor_parent(node).is_some())
    );
    #[cfg(feature = "readonly-dom")]
    {
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let verification = verify_first(&ro, &ACCEPTING_CONSTANT).unwrap();
        let manifest = verification
            .verify_manifest_with_crypto(&ro, element_with_id(&ro, "m"), &ACCEPTING_CONSTANT)
            .unwrap();
        assert!(manifest.all_matched());
        let covered = manifest.references()[0].covered().unwrap();
        let payload = element_with_id(&ro, "a");
        assert_eq!(covered.anchor(), Some(payload));
        assert!(covered.covers(ro.cursor_first_child(payload).unwrap()));
    }
}

#[test]
fn transform_errors_are_propagated() {
    let xml = format!(
        r##"<doc><payload Id="a"/>
        <ds:Manifest xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="m">
          <ds:Reference URI="#a"><ds:Transforms>
            <ds:Transform Algorithm="{TRANSFORM_XPATH}"/>
          </ds:Transforms><ds:DigestMethod Algorithm="{DIGEST_SHA256}"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>
        </ds:Manifest>
        <ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo>
          <ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>
          <ds:SignatureMethod Algorithm="{SIGNATURE_RSA_SHA256}"/>
          <ds:Reference URI="#m"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>
        </ds:SignedInfo><ds:SignatureValue>AA==</ds:SignatureValue></ds:Signature></doc>"##
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let verification = verify_first(&doc, &ACCEPTING_CONSTANT).unwrap();
    assert!(verification.is_valid());

    let error = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &ACCEPTING_CONSTANT)
        .unwrap_err();
    assert!(error.to_string().contains("missing <XPath>"));
}

/// The whole reason `ds:Manifest` exists (§4.5): changing what a manifest reference points at does
/// **not** invalidate the signature, the way changing a `SignedInfo` reference's target does. Core
/// validation still succeeds, and only the separate manifest check reports the change — which is
/// exactly why folding manifest references into the signature verdict would be wrong.
#[test]
fn broken_manifest_reference_does_not_invalidate_the_signature() {
    // Sign the intact document, then alter a payload the manifest points at. The `ds:Manifest`
    // element itself is untouched, so the SignedInfo reference covering it still digests the same.
    let signed_xml = signed_manifest_xml(INTACT_BODY);
    let tampered_xml = signed_xml.replace(
        "<payload Id=\"a\">alpha</payload>",
        "<payload Id=\"a\">TAMPERED</payload>",
    );
    assert_ne!(
        tampered_xml, signed_xml,
        "the payload substitution did not apply"
    );
    let (doc, verification) = verified(&tampered_xml);

    assert!(
        verification.is_valid(),
        "core validation must still succeed: the Manifest element itself is unchanged"
    );

    let manifest = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &MockCrypto)
        .unwrap();
    assert!(!manifest.all_matched());
    assert!(manifest.references()[0].resolved());
    assert!(!manifest.references()[0].digest_matched());
    assert!(manifest.references()[0].covered().is_none());
    assert!(manifest.references()[1].digest_matched());
}

/// Digests held in an element that nothing signed are attacker-controlled: checking them would
/// produce a confident-looking result with no authentication behind it.
#[test]
fn uncovered_manifest_is_refused() {
    let body = format!(
        r##"{INTACT_BODY}<ds:Manifest Id="rogue"><ds:Reference URI="#a"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue>AQID</ds:DigestValue></ds:Reference></ds:Manifest>"##
    );
    let (doc, verification) = signed_manifest_document(&body);
    assert!(verification.is_valid());

    let error = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "rogue"), &MockCrypto)
        .expect_err("an uncovered Manifest must be refused");
    assert!(error.to_string().contains("not covered"), "{error}");

    // A node that is covered but is not a Manifest at all is refused too.
    let error = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "a"), &MockCrypto)
        .expect_err("a non-Manifest node must be refused");
    assert!(error.to_string().contains("not a ds:Manifest"), "{error}");
}

#[test]
fn failed_verification_refuses_manifest_verification() {
    let (doc, verification) = signed_manifest_document(INTACT_BODY);
    let manifest = element_with_id(&doc, "m");

    let failed = verify_first(&doc, &RejectVerifyCrypto).unwrap();
    assert!(!failed.is_valid());
    let error = failed
        .verify_manifest_with_crypto(&doc, manifest, &MockCrypto)
        .expect_err("a Manifest must not be checked through a signature that did not verify");
    assert!(error.to_string().contains("did not verify"), "{error}");

    // The same manifest through a valid verification is fine, so the refusal is about the verdict.
    verification
        .verify_manifest_with_crypto(&doc, manifest, &MockCrypto)
        .unwrap();
}

#[test]
fn digest_provider_error_is_exact() {
    let (doc, verification) = signed_manifest_document(INTACT_BODY);
    let err = verification
        .verify_manifest_with_crypto(&doc, element_with_id(&doc, "m"), &RejectingCrypto)
        .expect_err("a missing manifest digest implementation must fail");
    assert_eq!(
        err.context(),
        Some("crypto provider does not implement the DigestMethod")
    );
}

/// An external URI is never fetched, so it cannot be reported as a digest *failure* — the
/// application knows where to get it and may check it itself.
#[test]
fn external_manifest_reference_is_unresolved_rather_than_failed() {
    let body = INTACT_BODY;
    let skeleton = format!(
        r#"<doc {DS}>{body}<ds:Manifest Id="m"><ds:Reference URI="https://example.com/data"><ds:DigestMethod Algorithm="{DIGEST_SHA256}"></ds:DigestMethod><ds:DigestValue>AQID</ds:DigestValue></ds:Reference></ds:Manifest></doc>"#
    );
    let doc = Document::parse(StringEventReader::from_str(&skeleton)).unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![SignReference::new("#m", DigestMethod::Sha256)])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &options, &MockCrypto).unwrap();
    let signed = Document::parse(StringEventReader::from_str(
        &(skeleton.replace("</doc>", &format!("{sig_xml}</doc>"))),
    ))
    .unwrap();
    let verification = verify_first(&signed, &MockCrypto).unwrap();

    let manifest = verification
        .verify_manifest_with_crypto(&signed, element_with_id(&signed, "m"), &MockCrypto)
        .unwrap();

    assert!(!manifest.references()[0].resolved());
    assert!(!manifest.references()[0].digest_matched());
    assert!(!manifest.all_matched());
}

/// `ds:SignatureProperties` is an ordinary `ds:Object` payload: it is signed only if a `Reference`
/// covers it, and then it is covered like any other element. Nothing about it is special-cased,
/// which is the behaviour worth pinning — a caller must not assume properties are authenticated
/// merely because they sit next to a valid signature.
#[test]
fn signature_properties_are_signed_only_when_a_reference_covers_them() {
    let properties = format!(
        r##"<ds:SignatureProperties Id="props" {DS}><ds:SignatureProperty Target="#sig" Id="p1"><timestamp xmlns="urn:t">2024-01-01T00:00:00Z</timestamp></ds:SignatureProperty></ds:SignatureProperties>"##
    );
    let xml = format!(r#"<doc><payload Id="a">alpha</payload>{properties}</doc>"#);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    for (references, properties_signed) in [
        (vec![SignReference::new("#a", DigestMethod::Sha256)], false),
        (
            vec![
                SignReference::new("#a", DigestMethod::Sha256),
                SignReference::new("#props", DigestMethod::Sha256),
            ],
            true,
        ),
    ] {
        let options = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::C14n10)
            .with_signature_method(SignatureMethod::RsaSha256)
            .with_references(references)
            .with_signature_parent(
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap(),
            );
        let sig_xml = sign(&doc, &options, &MockCrypto).unwrap();
        let signed = Document::parse(StringEventReader::from_str(
            &(xml.replace("</doc>", &format!("{sig_xml}</doc>"))),
        ))
        .unwrap();
        let verification = verify_first(&signed, &MockCrypto).unwrap();

        assert!(verification.is_valid());
        assert!(verification.covers(element_with_id(&signed, "a")));
        assert_eq!(
            verification.covers(element_with_id(&signed, "props")),
            properties_signed,
            "SignatureProperties coverage must follow the References, nothing else"
        );
    }
}

#[test]
fn partially_authenticated_manifest_fields_fail_before_any_digest_request() {
    for (filter, old, changed) in [
        ("not(name()='URI')", "URI=\"#t\"", "URI=\"#substituted\""),
        ("not(ancestor-or-self::ds:DigestValue)", ">AA==<", ">AQ==<"),
        (
            "not(self::text()[parent::ds:DigestValue])",
            ">AA==<",
            ">AQ==<",
        ),
        ("not(ancestor-or-self::ds:XPath)", ">true()<", ">$unbound<"),
        (
            "not(name()='Algorithm')",
            TRANSFORM_XPATH,
            "urn:attacker:transform",
        ),
    ] {
        let mut doc = manifest_fixture(filter, &xpath("true()"));
        if old == ">AA==<" {
            doc.edit(named(&doc, "DigestValue"))
                .unwrap()
                .into_element()
                .unwrap()
                .set_text("AA==")
                .unwrap();
        }
        let xml = doc.to_xml_string().unwrap().replacen(old, changed, 1);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let result = verify_first(&doc, &MockCrypto).unwrap();
        assert!(result.is_valid(), "{filter}");
        assert!(result.covers(named(&doc, "Manifest")));
        assert_eq!(
            result
                .verify_manifest(
                    NavigatorExt::node(&doc, named(&doc, "Manifest"))
                        .expect("retained source node")
                )
                .unwrap_err()
                .context(),
            Some("the Manifest content or namespace context is not fully authenticated")
        );
    }
    let doc = manifest_fixture("true()", &xpath("true()"));
    let result = verify_first(&doc, &MockCrypto).unwrap();
    let manifest = drive(
        result
            .verify_manifest(
                NavigatorExt::node(&doc, named(&doc, "Manifest")).expect("retained source node"),
            )
            .unwrap(),
        &MockCrypto,
    )
    .unwrap();
    assert!(manifest.all_matched());
    assert!(
        manifest.references()[0]
            .covered()
            .unwrap()
            .covers(named(&doc, "target"))
    );
}

#[test]
fn results_report_only_emitted_source_content() {
    let inner = reference(
        "#xpointer(id('t'))",
        &xpath("self::text() or self::comment() or name()='secret'"),
    );
    let mut doc = fixture(
        &format!(
            r#"<target Id="t" secret="first">payload<!--first--></target><ds:Manifest Id="m">{inner}</ds:Manifest>"#
        ),
        &reference("#m", ""),
    );
    doc.edit(named(&doc, "DigestValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(base64_encode(fnv1a(b"payload")))
        .unwrap();
    seal(&mut doc);
    let doc = Document::parse(StringEventReader::from_str(
        &(doc.to_xml_string().unwrap().replace("first", "changed")),
    ))
    .unwrap();
    let result = verify_first(&doc, &MockCrypto).unwrap();
    assert!(result.is_valid());
    let manifest = drive(
        result
            .verify_manifest(
                NavigatorExt::node(&doc, named(&doc, "Manifest")).expect("retained source node"),
            )
            .unwrap(),
        &MockCrypto,
    )
    .unwrap();
    assert!(manifest.all_matched());
    let covered = manifest.references()[0].covered().unwrap();
    let target = named(&doc, "target");
    assert!(!covered.covers(target));
    assert!(
        doc.cursor_attributes(target)
            .all(|node| !covered.covers(node))
    );
    for node in doc.cursor_children(target) {
        assert_eq!(covered.covers(node), doc.kind(node) == NodeKind::Text);
    }
}

#[test]
fn exclusive_coverage_authenticates_prefixes_used_only_by_attributes() {
    let mut doc = fixture(
        r#"<target Id="t" xmlns:p="urn:attribute" p:value="authenticated" ds:marker="also authenticated"/>"#,
        &reference("#t", &transform(C14N_EXCLUSIVE)),
    );
    seal(&mut doc);
    let result = verify_first(&doc, &MockCrypto).unwrap();
    let target = named(&doc, "target");
    assert!(result.is_valid());
    assert!(result.covers(target));
    assert!(result.authenticates_namespace_context(target));
    assert!(result.references()[0].authenticates_namespace_context(target));
}

#[test]
fn exclusive_manifest_cannot_execute_unsigned_inherited_namespace_semantics() {
    let body = format!(
        r#"<target Id="t"/><ds:Manifest Id="m" xmlns:p="urn:one">{}</ds:Manifest>"#,
        reference("#t", &xpath("count(//p:item)=0"))
    );
    let mut doc = fixture(&body, &reference("#m", &transform(C14N_EXCLUSIVE)));
    seal(&mut doc);
    let changed = Document::parse(StringEventReader::from_str(
        &(doc.to_xml_string().unwrap().replace("urn:one", "urn:two")),
    ))
    .unwrap();
    let result = verify_first(&changed, &MockCrypto).unwrap();
    assert!(result.is_valid());
    let manifest = named(&changed, "Manifest");
    assert!(result.covers(manifest));
    assert!(!result.authenticates_namespace_context(manifest));
    assert!(!result.references()[0].authenticates_namespace_context(manifest));
    result
        .verify_manifest(
            NavigatorExt::node(&changed, named(&changed, "Manifest"))
                .expect("retained source node"),
        )
        .unwrap_err();
}

#[test]
fn empty_manifest_and_non_reference_children_are_rejected() {
    let mut empty_doc = fixture(r#"<ds:Manifest Id="m"/>"#, &reference("#m", ""));
    seal(&mut empty_doc);
    let verified = verify_first(&empty_doc, &MockCrypto).unwrap();
    assert!(verified.is_valid());
    let err = verified
        .verify_manifest_with_crypto(&empty_doc, named(&empty_doc, "Manifest"), &MockCrypto)
        .unwrap_err();
    assert_eq!(err.context(), Some("Manifest has no Reference"));

    let mut extra_doc = fixture(
        &format!(
            r#"<target Id="t"/><ds:Manifest Id="m"><extra/>{}</ds:Manifest>"#,
            reference("#t", "")
        ),
        &reference("#m", ""),
    );
    seal(&mut extra_doc);
    let verified = verify_first(&extra_doc, &MockCrypto).unwrap();
    assert!(verified.is_valid());
    let err = verified
        .verify_manifest_with_crypto(&extra_doc, named(&extra_doc, "Manifest"), &MockCrypto)
        .unwrap_err();
    assert_eq!(err.category(), ErrorCategory::UnsupportedFeature);
    assert_eq!(
        err.context(),
        Some("Manifest may contain only ds:Reference elements")
    );
}

#[test]
fn comments_and_pis_inside_authenticated_manifest_are_ignored() {
    let mut doc = fixture(
        &format!(
            r#"<target Id="t">payload</target><ds:Manifest Id="m"><!--note--><?pi data?>{}</ds:Manifest>"#,
            reference("#t", "")
        ),
        &reference("#m", ""),
    );
    doc.edit(named(&doc, "DigestValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(base64_encode(fnv1a(
            br#"<target xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="t">payload</target>"#,
        )))
        .unwrap();
    seal(&mut doc);
    let verified = verify_first(&doc, &MockCrypto).unwrap();
    assert!(verified.is_valid());
    let manifest = verified
        .verify_manifest_with_crypto(&doc, named(&doc, "Manifest"), &MockCrypto)
        .unwrap();
    assert!(manifest.all_matched());
}
