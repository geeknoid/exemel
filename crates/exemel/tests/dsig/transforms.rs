//! Reference transforms: canonicalization, `XPath`, `XPointer`, base64, and XSLT.
#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test assertions"
)]

use crate::dsig_crypto::{
    CryptoProvider, TRANSFORM_BASE64, TRANSFORM_ENVELOPED, TRANSFORM_XPATH, sign, verify_first,
    verify_first_with_options, verify_first_with_xslt,
};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::{C14N_1_0, HMAC_SHA1, SHA1};
use crate::support::fixture::{
    base64_encode, fixture, named, reference, requested_bytes, seal, sign_info, transform, xpath,
};
use crate::support::mock_crypto::{
    CapturingSha1Crypto, MockCrypto, SHA, StrictAcceptingCrypto, fnv1a, options,
    resign_signature_value,
};
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
    TransformBudget,
};
use exemel::stream::adapters::StringEventReader;
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};

fn signature_with_reference(uri: &str, transforms: &str, object: &str) -> String {
    format!(
        concat!(
            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
            "<SignedInfo>",
            "<CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
            "<SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>",
            "<Reference URI=\"{uri}\">{transforms}",
            "<DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>",
            "<DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue></Reference>",
            "</SignedInfo><SignatureValue>AA==</SignatureValue>{object}</Signature>",
        ),
        uri = uri,
        transforms = transforms,
        object = object,
    )
}

// Used by the feature-on tests below and by the feature-off fail-closed test, so it is not gated.
const XSLT_SIGNATURE: &str = concat!(
    "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
    "<SignedInfo>",
    "<CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
    "<SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>",
    "<Reference URI=\"#obj\"><Transforms>",
    "<Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xslt-19991116\">",
    "<xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">",
    "<xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
    "<xsl:template match=\"/\"><marker/></xsl:template>",
    "</xsl:stylesheet></Transform>",
    "<Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
    "</Transforms>",
    "<DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>",
    "<DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue></Reference>",
    "</SignedInfo><SignatureValue>AA==</SignatureValue>",
    "<Object Id=\"obj\"><data>hello</data></Object></Signature>",
);

#[cfg(feature = "dsig-xslt")]
fn xslt_signature_with_prefix(prefix_transforms: &str, object_text: &str) -> String {
    format!(
        concat!(
            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
            "<SignedInfo>",
            "<CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
            "<SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>",
            "<Reference URI=\"#obj\"><Transforms>{prefix_transforms}",
            "<Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xslt-19991116\">",
            "<xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">",
            "<xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
            "<xsl:template match=\"/\"><marker/></xsl:template>",
            "</xsl:stylesheet></Transform>",
            "<Transform Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
            "</Transforms>",
            "<DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>",
            "<DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue></Reference>",
            "</SignedInfo><SignatureValue>AA==</SignatureValue>",
            "<Object Id=\"obj\">{object_text}</Object></Signature>",
        ),
        prefix_transforms = prefix_transforms,
        object_text = object_text,
    )
}

/// Build a `ds:Signature` whose single reference to `#obj` runs `transforms` over the object's
/// (base64) text content.
fn signature_with_transforms(transforms: &str, object_text: &str) -> String {
    signature_with_transforms_and_digest(transforms, object_text, "AAAAAAAAAAAAAAAAAAAAAAAAAAA=")
}

fn signature_with_transforms_and_digest(
    transforms: &str,
    object_text: &str,
    digest_value: &str,
) -> String {
    format!(
        concat!(
            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
            "<SignedInfo>",
            "<CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
            "<SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>",
            "<Reference URI=\"#obj\"><Transforms>{transforms}</Transforms>",
            "<DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>",
            "<DigestValue>{digest_value}</DigestValue></Reference>",
            "</SignedInfo><SignatureValue>AA==</SignatureValue>",
            "<Object Id=\"obj\">{object_text}</Object></Signature>",
        ),
        transforms = transforms,
        object_text = object_text,
        digest_value = digest_value,
    )
}

/// An enveloping signature whose single reference applies the base64 transform to `object`.
fn signature(object: &str, digest: &str) -> String {
    format!(
        r##"<Signature xmlns="http://www.w3.org/2000/09/xmldsig#">
  <SignedInfo>
    <CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>
    <SignatureMethod Algorithm="http://www.w3.org/2000/09/xmldsig#dsa-sha1"/>
    <Reference URI="#object">
      <Transforms><Transform Algorithm="http://www.w3.org/2000/09/xmldsig#base64"/></Transforms>
      <DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha1"/>
      <DigestValue>{digest}</DigestValue>
    </Reference>
  </SignedInfo>
  <SignatureValue>AA==</SignatureValue>
  <Object Id="object">{object}</Object>
</Signature>"##
    )
}

struct Crypto;

impl CryptoProvider for Crypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == SHA1).then(|| Sha1::digest(data).to_vec())
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == HMAC_SHA1).then(|| mac(data).finalize().into_bytes().to_vec())
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        algorithm == HMAC_SHA1 && mac(data).verify_slice(signature).is_ok()
    }
}

fn mac(data: &[u8]) -> Hmac<Sha1> {
    let mut mac = Hmac::<Sha1>::new_from_slice(b"public regression-test key").unwrap();
    mac.update(data);
    mac
}

#[test]
fn xpointer_references_include_comments() {
    for uri in ["#xpointer(/)", "#xpointer(id('obj'))"] {
        let doc = Document::parse(StringEventReader::from_str(
            &(signature_with_reference(
                uri,
                concat!(
                    "<Transforms><Transform Algorithm=\"",
                    "http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments",
                    "\"/></Transforms>",
                ),
                "<Object Id=\"obj\"><?target value?><!--retained--><data/></Object>",
            )),
        ))
        .unwrap();
        let crypto = CapturingSha1Crypto::new();

        verify_first(&doc, &crypto).unwrap();

        let seen = crypto.captured();
        let octets = String::from_utf8(seen[0].clone()).unwrap();
        assert!(octets.contains("<!--retained-->"), "{uri}: {octets}");
        assert!(octets.contains("<?target value?>"), "{uri}: {octets}");
    }
}

#[test]
fn xpath_transform_supports_here_and_namespace_bindings() {
    let transforms = concat!(
        "<Transforms>",
        "<Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xpath-19991116\">",
        "<XPath xmlns:probe=\"urn:probe\" xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
        "boolean(here()/ancestor::ds:Signature) and ancestor-or-self::probe:data",
        "</XPath>",
        "</Transform></Transforms>",
    );
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_reference(
            "#obj",
            transforms,
            concat!(
                "<Object Id=\"obj\">",
                "<probe:data xmlns:probe=\"urn:probe\">kept</probe:data>",
                "<other:data xmlns:other=\"urn:other\">dropped</other:data>",
                "</Object>",
            ),
        )),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();

    verify_first(&doc, &crypto).unwrap();

    let seen = crypto.captured();
    assert_eq!(seen.len(), 1);
    let octets = String::from_utf8(seen[0].clone()).unwrap();
    assert_eq!(
        octets,
        "<probe:data xmlns=\"http://www.w3.org/2000/09/xmldsig#\" xmlns:probe=\"urn:probe\">kept</probe:data>",
        "XPath transform must propagate namespace bindings alongside here() and filter out non-matching nodes",
    );
}

/// A `SignedInfo` Reference whose transform chain is [XSLT, C14N]: the embedded stylesheet replaces
/// the referenced object with a marker element, so the canonicalized transform output is that
/// marker, proving the XSLT transform executed and its result was canonicalized.
#[test]
#[cfg(feature = "dsig-xslt")]
fn xslt_transform_runs_the_embedded_stylesheet() {
    let doc = Document::parse(StringEventReader::from_str(XSLT_SIGNATURE)).unwrap();
    let crypto = CapturingSha1Crypto::new();
    verify_first_with_xslt(&doc, &crypto, TransformBudget::default()).unwrap();
    let seen = crypto.captured();
    let octets = String::from_utf8(seen[0].clone()).unwrap();
    // The stylesheet's literal `<marker/>` inherits the enclosing Signature's default namespace, and
    // c14n normalizes the empty element — proving the XSLT transform executed and was canonicalized.
    assert_eq!(
        octets,
        "<marker xmlns=\"http://www.w3.org/2000/09/xmldsig#\"></marker>"
    );
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn xslt_transform_collects_all_owned_output_chunks() {
    let text = "é".repeat(5000);
    let doc = Document::parse(StringEventReader::from_str(
        &(XSLT_SIGNATURE.replace("<marker/>", &format!("<marker>{text}</marker>"))),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();
    verify_first_with_xslt(&doc, &crypto, TransformBudget::default()).unwrap();
    assert_eq!(
        crypto.captured(),
        [
            format!("<marker xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{text}</marker>")
                .into_bytes()
        ]
    );
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn xslt_transform_rejects_unanswered_document_requests_with_their_location() {
    let doc = Document::parse(StringEventReader::from_str(
        &(XSLT_SIGNATURE.replace(
            "<marker/>",
            "<xsl:value-of select=\"document('unprovided.xml')\"/>",
        )),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();
    let error = verify_first_with_xslt(&doc, &crypto, TransformBudget::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("secondary document needs an answer"));
    assert!(error.contains("unprovided.xml"));
    assert_eq!(crypto.captured(), Vec::<Vec<u8>>::new());
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn xslt_transform_accepts_utf8_octet_stream_input() {
    let doc = Document::parse(StringEventReader::from_str(
        &(xslt_signature_with_prefix(
            "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
            "PGlucHV0Pjx2Lz48L2lucHV0Pg==",
        )),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();
    verify_first_with_xslt(&doc, &crypto, TransformBudget::default()).unwrap();
    let seen = crypto.captured();
    assert_eq!(
        String::from_utf8(seen[0].clone()).unwrap(),
        "<marker xmlns=\"http://www.w3.org/2000/09/xmldsig#\"></marker>"
    );
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn xslt_transform_rejects_non_utf8_octet_stream_input() {
    let doc = Document::parse(StringEventReader::from_str(
        &(xslt_signature_with_prefix(
            "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
            "//8=",
        )),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();
    assert!(verify_first_with_xslt(&doc, &crypto, TransformBudget::default()).is_err());
}

/// With `dsig-xslt` off, a signature using XSLT must be refused.
///
/// This ungated test exercises the fail-closed branch that prevents signature-supplied stylesheets
/// from reaching a Turing-complete engine.
#[test]
#[cfg(not(feature = "dsig-xslt"))]
fn xslt_transform_is_refused_when_the_feature_is_off() {
    let doc = Document::parse(StringEventReader::from_str(XSLT_SIGNATURE)).unwrap();
    let crypto = CapturingSha1Crypto::new();
    let err = verify_first_with_xslt(&doc, &crypto, TransformBudget::default())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("dsig-xslt"),
        "must fail closed naming the missing feature, got: {err}"
    );
    assert!(
        crypto.captured().is_empty(),
        "no octets may reach the crypto provider: refusing means the stylesheet never ran"
    );
}

#[test]
fn xslt_transform_is_denied_without_runtime_permission() {
    let doc = Document::parse(StringEventReader::from_str(XSLT_SIGNATURE)).unwrap();
    let crypto = CapturingSha1Crypto::new();
    let error = verify_first(&doc, &crypto).unwrap_err();
    assert_eq!(
        error.context(),
        Some("XSLT signature transforms require runtime opt-in")
    );
    assert_eq!(crypto.captured(), Vec::<Vec<u8>>::new());
}

#[test]
fn xpath_transform_on_octets_input_is_rejected() {
    // base64 turns the node-set into octets; the following XPath transform then has no node-set.
    let transforms = concat!(
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
        "<Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xpath-19991116\">",
        "<XPath>/</XPath></Transform>",
    );
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(transforms, "aGVsbG8=")),
    ))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(
        err.context(),
        Some("XPath transform requires a node-set input")
    );
}

#[test]
fn base64_transform_on_non_utf8_octets_is_rejected() {
    // The first base64 decodes `//8=` to the non-UTF-8 bytes 0xFF 0xFF; a second base64 transform
    // then cannot read them as text.
    let transforms = concat!(
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
    );
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(transforms, "//8=")),
    ))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(err.context(), Some("base64 Transform input is not UTF-8"));
}

#[test]
fn unsupported_xpointer_expression_is_rejected() {
    // A `#xpointer(...)` fragment that is neither `/` nor a recognized `id(...)` cannot be resolved.
    let doc = Document::parse(StringEventReader::from_str(concat!(
        "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">",
        "<SignedInfo>",
        "<CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>",
        "<SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>",
        "<Reference URI=\"#xpointer(count(//x))\">",
        "<DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>",
        "<DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue></Reference>",
        "</SignedInfo><SignatureValue>AA==</SignatureValue>",
        "<Object Id=\"obj\"><data/></Object></Signature>",
    )))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(err.context(), Some("unsupported XPointer expression"));
}

#[test]
fn xpointer_id_that_does_not_exist_is_rejected() {
    let xml = signature_with_transforms("", "ignored")
        .replace("URI=\"#obj\"", "URI=\"#xpointer(id('missing'))\"");
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(
        err.context(),
        Some("XPointer id() does not match any element")
    );
}

#[test]
fn xpath_transform_without_xpath_element_is_rejected() {
    let transforms = "<Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xpath-19991116\"/>";
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(transforms, "ignored")),
    ))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(
        err.context(),
        Some("XPath transform missing <XPath> element")
    );
}

#[test]
fn base64_transform_reads_valid_utf8_octets() {
    // The first base64 decodes `YUdrPQ==` to the UTF-8 text `aGk=`, and the second base64 reads
    // those octets and decodes them to `hi`. Assert both the exact decoded bytes reaching the
    // digest provider and a real SHA-1 digest match so replacing UTF-8 decoding with an empty
    // string fails immediately.
    let transforms = concat!(
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
    );
    let expected_digest = base64_encode(Sha1::digest(b"hi"));
    let doc = Document::parse(StringEventReader::from_str(
        &signature_with_transforms_and_digest(transforms, "YUdrPQ==", &expected_digest),
    ))
    .unwrap();
    let crypto = CapturingSha1Crypto::new();
    let verification = verify_first(&doc, &crypto).unwrap();
    assert_eq!(crypto.captured(), vec![b"hi".to_vec()]);
    assert!(verification.references_valid());
}

#[test]
fn base64_transform_octets_state_enforces_transform_budget() {
    // Double-base64 payload: the first base64 runs on `State::Nodes` (charging `outer.len()`),
    // and the second base64 runs on `State::Octets` (charging `inner.len()`). A budget that
    // comfortably fits `outer.len()` but not `outer.len() + inner.len()` must fail with a
    // resource limit error — catching removal of the `State::Octets` `meter.charge(...)` call.
    let payload = b"0123456789abcdef".repeat(1_024);
    let inner = base64_encode(&payload);
    let outer = base64_encode(inner.as_bytes());
    let expected_digest = base64_encode(Sha1::digest(&payload));
    let transforms = concat!(
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
        "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
    );
    let doc = Document::parse(StringEventReader::from_str(
        &signature_with_transforms_and_digest(transforms, &outer, &expected_digest),
    ))
    .unwrap();

    let tight_budget = TransformBudget::new((outer.len() + inner.len() / 2) as u64);
    let first_only = Document::parse(StringEventReader::from_str(
        &signature_with_transforms_and_digest(
            "<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#base64\"/>",
            &outer,
            &base64_encode(Sha1::digest(inner.as_bytes())),
        ),
    ))
    .unwrap();
    assert!(
        verify_first_with_options(&first_only, &CapturingSha1Crypto::new(), tight_budget)
            .unwrap()
            .references_valid(),
        "the tight budget must admit authentication and the complete first transform",
    );
    let err = verify_first_with_options(&doc, &CapturingSha1Crypto::new(), tight_budget)
        .expect_err("second base64 transform on State::Octets must charge TransformBudget");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("signature transform budget exhausted"));

    let sufficient_budget = TransformBudget::new((outer.len() + inner.len() + 4_096) as u64);
    let crypto = CapturingSha1Crypto::new();
    let verification = verify_first_with_options(&doc, &crypto, sufficient_budget).unwrap();
    assert_eq!(crypto.captured(), vec![payload]);
    assert!(verification.references_valid());
}

#[test]
fn unsupported_transform_algorithm_is_rejected_as_such() {
    // A transform algorithm that is neither a known transform nor a canonicalization algorithm must
    // be rejected specifically as an unsupported *transform* (the `is_c14n_alg` match guard must not
    // treat it as a canonicalization algorithm).
    let transforms = "<Transform Algorithm=\"http://example.com/not-a-real-transform\"/>";
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(transforms, "aGVsbG8=")),
    ))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(err.context(), Some("unsupported Reference transform"));
}

#[test]
fn base64_transform_reference_digest_verifies() {
    // Object holds base64("some text"); the transform decodes it and SHA-1("some text") must match.
    let doc = Document::parse(StringEventReader::from_str(
        &(signature("c29tZSB0ZXh0", "N6pjx3OY2VRHMmLhoAV8HmMu2nc=")),
    ))
    .unwrap();
    let v = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap();
    assert!(
        v.references_valid(),
        "base64-transformed reference digest should match"
    );
    assert_eq!(v.references().len(), 1);
    assert_eq!(
        v.references()[0].nodes(),
        None,
        "base64 output has no in-document node identity"
    );
}

#[test]
fn base64_transform_wrong_digest_does_not_match() {
    // A well-formed but incorrect DigestValue (the digest of different text) must not match.
    let doc = Document::parse(StringEventReader::from_str(
        &(signature("c29tZSB0ZXh0", "u7onx0w8Jd2TMfn2jpOcKjUeyTo=")),
    ))
    .unwrap();
    let v = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap();
    assert!(!v.references_valid());
}

#[test]
fn base64_transform_invalid_base64_input_errors() {
    // '!' is not a base64 character, so the transform cannot produce octets and verification errors.
    let doc = Document::parse(StringEventReader::from_str(
        &(signature("not!base64", "N6pjx3OY2VRHMmLhoAV8HmMu2nc=")),
    ))
    .unwrap();
    let err = verify_first(&doc, &StrictAcceptingCrypto::real_digests()).unwrap_err();
    assert_eq!(
        err.context(),
        Some("base64 Transform input is not valid base64")
    );
}

#[test]
fn c14n11_coverage_distinguishes_literal_and_ancestor_adjusted_base_attributes() {
    for (ancestor, uri, literal_base_is_covered) in [
        ("xml:base='a/'", "", true),
        ("xml:base='a/'", "#signed", false),
        ("xml:lang='en'", "#signed", true),
    ] {
        let source = format!("<r {ancestor}><data id='signed' xml:base='b/'>payload</data></r>");
        let document = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let options = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri(HMAC_SHA1))
            .with_signature_parent(
                document
                    .document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap(),
            )
            .with_references(vec![
                SignReference::new(uri, DigestMethod::from_uri(SHA1))
                    .with_enveloped(true)
                    .with_canonicalization_method(CanonicalizationMethod::C14n11),
            ]);
        let signature = sign(&document, &options, &Crypto).unwrap();
        let signed = source.replace("</r>", &format!("{signature}</r>"));
        let document = Document::parse(StringEventReader::from_str(&signed)).unwrap();
        let verification = verify_first(&document, &Crypto).unwrap();
        assert!(verification.is_valid(), "{ancestor} {uri}");
        let data = document
            .cursor_descendants(document.root_handle().as_node())
            .find(|&node| document.local_name(node) == Some("data"))
            .unwrap();
        let base = document
            .cursor_attributes(data)
            .find(|&node| {
                document.namespace_uri(node) == Some("http://www.w3.org/XML/1998/namespace")
                    && document.local_name(node) == Some("base")
            })
            .unwrap();
        let reference = &verification.references()[0];
        assert!(reference.covers(data));
        assert_eq!(
            reference.covers(base),
            literal_base_is_covered,
            "{ancestor} {uri}"
        );
    }
}

#[test]
fn changing_relative_base_query_fails_real_reference_verification() {
    let source = r#"<r xml:base="a/"><data id="signed" xml:base="c">payload</data></r>"#;
    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri(HMAC_SHA1))
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .with_references(vec![
            SignReference::new("#signed", DigestMethod::from_uri(SHA1))
                .with_canonicalization_method(CanonicalizationMethod::C14n11),
        ]);
    let signature = sign(&doc, &options, &Crypto).unwrap();
    let signed = source.replace("</r>", &format!("{signature}</r>"));
    let valid_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let valid = verify_first(&valid_doc, &Crypto).unwrap();
    assert!(valid.signature_valid());
    assert!(valid.references_valid());
    assert!(valid.is_valid());

    let changed = signed.replace(r#"xml:base="c""#, r#"xml:base="b?x/../c""#);
    assert_ne!(signed, changed);
    let changed_doc = Document::parse(StringEventReader::from_str(&changed)).unwrap();
    let invalid = verify_first(&changed_doc, &Crypto).unwrap();
    assert!(
        invalid.signature_valid(),
        "SignedInfo itself was not changed"
    );
    assert!(!invalid.references_valid());
    assert!(
        !invalid.is_valid(),
        "different effective xml:base must fail its reference digest"
    );
}

#[test]
fn transform_without_algorithm_is_rejected() {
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
    let malformed_sig = sig_xml.replace(
        r#"<ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"></ds:Transform>"#,
        "<ds:Transform></ds:Transform>",
    );
    let signed = format!("<doc><data>hello world</data>{malformed_sig}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let err = verify_first(&signed_doc, &MockCrypto).expect_err("missing Algorithm must fail");
    assert_eq!(err.context(), Some("Transform missing Algorithm"));
}

#[test]
fn trailing_transforms_after_canonicalization_are_rejected() {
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
    let original = concat!(
        r#"<ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"></ds:Transform>"#,
        r#"<ds:Transform Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"></ds:Transform>"#
    );
    let reordered = concat!(
        r#"<ds:Transform Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"></ds:Transform>"#,
        r#"<ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"></ds:Transform>"#
    );
    // Re-sign after editing SignedInfo: the transform chain runs only for an authentic signature.
    let malformed_sig = resign_signature_value(&sig_xml.replace(original, reordered));
    let signed = format!("<doc><data>hello world</data>{malformed_sig}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let order_err =
        verify_first(&signed_doc, &MockCrypto).expect_err("invalid transform order must fail");
    assert_eq!(
        order_err.context(),
        Some("enveloped-signature transform requires a node-set input"),
        "a c14n-then-enveloped chain must be rejected: enveloped needs a node-set, not octets",
    );
}

#[test]
fn reference_without_canonicalization_transform_uses_xml10_default() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="p">hello world</data></doc>"#,
    ))
    .unwrap();
    let sig_xml = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .with_references(vec![SignReference::new("#p", DigestMethod::from_uri(SHA))]),
        &MockCrypto,
    )
    .unwrap();
    let transform = format!(
        r#"<ds:Transforms><ds:Transform Algorithm="{C14N_1_0}"></ds:Transform></ds:Transforms>"#
    );
    let without_transforms = resign_signature_value(&sig_xml.replace(&transform, ""));
    let signed = format!(r#"<doc><data id="p">hello world</data>{without_transforms}</doc>"#);
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    assert!(verify_first(&signed_doc, &MockCrypto).unwrap().is_valid());
}

#[test]
fn enveloped_reference_without_explicit_c14n_transform_uses_xml10_default() {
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
    let c14n_transform = format!(r#"<ds:Transform Algorithm="{C14N_1_0}"></ds:Transform>"#);
    let enveloped_only = resign_signature_value(&sig_xml.replace(&c14n_transform, ""));
    let signed = format!("<doc><data>hello world</data>{enveloped_only}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    assert!(verify_first(&signed_doc, &MockCrypto).unwrap().is_valid());
}

#[test]
fn here_binds_the_xpath_parameter_element_for_exact_selection_and_coverage() {
    const EXPECTED: &[u8] =
        br#"<keep xmlns:ds="http://www.w3.org/2000/09/xmldsig#" signed="yes">chosen</keep>"#;
    let expression = "count(here()) = 1 and \
        count(here() | /root/ds:Signature/ds:SignedInfo/ds:Reference/ds:Transforms/ds:Transform/ds:XPath) = 1 \
        and ancestor-or-self::keep";
    let mut doc = fixture(
        r#"<target Id="t"><keep signed="yes">chosen</keep><drop unsigned="no">decoy</drop></target>"#,
        &reference("#t", &xpath(expression)),
    );
    doc.edit(named(&doc, "DigestValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(base64_encode(fnv1a(EXPECTED)))
        .unwrap();
    sign_info(&mut doc);

    assert_eq!(requested_bytes(&doc), EXPECTED);
    let result = verify_first(&doc, &MockCrypto).unwrap();
    assert!(result.is_valid());
    assert!(result.references_valid());
    let keep = named(&doc, "keep");
    let expected_nodes = [
        keep,
        doc.cursor_attributes(keep).next().unwrap(),
        doc.cursor_children(keep).next().unwrap(),
    ];
    assert_eq!(
        result.references()[0].nodes(),
        Some(expected_nodes.as_slice())
    );
    for node in doc.cursor_descendants(doc.root_handle().as_node()) {
        assert_eq!(result.covers(node), expected_nodes.contains(&node));
        for attribute in doc.cursor_attributes(node) {
            assert_eq!(
                result.covers(attribute),
                expected_nodes.contains(&attribute)
            );
        }
    }
}

#[test]
fn base64_consumes_only_selected_text_and_enveloped_exclusions() {
    for (expression, expected) in [
        ("self::text() and parent::a", b"f".as_slice()),
        ("false()", b"".as_slice()),
    ] {
        let mut doc = fixture(
            r#"<target Id="t"><a>Zg==</a><b>!</b></target>"#,
            &reference("#t", &(xpath(expression) + &transform(TRANSFORM_BASE64))),
        );
        seal(&mut doc);
        assert_eq!(requested_bytes(&doc), expected);
    }
    let mut doc = fixture(
        "Zg==",
        &reference(
            "",
            &(transform(TRANSFORM_ENVELOPED) + &transform(TRANSFORM_BASE64)),
        ),
    );
    seal(&mut doc);
    assert_eq!(requested_bytes(&doc), b"f");
}

#[test]
fn xpath_parameter_rejects_foreign_decoy_elements() {
    let transforms = format!(
        r#"<ds:Transform Algorithm="{TRANSFORM_XPATH}"><wrong:XPath xmlns:wrong="urn:wrong">false()</wrong:XPath><ds:XPath>true()</ds:XPath></ds:Transform>"#
    );
    let doc = fixture(
        r#"<target Id="t">signed</target>"#,
        &reference("#t", &transforms),
    );
    let err = verify_first(&doc, &MockCrypto).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::UnsupportedFeature);

    // Without a foreign decoy, omitting <ds:XPath> fails post-authentication with missing <XPath>.
    let empty_xpath = format!(r#"<ds:Transform Algorithm="{TRANSFORM_XPATH}"/>"#);
    let mut missing = fixture(
        r#"<target Id="t">signed</target>"#,
        &reference("#t", &empty_xpath),
    );
    sign_info(&mut missing);
    assert_eq!(
        verify_first(&missing, &MockCrypto).unwrap_err().context(),
        Some("XPath transform missing <XPath> element")
    );
}

#[test]
fn xslt_transform_rejects_stylesheet_outside_xslt_namespace() {
    for local in ["stylesheet", "transform"] {
        let transforms = format!(
            concat!(
                r#"<ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xslt-19991116">"#,
                r#"<{local} xmlns="urn:not-xslt" version="1.0"/>"#,
                r#"</ds:Transform>"#,
            ),
            local = local,
        );
        let doc = fixture(
            r#"<target Id="t">signed</target>"#,
            &reference("#t", &transforms),
        );
        let err = verify_first(&doc, &MockCrypto).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::UnsupportedFeature);

        #[cfg(feature = "dsig-xslt")]
        {
            let err =
                verify_first_with_xslt(&doc, &MockCrypto, TransformBudget::default()).unwrap_err();
            assert_eq!(err.category(), ErrorCategory::UnsupportedFeature);
        }
    }
}

#[test]
fn duplicate_xslt_stylesheet_is_rejected_and_xpath_comment_and_base64_pi_work() {
    let dup_xslt = concat!(
        r#"<ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xslt-19991116">"#,
        r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
        r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#,
        r#"</ds:Transform>"#,
    );
    let dup_doc = fixture(
        r#"<target Id="t">signed</target>"#,
        &reference("#t", dup_xslt),
    );
    let err = verify_first(&dup_doc, &MockCrypto).unwrap_err();
    assert_eq!(err.context(), Some("duplicate XSLT stylesheet element"));

    // Comment inside <ds:XPath> must be skipped while charging only text/CDATA nodes.
    let xpath_with_comment = format!(
        r#"<ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath><!--ignored-->true()</ds:XPath></ds:Transform>"#
    );
    let mut xpath_doc = fixture(
        r#"<target Id="t">payload</target>"#,
        &reference("#t", &xpath_with_comment),
    );
    seal(&mut xpath_doc);
    assert!(verify_first(&xpath_doc, &MockCrypto).unwrap().is_valid());

    // Base64-decoded XML containing a processing instruction fed into C14N charges PI bytes.
    let encoded_xml = base64_encode(b"<r><?pi data?>ok</r>");
    let base64_then_c14n = transform(TRANSFORM_BASE64) + &transform(C14N_1_0);
    let mut pi_doc = fixture(
        &format!(r#"<target Id="t">{encoded_xml}</target>"#),
        &reference("#t", &base64_then_c14n),
    );
    seal(&mut pi_doc);
    assert!(
        verify_first_with_options(&pi_doc, &MockCrypto, TransformBudget::default())
            .unwrap()
            .is_valid()
    );
    assert_eq!(requested_bytes(&pi_doc), b"<r><?pi data?>ok</r>");
}
