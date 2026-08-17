//! Robustness regression tests for `exemel-dsig`:
//!
//! * XML Signature Wrapping — [`Verification::covers`] identifies exactly *what* was signed, so an
//!   attacker who relocates the signed element cannot get `is_valid() == true` while the
//!   application reads attacker-controlled content.
//! * Two-phase verification — reference dereferencing, the transform chain, the XPath filter and
//!   the XSLT engine only ever run **after** the signature has authenticated.
//! * `ec:InclusiveNamespaces/@PrefixList` is parsed, so a WS-Security/SAML exclusive-c14n signature
//!   using it verifies correctly.
//! * [`verify_all`] checks every `ds:Signature` in a document, not just the first.
//! * `sign::escape` escapes tab/LF/CR, so those characters round-trip through an attribute value.

#![expect(clippy::unwrap_used, clippy::doc_markdown, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};

use crate::dsig_crypto::{
    DSIG_NS, EXC_C14N_NS, TRANSFORM_XPATH, TRANSFORM_XSLT, sign, verify_all, verify_first,
};
use crate::support::algorithms::{C14N_1_0, C14N_EXCLUSIVE};
use crate::support::mock_crypto::{MockCrypto, fnv1a};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::{Document, NodeHandle};
use exemel::dsig;
use exemel::dsig::CryptoRequest;
use exemel::dsig::SignatureStep;
use exemel::dsig::VerificationOptions;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
    Verification,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

// Helpers.

fn sign_options(uri: &str, canonicalization: &str, parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![
            SignReference::new(uri, DigestMethod::from_uri("urn:test:dig"))
                .with_canonicalization_method(
                    CanonicalizationMethod::try_from(canonicalization).unwrap(),
                ),
        ])
        .with_signature_parent(parent)
}

/// Sign `<data id="x">GOOD</data>` and return the `<ds:Signature>` element text.
fn signature_over_good_data(canonicalization: &str) -> String {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    sign(
        &src,
        &sign_options(
            "#x",
            canonicalization,
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap()
}

fn element_by_id(doc: &Document, id: &str) -> NodeHandle {
    doc.cursor_descendants(doc.root_handle().as_node())
        .find(|&n| {
            doc.kind(n) == NodeKind::Element
                && doc.cursor_attributes(n).any(|a| {
                    doc.local_name(a) == Some("Id") && doc.node_text(a).as_deref() == Some(id)
                })
        })
        .expect("element with the given Id")
}

/// Replace the `@@SIG@@` placeholder in `xml` with a `MockCrypto` signature over the document's
/// canonicalized `ds:SignedInfo`.
fn fill_signature_value(xml: &str, opts: &CanonicalizationEngine) -> String {
    xml.replace(
        "@@SIG@@",
        &STANDARD.encode(fnv1a(&signed_info_octets(xml, opts))),
    )
}

/// The canonical octets of the document's `ds:SignedInfo`.
fn signed_info_octets(xml: &str, opts: &CanonicalizationEngine) -> Vec<u8> {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let signed_info = doc
        .cursor_descendants(doc.root_handle().as_node())
        .find(|&n| doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("SignedInfo"))
        .expect("ds:SignedInfo");
    opts.collect_subtree(NavigatorExt::node(&doc, signed_info).expect("retained source node"))
        .into_bytes()
}

/// The first child element of the document element — what a naive application reads.
fn application_visible_element(doc: &Document) -> NodeHandle {
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("document element");
    doc.child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .expect("a child element")
}

fn verify_ok(doc: &Document) -> Verification {
    verify_first(doc, &MockCrypto).expect("verification must not error")
}

// XML Signature Wrapping: verification identifies exactly what was signed.

/// **Attack (a): relocate the signed element into `ds:Object` under Exclusive C14N.**
///
/// The attacker takes a document legitimately signed over `<data id="x">GOOD</data>`, moves that
/// element inside the signature's own `<ds:Object>`, and puts their own `<data id="y">EVIL</data>`
/// where the application looks. Under Exclusive C14N the relocated element canonicalizes to exactly
/// the same octets, and the ids stay unique so the duplicate-id defence never fires: the signature
/// still verifies.
///
/// That is unavoidable — the signature *is* valid over the content it covers. What must not happen
/// is the application being unable to tell that the content it is about to read is not that
/// content.
#[test]
fn wrapping_attack_relocating_signed_element_into_ds_object_is_not_reported_as_signed() {
    let signature = signature_over_good_data(C14N_EXCLUSIVE);
    let wrapped = format!(
        r#"<doc><data id="y">EVIL</data>{}</doc>"#,
        signature.replace(
            "</ds:Signature>",
            r#"<ds:Object><data id="x">GOOD</data></ds:Object></ds:Signature>"#,
        )
    );
    let doc = Document::parse(StringEventReader::from_str(&wrapped)).unwrap();

    let verification = verify_ok(&doc);
    assert!(
        verification.is_valid(),
        "the wrapping attack does produce a cryptographically valid signature — that is the premise"
    );

    // The application-visible element is the attacker's.
    let visible = application_visible_element(&doc);
    assert_eq!(doc.string_value(visible), "EVIL");
    assert!(
        !verification.covers(visible),
        "attacker-controlled content must never be reported as signed"
    );

    // What the signature actually covered is the copy buried inside the signature.
    let signed = verification.references();
    assert_eq!(signed.len(), 1);
    let anchor = signed[0].anchor().expect("a same-document anchor");
    assert_eq!(doc.string_value(anchor), "GOOD");
    assert!(verification.covers(anchor));
    assert_ne!(anchor, visible);
    assert!(
        doc.cursor_ancestors(anchor)
            .any(|a| doc.local_name(a) == Some("Object")),
        "the signed copy was relocated into ds:Object"
    );

    assert!(
        verification.suspicious_wrapping(),
        "signed content nested inside the signature is a wrapping shape and must be flagged"
    );
}

/// **Attack (b): prepend a shadowing sibling under Inclusive C14N 1.0.**
///
/// The signed `<data id="x">GOOD</data>` is left exactly where it was, and the attacker simply
/// prepends `<data id="y">EVIL</data>` before it. An application that reads "the first `<data>`
/// child" reads the attacker's element; the signature is untouched and still verifies.
#[test]
fn wrapping_attack_prepending_a_shadowing_sibling_is_not_reported_as_signed() {
    let signature = signature_over_good_data(C14N_1_0);
    let wrapped =
        format!(r#"<doc><data id="y">EVIL</data><data id="x">GOOD</data>{signature}</doc>"#);
    let doc = Document::parse(StringEventReader::from_str(&wrapped)).unwrap();

    let verification = verify_ok(&doc);
    assert!(verification.is_valid(), "the signature itself is untouched");

    let visible = application_visible_element(&doc);
    assert_eq!(doc.string_value(visible), "EVIL");
    assert!(
        !verification.covers(visible),
        "the shadowing sibling must never be reported as signed"
    );

    let anchor = verification.references()[0]
        .anchor()
        .expect("a same-document anchor");
    assert_eq!(doc.string_value(anchor), "GOOD");
    assert!(verification.covers(anchor));

    assert!(
        verification.suspicious_wrapping(),
        "an uncovered same-named sibling of the signed element must be flagged"
    );
}

/// The counterpart of the two attacks: an ordinary signature reports the element it signed, covers
/// its whole subtree, and is *not* flagged as suspicious (so the flag stays meaningful).
#[test]
fn ordinary_signature_reports_the_element_it_signed() {
    let signature = signature_over_good_data(C14N_1_0);
    let doc = Document::parse(StringEventReader::from_str(
        &(format!(r#"<doc><data id="x">GOOD</data>{signature}</doc>"#)),
    ))
    .unwrap();

    let verification = verify_ok(&doc);
    assert!(verification.is_valid());
    assert!(!verification.suspicious_wrapping());

    let visible = application_visible_element(&doc);
    assert_eq!(doc.string_value(visible), "GOOD");
    assert!(verification.covers(visible));

    let signed = &verification.references()[0];
    assert_eq!(signed.uri(), "#x");
    assert_eq!(signed.anchor(), Some(visible));
    // The covered node-set is the element's whole subtree: the element, its `id` attribute and its
    // text node — and no namespace nodes, which do not exist in the caller's document.
    let nodes = signed.nodes().expect("in-document node identity");
    assert!(nodes.contains(&visible));
    assert!(
        nodes
            .iter()
            .all(|&n| doc.kind(n) != NodeKind::Namespace && n != verification.signature())
    );
    for child in doc.cursor_children(visible) {
        assert!(signed.covers(child));
    }
}

/// A signature that does not verify signs nothing: the covered node-set is empty, so a caller that
/// gates on `covers()` cannot be tricked into consuming content from a failed verification.
#[test]
fn failed_verification_covers_nothing() {
    let signature = signature_over_good_data(C14N_1_0);
    let doc = Document::parse(StringEventReader::from_str(
        &(format!(r#"<doc><data id="x">EVIL</data>{signature}</doc>"#)),
    ))
    .unwrap();

    let verification = verify_ok(&doc);
    assert!(!verification.is_valid());
    assert_eq!(verification.references(), []);
    assert!(!verification.covers(application_visible_element(&doc)));
    assert!(!verification.suspicious_wrapping());
}

// No attacker-controlled work runs before authentication.

/// Build a document whose `SignedInfo` carries `transforms` on its single `Reference`. The
/// `SignatureValue` is deliberately *not* recomputed, so the signature cannot authenticate: any
/// work these transforms would cause is work an attacker with no key can trigger.
fn unauthenticated_document_with_transforms(transforms: &str) -> Document {
    let signature = signature_over_good_data(C14N_1_0)
        .replace("<ds:Transforms>", &format!("<ds:Transforms>{transforms}"));
    Document::parse(StringEventReader::from_str(
        &(format!(r#"<doc><data id="x">GOOD</data>{signature}</doc>"#)),
    ))
    .unwrap()
}

/// An unauthenticated signature must not cause a single `Reference` to be dereferenced: a URI that
/// resolves to nothing is not even an error, because resolution never happens.
#[test]
fn unauthenticated_signature_does_not_dereference_references() {
    let signature = signature_over_good_data(C14N_1_0).replace(r##"URI="#x""##, r##"URI="#gone""##);
    let doc = Document::parse(StringEventReader::from_str(
        &(format!(r#"<doc><data id="x">GOOD</data>{signature}</doc>"#)),
    ))
    .unwrap();

    let verification = verify_ok(&doc);
    assert!(!verification.signature_valid());
    assert!(
        !verification.references_valid(),
        "references that were never checked must not be reported as valid"
    );
    assert!(!verification.is_valid());
}

/// An unauthenticated signature must not run its transform chain at all — not even far enough to
/// discover that a transform algorithm is unsupported.
#[test]
fn unauthenticated_signature_does_not_run_transforms() {
    let doc = unauthenticated_document_with_transforms(
        r#"<ds:Transform Algorithm="urn:attacker:transform"></ds:Transform>"#,
    );
    let verification = verify_ok(&doc);
    assert!(!verification.is_valid());
}

/// The XPath filter transform evaluates an attacker-supplied expression once per node. An
/// unauthenticated signature must not get as far as *compiling* it, let alone evaluating it.
#[test]
fn unauthenticated_signature_does_not_compile_attacker_xpath() {
    let doc = unauthenticated_document_with_transforms(&format!(
        r#"<ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath>this is ((not a valid xpath</ds:XPath></ds:Transform>"#
    ));
    let verification = verify_ok(&doc);
    assert!(!verification.is_valid());
}

/// The XSLT transform hands an attacker-supplied program to a Turing-complete engine. An
/// unauthenticated signature must not reach it — here the transform is not even well formed, so
/// any attempt to run it is an error.
#[test]
fn unauthenticated_signature_does_not_execute_attacker_xslt() {
    let doc = unauthenticated_document_with_transforms(&format!(
        r#"<ds:Transform Algorithm="{TRANSFORM_XSLT}"></ds:Transform>"#
    ));
    let verification = verify_ok(&doc);
    assert!(!verification.is_valid());
}

/// The flip side: once the signature *has* authenticated, an unsupported transform is still a hard
/// error. Without this the tests above would also pass on a `verify()` that silently swallowed
/// every transform failure.
#[test]
fn authenticated_signature_rejects_an_unsupported_transform() {
    let xml = fill_signature_value(
        &authenticated_template(
            r#"<ds:Transform Algorithm="urn:attacker:transform"></ds:Transform>"#,
        ),
        &CanonicalizationEngine::builder().build(),
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    verify_first(&doc, &MockCrypto)
        .expect_err("an unsupported transform on an authenticated signature is an error");
}

#[track_caller]
fn assert_rejected_before_authentication(xml: &str, expected: &str) {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    let options = VerificationOptions::new();
    assert_eq!(
        dsig::verify_first(&doc).expect_err(expected).context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_first_with_options(&doc, &options)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_all(&doc).expect_err(expected).context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_all_with_options(&doc, &options)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_first_incremental(&doc, &memory)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_first_incremental_with_options(&doc, &options, &memory)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_all_incremental(&doc, &memory)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
    assert_eq!(
        dsig::verify_all_incremental_with_options(&doc, &options, &memory)
            .expect_err(expected)
            .context(),
        Some(expected)
    );
}

#[test]
fn inclusive_prefix_lists_are_admitted_before_authentication() {
    let template = authenticated_template("")
        .replace("@@SIG@@", "AA==")
        .replace(C14N_1_0, C14N_EXCLUSIVE);
    for list in ["p ".repeat(257), "p".repeat(65_537)] {
        let xml = template.replace(
            "</ds:CanonicalizationMethod>",
            &format!("<ec:InclusiveNamespaces xmlns:ec='{EXC_C14N_NS}' PrefixList='{list}'/></ds:CanonicalizationMethod>"),
        );
        assert_rejected_before_authentication(
            &xml,
            "InclusiveNamespaces PrefixList limit exceeded",
        );
    }
    for list in ["#default p p missing ".repeat(64), "p".repeat(65_536)] {
        let xml = template.replace(
            "</ds:CanonicalizationMethod>",
            &format!("<ec:InclusiveNamespaces xmlns:ec='{EXC_C14N_NS}' PrefixList='{list}'/></ds:CanonicalizationMethod>"),
        );
        assert_reaches_the_crypto_request(&xml);
    }
}

fn assert_reaches_the_crypto_request(xml: &str) {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert!(matches!(
        dsig::verify_first(&doc).unwrap(),
        SignatureStep::Crypto(CryptoRequest::Verify(_))
    ));
}

#[test]
fn nested_signatures_inside_signed_info_are_rejected_without_rewriting() {
    let template = authenticated_template("").replace("@@SIG@@", "AA==");
    for insertion in ["<ds:Signature/>", "<extension><ds:Signature/></extension>"] {
        let xml = template.replace("</ds:SignedInfo>", &format!("{insertion}</ds:SignedInfo>"));
        assert_rejected_before_authentication(
            &xml,
            "ds:Signature inside SignedInfo is not supported",
        );
    }
}

#[test]
fn canonical_signed_info_and_signature_count_have_fixed_admission_limits() {
    let template = authenticated_template("").replace("@@SIG@@", "AA==");
    let xml = template.replace(
        "</ds:SignedInfo>",
        &format!("{}x</ds:SignedInfo>", " ".repeat(1 << 20)),
    );
    assert_rejected_before_authentication(&xml, "canonical SignedInfo exceeds 1 MiB");
    let xml = format!(
        "<root xmlns:ds='{DSIG_NS}'>{}</root>",
        "<ds:Signature/>".repeat(65)
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    assert_eq!(
        dsig::verify_all(&doc).err().unwrap().context(),
        Some("signature count exceeds 64")
    );
    assert_eq!(
        dsig::verify_all_incremental(&doc, &memory)
            .err()
            .unwrap()
            .context(),
        Some("signature count exceeds 64")
    );
    let xml = format!("<root>{}</root>", template.repeat(64));
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let results = verify_all(&doc, &MockCrypto).unwrap();
    assert_eq!(results.len(), 64);
    assert!(results.iter().all(|result| !result.signature_valid()));
}

#[test]
fn canonical_signed_info_of_exactly_one_mebibyte_reaches_the_crypto_request() {
    let template = authenticated_template("").replace("@@SIG@@", "AA==");
    let engine = CanonicalizationEngine::builder().build();
    let unpadded = signed_info_octets(&template, &engine).len();
    let padded = |spaces: usize| {
        template.replace(
            "</ds:SignedInfo>",
            &format!("{}</ds:SignedInfo>", " ".repeat(spaces)),
        )
    };
    let xml = padded((1 << 20) - unpadded);
    assert_eq!(signed_info_octets(&xml, &engine).len(), 1 << 20);
    assert_reaches_the_crypto_request(&xml);
    assert_rejected_before_authentication(
        &padded((1 << 20) - unpadded + 1),
        "canonical SignedInfo exceeds 1 MiB",
    );
}

/// A `SignedInfo` whose `SignatureValue` is filled in by [`fill_signature_value`], so the signature
/// authenticates and phase 2 actually runs. The digest is deliberately wrong; that does not matter
/// for the tests that use it.
fn authenticated_template(transforms: &str) -> String {
    format!(
        concat!(
            r#"<doc><data id="x">GOOD</data><ds:Signature xmlns:ds="{ns}">"#,
            r#"<ds:SignedInfo><ds:CanonicalizationMethod Algorithm="{c14n}"></ds:CanonicalizationMethod>"#,
            r#"<ds:SignatureMethod Algorithm="urn:test:sig"></ds:SignatureMethod>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms>{transforms}</ds:Transforms>"##,
            r#"<ds:DigestMethod Algorithm="urn:test:dig"></ds:DigestMethod>"#,
            r#"<ds:DigestValue>AAAAAAAAAAA=</ds:DigestValue></ds:Reference></ds:SignedInfo>"#,
            r#"<ds:SignatureValue>@@SIG@@</ds:SignatureValue></ds:Signature></doc>"#,
        ),
        ns = DSIG_NS,
        c14n = C14N_1_0,
        transforms = transforms,
    )
}

/// An authenticated signature may still chain an unbounded number of transforms; the chain length
/// is capped so a signature cannot ask for arbitrarily much work.
#[test]
fn transform_chain_length_is_bounded() {
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(33)),
    ))
    .unwrap();
    let err =
        verify_first(&doc, &MockCrypto).expect_err("an over-long transform chain must be refused");
    assert!(
        format!("{err}").contains("too many transforms"),
        "refused for the wrong reason: {err}"
    );
}

/// The positive control at the boundary: a chain of exactly `MAX_TRANSFORMS` is legal and must not
/// be refused for its length.
///
/// Without this, `>`→`>=` survives — and that mutation rejects a *valid* signature, which is the
/// worse of the two failure directions for a verifier and the one a negative-only test cannot see.
/// The digest in the template is deliberately wrong, so verification still fails; what matters is
/// that it fails for the digest rather than for the chain length.
#[test]
fn transform_chain_of_exactly_the_limit_is_not_refused_for_its_length() {
    let doc = Document::parse(StringEventReader::from_str(
        &(signature_with_transforms(32)),
    ))
    .unwrap();
    if let Err(err) = verify_first(&doc, &MockCrypto) {
        assert!(
            !format!("{err}").contains("too many transforms"),
            "a chain of exactly the permitted length was refused for its length: {err}"
        );
    }
}

/// An authenticated signature whose single reference chains `count` no-op canonicalization
/// transforms.
fn signature_with_transforms(count: usize) -> String {
    let one = format!(r#"<ds:Transform Algorithm="{C14N_1_0}"></ds:Transform>"#);
    fill_signature_value(
        &authenticated_template(&one.repeat(count)),
        &CanonicalizationEngine::builder().build(),
    )
}

// ec:InclusiveNamespaces/@PrefixList is honoured.

/// A WS-Security-shaped signature: Exclusive C14N with an `ec:InclusiveNamespaces` `PrefixList`
/// naming a prefix that is *not* visibly utilized by the signed subtree. Ignoring the list changes
/// the canonical octets, so such a signature could not verify at all.
#[test]
fn exclusive_c14n_prefix_list_is_honoured() {
    let template = format!(
        concat!(
            r#"<soap:Envelope xmlns:soap="urn:soap" xmlns:wsse="urn:wsse">"#,
            r#"<soap:Body Id="b"><data>GOOD</data></soap:Body>"#,
            r#"<ds:Signature xmlns:ds="{ns}"><ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="{exc}"></ds:CanonicalizationMethod>"#,
            r#"<ds:SignatureMethod Algorithm="urn:test:sig"></ds:SignatureMethod>"#,
            r##"<ds:Reference URI="#b"><ds:Transforms><ds:Transform Algorithm="{exc}">"##,
            r#"<ec:InclusiveNamespaces xmlns:ec="{ec}" PrefixList="wsse"></ec:InclusiveNamespaces>"#,
            r#"</ds:Transform></ds:Transforms>"#,
            r#"<ds:DigestMethod Algorithm="urn:test:dig"></ds:DigestMethod>"#,
            r#"<ds:DigestValue>@@DIGEST@@</ds:DigestValue></ds:Reference></ds:SignedInfo>"#,
            r#"<ds:SignatureValue>@@SIG@@</ds:SignatureValue></ds:Signature></soap:Envelope>"#,
        ),
        ns = DSIG_NS,
        exc = C14N_EXCLUSIVE,
        ec = EXC_C14N_NS,
    );

    let staged = Document::parse(StringEventReader::from_str(&template)).unwrap();
    let body = element_by_id(&staged, "b");
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["wsse".to_string()])
        .build();
    let with_list =
        opts.collect_subtree(NavigatorExt::node(&staged, body).expect("retained source node"));
    let without_list = (CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build())
    .collect_subtree(NavigatorExt::node(&staged, body).expect("retained source node"));
    assert_ne!(
        with_list, without_list,
        "the PrefixList must actually change the canonical octets, or this test proves nothing"
    );

    let xml = fill_signature_value(
        &template.replace("@@DIGEST@@", &STANDARD.encode(fnv1a(with_list.as_bytes()))),
        &CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build(),
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    let verification = verify_ok(&doc);
    assert!(
        verification.is_valid(),
        "a signature using ec:InclusiveNamespaces/@PrefixList must verify"
    );
    assert!(verification.covers(element_by_id(&doc, "b")));
}

// Every signature in a document can be verified, not just the first.

/// An attacker who can prepend their own `ds:Signature` chooses which one a first-signature-only
/// verifier checks. `verify_all` returns a verdict for each, each naming its own signature element.
#[test]
fn every_signature_in_the_document_can_be_verified() {
    let good = signature_over_good_data(C14N_1_0);
    // The attacker's signature: the same SignedInfo with a SignatureValue they cannot compute.
    let attacker = {
        let start = good.find("<ds:SignatureValue>").unwrap();
        let end = good.find("</ds:SignatureValue>").unwrap();
        format!(
            "{}<ds:SignatureValue>AAAAAAAAAAA={}",
            &good[..start],
            &good[end..]
        )
    };
    let doc = Document::parse(StringEventReader::from_str(
        &(format!(r#"<doc><data id="x">GOOD</data>{attacker}{good}</doc>"#)),
    ))
    .unwrap();

    // The first signature is the attacker's, and it does not verify.
    assert!(!verify_ok(&doc).is_valid());

    let all = verify_all(&doc, &MockCrypto).unwrap();
    assert_eq!(all.len(), 2, "both signatures must be reported");
    assert!(!all[0].is_valid());
    assert!(all[1].is_valid());
    assert_ne!(all[0].signature(), all[1].signature());
    assert!(all[1].covers(application_visible_element(&doc)));
    assert!(!all[0].covers(application_visible_element(&doc)));
}

// A document with no `ds:Signature` at all.

#[test]
fn verify_first_rejects_a_document_with_no_signature() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data id=\"x\">GOOD</data></doc>",
    ))
    .unwrap();

    let err = verify_first(&doc, &MockCrypto).unwrap_err();

    assert_eq!(
        err.context(),
        Some("no ds:Signature element found in the document")
    );
}

#[test]
fn verify_all_rejects_a_document_with_no_signature() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data id=\"x\">GOOD</data></doc>",
    ))
    .unwrap();

    let err = verify_all(&doc, &MockCrypto).unwrap_err();

    assert_eq!(
        err.context(),
        Some("no ds:Signature element found in the document")
    );
}

// Escaping of tab/LF/CR when emitting a signature.

/// An XML parser normalizes literal tab/LF/CR inside an attribute value to spaces. Emitting them
/// raw therefore means the algorithm URIs that come back out of the emitted signature are not the
/// ones that went in.
#[test]
fn signature_method_uri_with_whitespace_round_trips() {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let method = "urn:test:a\tb\nc\rd";
    let options = sign_options(
        "#x",
        C14N_1_0,
        src.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .with_signature_method(SignatureMethod::from_uri(method));
    let methods = [method];
    let crypto = crate::support::mock_crypto::StrictFnvCrypto::new(&["urn:test:dig"], &methods);
    let signature = sign(&src, &options, &crypto).unwrap();

    let doc = Document::parse(StringEventReader::from_str(&signature)).unwrap();
    let sig_method = doc
        .cursor_descendants(doc.root_handle().as_node())
        .find(|&n| {
            doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("SignatureMethod")
        })
        .expect("ds:SignatureMethod");
    assert_eq!(
        doc.resolve(sig_method)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("Algorithm")
            .as_deref(),
        Some(method),
        "tab/LF/CR must survive the emitted attribute value"
    );
}

use crate::c14n_collected::CollectCanonicalization as _;
