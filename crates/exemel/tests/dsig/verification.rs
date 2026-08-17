//! Signature verification verdicts and the coverage they report.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test assertions"
)]

use crate::c14n_collected::CollectCanonicalization as _;
use crate::dsig_crypto::{
    DSIG_NS, TRANSFORM_BASE64, drive, sign, verify, verify_first, verify_with_options,
};
#[cfg(feature = "readonly-dom")]
use crate::dsig_crypto::{verify_all, verify_all_with_options, verify_first_with_options};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::{C14N_1_0, C14N_1_0_COMMENTS, C14N_EXCLUSIVE, HMAC_SHA1};
use crate::support::fixture::{
    base64_encode, fixture, named, reference, requested_bytes, seal, transform, xpath,
};
use crate::support::mock_crypto::{
    MockCrypto, RejectVerifyCrypto, SHA, SIG, StrictAcceptingCrypto, fnv1a, options,
    resign_signature_value,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::{Navigator, ReadOnlyDocument};
use exemel::dsig::Verification;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions, TransformBudget,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

const ACCEPTING_CRYPTO: StrictAcceptingCrypto = StrictAcceptingCrypto::with_constant_digest(1, 1);

#[test]
fn tampering_with_content_breaks_the_reference_digest() {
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
    let tampered = format!("<doc><data>HELLO WORLD</data>{sig_xml}</doc>");
    let tampered_doc = Document::parse(StringEventReader::from_str(&tampered)).unwrap();
    let result = verify_first(&tampered_doc, &MockCrypto).unwrap();
    assert!(
        !result.references_valid(),
        "digest should not match tampered content"
    );
    assert!(!result.is_valid());
}

#[test]
fn wrong_key_breaks_the_signature() {
    let doc = Document::parse(StringEventReader::from_str("<doc><data>x</data></doc>")).unwrap();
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
    let signed = format!("<doc><data>x</data>{sig_xml}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let result = verify_first(&signed_doc, &RejectVerifyCrypto).unwrap();
    // The signature check fails, and because references are dereferenced only *after* the
    // signature authenticates, nothing else is checked and nothing is reported as signed.
    assert!(!result.signature_valid());
    assert!(!result.references_valid());
    assert!(!result.is_valid());
    assert_eq!(result.references(), []);
}

#[test]
fn verify_rejects_structural_and_reference_errors() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data id=\"p\">hello world</data></doc>",
    ))
    .unwrap();
    let err = verify_first(&doc, &MockCrypto).expect_err("document has no signature");
    assert_eq!(
        err.context(),
        Some("no ds:Signature element found in the document")
    );
    let err = verify(
        &doc,
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
        &MockCrypto,
    )
    .expect_err("verify requires a ds:Signature node");
    assert_eq!(err.context(), Some("node is not a ds:Signature element"));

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

    let no_references = sig_xml.replace(
        &format!(
            r##"<ds:Reference URI="#p"><ds:Transforms><ds:Transform Algorithm="{C14N_1_0}"></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm="{SHA}"></ds:DigestMethod><ds:DigestValue>"##
        ),
        "<ds:Reference-disabled><ds:DigestValue>",
    );
    let no_references = no_references.replace(
        "</ds:DigestValue></ds:Reference>",
        "</ds:DigestValue></ds:Reference-disabled>",
    );
    let signed = format!(r#"<doc><data id="p">hello world</data>{no_references}</doc>"#);
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let err = verify_first(&signed_doc, &MockCrypto).expect_err("SignedInfo has no references");
    assert_eq!(err.context(), Some("SignedInfo has no Reference"));

    for (malformed_sig, expected) in [
        (
            // Re-signed: an unresolvable reference is only reached once the signature is authentic.
            resign_signature_value(&sig_xml.replace(r##"URI="#p""##, r##"URI="#missing""##)),
            "Reference URI fragment does not match any element id",
        ),
        (
            sig_xml.replace(
                &format!(r#"Algorithm="{C14N_1_0}""#),
                r#"Algorithm="urn:unsupported-canonicalization""#,
            ),
            "unsupported canonicalization algorithm",
        ),
        (
            sig_xml.replace("<ds:SignatureValue>", "<ds:SignatureValue>@@"),
            "SignatureValue is not valid base64",
        ),
        (
            sig_xml.replace("<ds:DigestValue>", "<ds:DigestValue>@@"),
            "DigestValue is not valid base64",
        ),
    ] {
        let signed = format!(r#"<doc><data id="p">hello world</data>{malformed_sig}</doc>"#);
        let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
        let err =
            verify_first(&signed_doc, &MockCrypto).expect_err("malformed signature must fail");
        assert_eq!(err.context(), Some(expected));
    }

    let unsupported_signed_info_c14n = sig_xml.replacen(
        &format!(r#"<ds:CanonicalizationMethod Algorithm="{C14N_1_0}""#),
        r#"<ds:CanonicalizationMethod Algorithm="urn:unsupported-canonicalization""#,
        1,
    );
    let signed =
        format!(r#"<doc><data id="p">hello world</data>{unsupported_signed_info_c14n}</doc>"#);
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let err = verify_first(&signed_doc, &MockCrypto).expect_err("unsupported SignedInfo c14n");
    assert_eq!(
        err.context(),
        Some("unsupported canonicalization algorithm")
    );
}

#[test]
fn wrapping_detection_uses_any_reference_and_failed_verification_clears_coverage() {
    let unsigned = Document::parse(StringEventReader::from_str(
        r#"<root><item Id="a">good</item><other Id="b">stable</other></root>"#,
    ))
    .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![
            SignReference::new("#a", DigestMethod::from_uri(SHA)),
            SignReference::new("#b", DigestMethod::from_uri(SHA)),
        ])
        .with_signature_parent(
            unsigned
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = sign(&unsigned, &options, &MockCrypto).unwrap();

    let wrapped = Document::parse(StringEventReader::from_str(&(format!(
        r#"<root><item>shadow</item><item Id="a">good</item><other Id="b">stable</other>{signature}</root>"#
    ))))
    .unwrap();
    let valid = verify_first(&wrapped, &MockCrypto).unwrap();
    assert!(valid.is_valid());
    assert_eq!(valid.references().len(), 2);
    assert!(
        valid.suspicious_wrapping(),
        "one suspicious reference is sufficient even when another is ordinary"
    );

    let tampered = Document::parse(StringEventReader::from_str(&(format!(
        r#"<root><item>shadow</item><item Id="a">good</item><other Id="b">changed</other>{signature}</root>"#
    ))))
    .unwrap();
    let invalid = verify_first(&tampered, &MockCrypto).unwrap();
    assert!(!invalid.is_valid());
    assert_eq!(invalid.references(), []);
    assert!(!invalid.suspicious_wrapping());
}

#[test]
fn public_signed_document_verifies_and_wrong_signature_namespace_is_rejected() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<root><payload>value</payload></root>",
    ))
    .unwrap();
    let xml = sign(
        &doc,
        &SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri("urn:test-signature"))
            .with_references(vec![
                SignReference::new("", DigestMethod::from_uri("urn:test-digest"))
                    .with_enveloped(true),
            ]),
        &ACCEPTING_CRYPTO,
    )
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&xml))
        .unwrap();
    let signature = doc
        .resolve(root)
        .unwrap()
        .children()
        .last()
        .unwrap()
        .handle();
    assert!(
        verify_with_options(
            &doc,
            signature,
            &ACCEPTING_CRYPTO,
            TransformBudget::unlimited()
        )
        .is_ok()
    );

    let wrong = Document::parse(StringEventReader::from_str(
        r#"<x:Signature xmlns:x="urn:not-dsig"/>"#,
    ))
    .unwrap();
    let wrong_node = wrong
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        verify_with_options(
            &wrong,
            wrong_node,
            &ACCEPTING_CRYPTO,
            TransformBudget::unlimited()
        )
        .unwrap_err()
        .context(),
        Some("node is not a ds:Signature element")
    );
}

#[test]
#[cfg(feature = "readonly-dom")]
fn read_only_navigator_verifies_with_original_node_handles() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<root><payload Id='p'>value</payload></root>",
    ))
    .unwrap();
    let xml = sign(
        &doc,
        &SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri("urn:test-signature"))
            .with_references(vec![
                SignReference::new("", DigestMethod::from_uri("urn:test-digest"))
                    .with_enveloped(true),
            ]),
        &ACCEPTING_CRYPTO,
    )
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&xml))
        .unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let signature = ro
        .cursor_descendants(ro.root_handle().as_node())
        .find(|&node| {
            ro.local_name(node) == Some("Signature") && ro.namespace_uri(node) == Some(DSIG_NS)
        })
        .unwrap();
    let payload = ro
        .child_elements(ro.cursor_first_child(ro.root_handle().as_node()).unwrap())
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let checked = verify(&ro, signature, &ACCEPTING_CRYPTO).unwrap();
    assert!(checked.is_valid());
    assert_eq!(checked.signature(), signature);
    assert!(checked.covers(payload));
    assert!(
        verify_with_options(
            &ro,
            signature,
            &ACCEPTING_CRYPTO,
            TransformBudget::unlimited()
        )
        .unwrap()
        .covers(payload)
    );
    assert!(
        verify_first(&ro, &ACCEPTING_CRYPTO)
            .unwrap()
            .covers(payload)
    );
    assert!(
        verify_first_with_options(&ro, &ACCEPTING_CRYPTO, TransformBudget::unlimited())
            .unwrap()
            .covers(payload)
    );
    assert!(verify_all(&ro, &ACCEPTING_CRYPTO).unwrap()[0].covers(payload));
    assert!(
        verify_all_with_options(&ro, &ACCEPTING_CRYPTO, TransformBudget::unlimited()).unwrap()[0]
            .covers(payload)
    );
    let borrowed: &dyn Navigator = &ro;
    assert!(
        verify_first(borrowed, &ACCEPTING_CRYPTO)
            .unwrap()
            .covers(payload)
    );
}

#[test]
fn verify_rejects_a_non_signature_node_exactly() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let error = dsig::verify_with_options(
        NavigatorExt::node(
            &doc,
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .expect("retained source node"),
        &dsig::VerificationOptions::default().with_transform_budget(TransformBudget::unlimited()),
    )
    .unwrap_err();
    assert_eq!(error.context(), Some("node is not a ds:Signature element"));
}

#[test]
fn verify_all_id_reuse_preserves_authentication_order_budgets_and_operation_lifetime() {
    let mut doc = fixture(r#"<target Id="t">payload</target>"#, &reference("#t", ""));
    seal(&mut doc);
    let signature_xml = CanonicalizationEngine::builder().build().collect_subtree(
        NavigatorExt::node(&doc, named(&doc, "Signature")).expect("retained source node"),
    );
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&signature_xml))
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&signature_xml))
        .unwrap();
    doc.edit(named(&doc, "Reference"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("URI", "#xpointer(id('t')/unsupported)")
        .unwrap();

    let mut requests = Vec::new();
    let results = {
        // 32 work steps plus the 77 canonical bytes of `target`, for each signature.
        let mut step = dsig::verify_all_with_options(
            &doc,
            &dsig::VerificationOptions::default()
                .with_transform_budget(TransformBudget::new(32 + 77)),
        )
        .unwrap();
        loop {
            step = match step {
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    requests.push("verify");
                    let valid = fnv1a(request.data()) == request.signature();
                    request.provide(valid).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                    requests.push("digest");
                    assert_eq!(
                        request.data(),
                        br#"<target xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="t">payload</target>"#,
                    );
                    let digest = fnv1a(request.data());
                    request.provide(digest).unwrap()
                }
                SignatureStep::Complete(results) => break results,
                SignatureStep::Crypto(_) => panic!("unexpected request"),
            };
        }
    };
    assert_eq!(requests, ["verify", "verify", "digest", "verify", "digest"]);
    assert_eq!(results.len(), 3);
    assert!(!results[0].is_valid());
    assert!(results[1..].iter().all(Verification::is_valid));
    let target = named(&doc, "target");
    assert!(results[1..].iter().all(|result| result.covers(target)));
    assert_eq!(
        results[1].references()[0].nodes(),
        results[2].references()[0].nodes(),
    );

    drop(dsig::verify_all(&doc).unwrap());
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str("<shadow Id='t'/>"))
        .unwrap();
    let error = drive(dsig::verify_all(&doc).unwrap(), &MockCrypto).unwrap_err();
    assert_eq!(
        error.context(),
        Some("Reference URI fragment does not match any element id"),
    );
}

#[test]
fn ownerless_attributes_and_omitted_comments_never_claim_authentication() {
    for explicit in [false, true] {
        let transforms = xpath("self::text() or self::comment() or name()='secret'")
            + &if explicit {
                transform(C14N_1_0)
            } else {
                String::new()
            };
        let mut doc = fixture(
            r#"<target Id="t" secret="first">kept<!--first--></target>"#,
            &reference("#xpointer(id('t'))", &transforms),
        );
        seal(&mut doc);
        let changed = doc.to_xml_string().unwrap().replace("first", "changed");
        let doc = Document::parse(StringEventReader::from_str(&changed)).unwrap();
        let result = verify_first(&doc, &MockCrypto).unwrap();
        assert!(result.is_valid());
        let target = named(&doc, "target");
        assert!(!result.covers(target));
        assert!(
            !result.covers(
                doc.cursor_attributes(target)
                    .find(|&node| doc.local_name(node) == Some("secret"))
                    .unwrap()
            )
        );
        assert!(
            !result.covers(
                doc.cursor_children(target)
                    .find(|&node| doc.kind(node) == NodeKind::Comment)
                    .unwrap()
            )
        );
        assert!(
            result.covers(
                doc.cursor_children(target)
                    .find(|&node| doc.kind(node) == NodeKind::Text)
                    .unwrap()
            )
        );
        assert_eq!(requested_bytes(&doc), b"kept");
    }
}

#[test]
fn included_attributes_and_comments_keep_positive_coverage() {
    for filtered in [false, true] {
        let transforms = if filtered {
            xpath("true()")
        } else {
            String::new()
        } + &transform(C14N_1_0_COMMENTS);
        let mut doc = fixture(
            r#"<target Id="t" secret="signed"><!--signed--></target>"#,
            &reference("#xpointer(id('t'))", &transforms),
        );
        seal(&mut doc);
        let result = verify_first(&doc, &MockCrypto).unwrap();
        let target = named(&doc, "target");
        assert!(result.covers(target));
        assert!(
            doc.cursor_attributes(target)
                .all(|node| result.covers(node))
        );
        assert!(result.covers(doc.cursor_children(target).next().unwrap()));
        let changed = Document::parse(StringEventReader::from_str(
            &(doc.to_xml_string().unwrap().replace("signed", "changed")),
        ))
        .unwrap();
        assert!(!verify_first(&changed, &MockCrypto).unwrap().is_valid());
    }
}

#[test]
fn coverage_and_base64_follow_reordered_document_not_handle_order() {
    for filtered in [false, true] {
        let transforms = if filtered {
            xpath("true()")
        } else {
            String::new()
        };
        let mut doc = fixture(
            r#"<target Id="t"><b>g==</b><a>Z</a></target>"#,
            &reference("#t", &transforms),
        );
        let target = named(&doc, "target");
        let a = named(&doc, "a");
        doc.edit(target).unwrap().prepend_child(a).unwrap();
        seal(&mut doc);
        let result = verify_first(&doc, &MockCrypto).unwrap();
        let nodes = result.references()[0].nodes().unwrap();
        assert!(
            nodes
                .windows(2)
                .all(|pair| doc.document_order(pair[0], pair[1]).is_lt())
        );
        assert!(nodes.iter().all(|&node| result.covers(node)));
        assert!(!result.covers(named(&doc, "Signature")));
        assert_eq!(
            nodes
                .iter()
                .copied()
                .filter(|&node| doc.kind(node) == NodeKind::Element)
                .collect::<Vec<_>>(),
            [target, a, named(&doc, "b")]
        );

        let transforms_node = named(&doc, "Transforms");
        doc.edit(transforms_node)
            .unwrap()
            .append_events(StringEventReader::from_str(&transform(TRANSFORM_BASE64)))
            .unwrap();
        seal(&mut doc);
        assert_eq!(requested_bytes(&doc), b"f");
        assert!(
            verify_first(&doc, &MockCrypto).unwrap().references()[0]
                .nodes()
                .is_none()
        );
    }
}

#[test]
fn namespace_coverage_distinguishes_signed_values_from_signed_bindings() {
    for (algorithm, authenticated) in [(C14N_1_0, true), (C14N_EXCLUSIVE, false)] {
        let mut doc = fixture(
            r#"<target Id="t" xmlns:p="urn:original">p:claim</target>"#,
            &reference("#t", &transform(algorithm)),
        );
        seal(&mut doc);
        let result = verify_first(&doc, &MockCrypto).unwrap();
        let target = named(&doc, "target");
        assert!(result.is_valid());
        assert!(result.covers(target));
        assert_eq!(
            result.authenticates_namespace_context(target),
            authenticated
        );
        assert_eq!(
            result.references()[0].authenticates_namespace_context(target),
            authenticated
        );
        let changed = Document::parse(StringEventReader::from_str(
            &doc.to_xml_string()
                .unwrap()
                .replace("urn:original", "urn:substituted"),
        ))
        .unwrap();
        let result = verify_first(&changed, &MockCrypto).unwrap();
        assert_eq!(result.is_valid(), !authenticated);
        assert!(!result.authenticates_namespace_context(named(&changed, "target")));
    }
}

#[test]
fn namespace_coverage_reads_axis_views_and_skips_explicit_xml_declarations() {
    use exemel::dom::NavigatorExt as _;

    for (algorithm, authenticated) in [(C14N_1_0, true), (C14N_EXCLUSIVE, false)] {
        let mut doc = fixture(
            r#"<target Id="t" xmlns:p="urn:p"><inner xmlns:xml="http://www.w3.org/XML/1998/namespace">p:claim</inner></target>"#,
            &reference("#t", &transform(algorithm)),
        );
        seal(&mut doc);
        let result = verify_first(&doc, &MockCrypto).unwrap();
        assert!(result.is_valid());
        assert_eq!(
            result.authenticates_namespace_context(named(&doc, "inner")),
            authenticated
        );

        let view = doc.namespace_axis_view().unwrap();
        let inner = view
            .document_element()
            .unwrap()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("inner"))
            .unwrap()
            .handle();
        let result = verify_first(&view, &MockCrypto).unwrap();
        assert!(result.is_valid());
        assert!(result.covers(inner));
        assert_eq!(result.authenticates_namespace_context(inner), authenticated);
    }
}

#[test]
fn custom_sources_with_irregular_namespace_nodes_report_namespace_coverage() {
    use crate::tiny_document::{Row, TinyDocument};
    use exemel::dom::{Navigator, NavigatorExt as _, SourceDocument};

    fn source(xml: &str, uris: &[Option<&str>]) -> SourceDocument<TinyDocument> {
        let mut provider = TinyDocument::parse_provider(xml);
        for uri in uris {
            let mut row = Row::new(NodeKind::Namespace, Some(2));
            row.binding = uri.map(|uri| (Some("p".to_owned()), uri.to_owned()));
            provider.append(row);
        }
        SourceDocument::new(provider).unwrap()
    }

    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![
            SignReference::new("#a", DigestMethod::from_uri(SHA))
                .with_canonicalization_method(CanonicalizationMethod::C14n10),
        ]);
    // A repeated prefix keeps its first binding; a namespace node without a binding renders nothing.
    for (uris, authenticated) in [
        (&[Some("urn:one"), Some("urn:two")][..], true),
        (&[None][..], false),
    ] {
        let unsigned = source("<r><item id='a'>42</item></r>", uris);
        let signature = sign(&unsigned as &dyn Navigator, &options, &MockCrypto).unwrap();
        let signed = source(&format!("<r><item id='a'>42</item>{signature}</r>"), uris);
        let item = signed
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let result = verify_first(&signed as &dyn Navigator, &MockCrypto).unwrap();
        assert!(result.is_valid());
        assert!(result.covers(item));
        assert_eq!(result.authenticates_namespace_context(item), authenticated);
    }
}

#[test]
fn editing_the_verified_document_withdraws_coverage() {
    let mut doc = fixture(
        r#"<target Id="t" xmlns:p="urn:original">p:claim</target>"#,
        &reference("#t", &transform(C14N_1_0)),
    );
    seal(&mut doc);
    let result = verify_first(&doc, &MockCrypto).unwrap();
    let signed = result.references()[0].clone();
    let target = named(&doc, "target");
    let text = doc.cursor_children(target).next().unwrap();
    assert!(result.is_valid());
    assert!(result.covers(text) && signed.covers(text));
    assert!(result.authenticates_namespace_context(target));
    assert!(signed.authenticates_namespace_context(target));

    doc.edit(text).unwrap().set_value("p:forged").unwrap();

    assert!(!result.covers(text) && !signed.covers(text));
    assert!(!result.covers(target) && !signed.covers(target));
    assert!(!result.authenticates_namespace_context(target));
    assert!(!signed.authenticates_namespace_context(target));
    assert!(!verify_first(&doc, &MockCrypto).unwrap().is_valid());
}

#[test]
fn semantic_signature_parameters_are_rejected_before_crypto() {
    for parameter in ["<other:Parameters xmlns:other='urn:other'/>", "128"] {
        let mut doc = fixture(r#"<target Id="t"/>"#, &reference("#t", ""));
        let method = named(&doc, "SignatureMethod");
        doc.edit(method)
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute("Algorithm", "http://www.w3.org/2000/09/xmldsig#hmac-sha1")
            .unwrap();
        if parameter.starts_with('<') {
            doc.edit(method)
                .unwrap()
                .append_events(StringEventReader::from_str(parameter))
                .unwrap();
        } else {
            doc.edit(method)
                .unwrap()
                .into_element()
                .unwrap()
                .set_text(parameter)
                .unwrap();
        }
        assert_eq!(
            dsig::verify_first(&doc).unwrap_err().context(),
            Some("SignatureMethod parameters are not supported")
        );
    }
}

fn hmac_signature(method: &str, parameters: &str, value_len: usize) -> Document {
    Document::parse(StringEventReader::from_str(&format!(
        r#"<root xmlns:ds="{DSIG_NS}"><target Id="t"/><ds:Signature><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/><ds:SignatureMethod Algorithm="{method}">{parameters}</ds:SignatureMethod>{reference}</ds:SignedInfo><ds:SignatureValue>{value}</ds:SignatureValue></ds:Signature></root>"#,
        reference = reference("#t", ""),
        value = base64_encode(vec![0; value_len]),
    )))
    .unwrap()
}

#[test]
fn hmac_output_length_reaches_the_request_only_within_safe_limits() {
    const HMAC_SHA224: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha224";
    const HMAC_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha256";
    const HMAC_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha384";
    const HMAC_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha512";
    let length = |bits: &str| format!("<ds:HMACOutputLength>{bits}</ds:HMACOutputLength>");
    for (method, parameters, value_len, expected) in [
        (HMAC_SHA1, length("80"), 10, Some(80)),
        (HMAC_SHA1, length(" 160 "), 20, None),
        (HMAC_SHA224, length("112"), 14, Some(112)),
        (HMAC_SHA256, length("128"), 16, Some(128)),
        (HMAC_SHA384, length("192"), 24, Some(192)),
        (HMAC_SHA512, length("512"), 64, None),
    ] {
        let doc = hmac_signature(method, &parameters, value_len);
        let SignatureStep::Crypto(CryptoRequest::Verify(request)) =
            dsig::verify_first(&doc).unwrap()
        else {
            panic!("SignedInfo authentication must come first");
        };
        assert_eq!(request.hmac_output_length(), expected);
        assert_eq!(request.signature().len(), value_len);
    }
    for (method, parameters, value_len, context) in [
        (HMAC_SHA1, length("72"), 9, "below the minimum"),
        (HMAC_SHA224, length("104"), 13, "below the minimum"),
        (HMAC_SHA256, length("120"), 15, "below the minimum"),
        (HMAC_SHA384, length("184"), 23, "below the minimum"),
        (HMAC_SHA512, length("248"), 31, "below the minimum"),
        (HMAC_SHA1, length("84"), 10, "multiple of 8"),
        (HMAC_SHA1, length("168"), 21, "exceeds the output length"),
        (
            HMAC_SHA1,
            length("128"),
            10,
            "SignatureValue length does not match",
        ),
        (HMAC_SHA1, length("-80"), 10, "non-negative integer"),
        (
            "urn:test:signature",
            length("80"),
            10,
            "requires an HMAC signature method",
        ),
        (
            HMAC_SHA1,
            length("80").repeat(2),
            10,
            "duplicate HMACOutputLength",
        ),
        (
            HMAC_SHA1,
            length("80") + "<other:P xmlns:other='urn:other'/>",
            10,
            "SignatureMethod parameters are not supported",
        ),
        (
            HMAC_SHA1,
            length("<ds:Value/>80"),
            10,
            "must contain only an integer",
        ),
    ] {
        let error =
            dsig::verify_first(&hmac_signature(method, &parameters, value_len)).expect_err(context);
        assert!(
            error
                .context()
                .is_some_and(|actual| actual.contains(context)),
            "expected {context:?}, got {error:?}"
        );
    }
}

#[test]
fn duplicate_signature_singletons_fail_before_crypto_requests() {
    let doc = fixture("<target Id='t'/>", &reference("#t", &transform(C14N_1_0)));
    let xml = doc.to_xml_string().unwrap();
    for local in [
        "SignedInfo",
        "CanonicalizationMethod",
        "SignatureMethod",
        "SignatureValue",
        "Transforms",
        "DigestMethod",
        "DigestValue",
    ] {
        let start = xml.find(&format!("<ds:{local}")).unwrap();
        let opening_end = start + xml[start..].find('>').unwrap() + 1;
        let end = if xml[..opening_end].ends_with("/>") {
            opening_end
        } else {
            let closing = format!("</ds:{local}>");
            opening_end + xml[opening_end..].find(&closing).unwrap() + closing.len()
        };
        let element = &xml[start..end];
        for different in [false, true] {
            let duplicate = if different {
                element.replacen("Algorithm=\"", "Algorithm=\"urn:other:", 1)
            } else {
                element.to_owned()
            };
            let mut changed = xml.clone();
            changed.insert_str(end, &duplicate);
            let doc = Document::parse(StringEventReader::from_str(&changed)).unwrap();
            let error = dsig::verify_first(&doc).unwrap_err();
            assert_eq!(
                error.context(),
                Some(format!("duplicate {local} element").as_str())
            );
            #[cfg(feature = "readonly-dom")]
            {
                let readonly =
                    ReadOnlyDocument::parse(StringEventReader::from_str(&changed)).unwrap();
                assert_eq!(
                    dsig::verify_first(&readonly).unwrap_err().context(),
                    error.context()
                );
            }
        }
    }
}

#[cfg(feature = "dsig")]
#[test]
fn signatures_cover_custom_nodes_and_detect_changed_content() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::NavigatorExt as _;

    use exemel::dom::Navigator;
    const XML: &str = "<r><item id='a'>42</item></r>";

    use crate::dsig_crypto::{sign, verify_first};
    use crate::support::mock_crypto::MockCrypto;
    use exemel::dsig::{
        CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
    };

    let tiny = TinyDocument::parse(XML);
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::from_uri("urn:test-signature"))
        .with_references(vec![SignReference::new(
            "#a",
            DigestMethod::from_uri("urn:test-digest"),
        )]);
    let signature = sign(&tiny as &dyn Navigator, &options, &MockCrypto).unwrap();
    let xml = format!("<r><item id='a'>42</item>{signature}</r>");
    let signed = TinyDocument::parse(&xml);
    let result = verify_first(&signed as &dyn Navigator, &MockCrypto).unwrap();
    assert!(result.is_valid());
    assert!(
        result.covers(
            signed
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .handle()
        )
    );
    let changed = TinyDocument::parse(&xml.replace(">42<", ">43<"));
    assert!(!verify_first(&changed, &MockCrypto).unwrap().is_valid());
}

#[test]
fn plain_document_default_namespace_undeclaration_authenticates_namespace_context() {
    // Signed subtree inside xmlns="" under an outer default namespace, plus nested xmlns=""
    // and a following sibling that returns to the outer default namespace.
    let body = concat!(
        r#"<outer xmlns="urn:outer">"#,
        r#"<inner xmlns=""><target Id="t"><deep xmlns="">payload</deep></target></inner>"#,
        r#"<after Id="u">still-outer</after>"#,
        r#"</outer>"#,
    );

    for c14n in [
        CanonicalizationMethod::C14n10,
        CanonicalizationMethod::C14n11,
        CanonicalizationMethod::Exclusive,
    ] {
        let unsigned = Document::parse(StringEventReader::from_str(body)).unwrap();
        let outer_handle = unsigned.document_element_handle().unwrap().as_node();
        let opts = SigningOptions::default()
            .with_canonicalization_method(c14n)
            .with_signature_parent(outer_handle)
            .with_signature_method(SignatureMethod::from_uri("urn:sig"))
            .with_references(vec![
                SignReference::new("#t", DigestMethod::from_uri("urn:dig"))
                    .with_canonicalization_method(c14n),
                SignReference::new("#u", DigestMethod::from_uri("urn:dig"))
                    .with_canonicalization_method(c14n),
            ]);
        let sig = sign(&unsigned, &opts, &MockCrypto).unwrap();
        let signed_xml = body.replace("</outer>", &format!("{sig}</outer>"));
        let signed = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
        let verdict = verify_first(&signed, &MockCrypto).unwrap();
        assert!(verdict.is_valid(), "c14n={c14n:?}");

        let target = signed
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("target"))
            .unwrap()
            .handle();
        let deep = signed
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("deep"))
            .unwrap()
            .handle();
        let after = signed
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("after"))
            .unwrap()
            .handle();
        assert!(verdict.covers(target), "c14n={c14n:?}");
        assert!(verdict.covers(deep), "c14n={c14n:?}");
        assert!(verdict.covers(after), "c14n={c14n:?}");
        assert!(
            verdict.authenticates_namespace_context(target),
            "plain Document must authenticate namespace context under xmlns=\"\" ({c14n:?})"
        );
        assert!(
            verdict.authenticates_namespace_context(deep),
            "nested xmlns=\"\" must authenticate namespace context ({c14n:?})"
        );
        assert!(
            verdict.authenticates_namespace_context(after),
            "sibling after xmlns=\"\" must restore outer default namespace ({c14n:?})"
        );

        #[cfg(feature = "readonly-dom")]
        {
            let ro = ReadOnlyDocument::parse(StringEventReader::from_str(&signed_xml)).unwrap();
            let ro_verdict = verify_first(&ro, &MockCrypto).unwrap();
            let ro_target = ro
                .root()
                .as_node()
                .descendants()
                .find(|n| n.local_name() == Some("target"))
                .unwrap()
                .handle();
            assert_eq!(
                verdict.authenticates_namespace_context(target),
                ro_verdict.authenticates_namespace_context(ro_target),
            );
        }
    }

    // Manifest verification on a plain Document must likewise succeed when both the Manifest
    // itself and its referenced subtree sit inside xmlns="" under an outer default namespace.
    verify_manifest_under_default_namespace_undeclaration();
}

fn verify_manifest_under_default_namespace_undeclaration() {
    let manifest_body = concat!(
        r#"<outer xmlns="urn:outer">"#,
        r#"<inner xmlns="">"#,
        r#"<target Id="t">payload</target>"#,
        r#"<ds:Manifest xmlns:ds="http://www.w3.org/2000/09/xmldsig#" Id="m">"#,
        r##"<ds:Reference URI="#t">"##,
        r#"<ds:DigestMethod Algorithm="urn:dig"/>"#,
        r#"<ds:DigestValue>AAAA</ds:DigestValue>"#,
        r#"</ds:Reference>"#,
        r#"</ds:Manifest>"#,
        r#"</inner>"#,
        r#"</outer>"#,
    );
    let doc = Document::parse(StringEventReader::from_str(manifest_body)).unwrap();
    let target = doc
        .root()
        .as_node()
        .descendants()
        .find(|n| n.local_name() == Some("target"))
        .unwrap();
    let target_octets = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(target);
    let target_digest = Engine::encode(
        &STANDARD,
        crate::support::mock_crypto::fnv1a(target_octets.as_bytes()),
    );
    let manifest_xml = manifest_body.replace("AAAA", &target_digest);
    let unsigned = Document::parse(StringEventReader::from_str(&manifest_xml)).unwrap();
    let outer_handle = unsigned.document_element_handle().unwrap().as_node();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_parent(outer_handle)
        .with_signature_method(SignatureMethod::from_uri("urn:sig"))
        .with_references(vec![
            SignReference::new("#m", DigestMethod::from_uri("urn:dig"))
                .with_canonicalization_method(CanonicalizationMethod::C14n10),
        ]);
    let sig = sign(&unsigned, &opts, &MockCrypto).unwrap();
    let signed_xml = manifest_xml.replace("</outer>", &format!("{sig}</outer>"));
    let signed = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
    let manifest = signed
        .root()
        .as_node()
        .descendants()
        .find(|n| n.local_name() == Some("Manifest"))
        .unwrap()
        .handle();
    let target = signed
        .root()
        .as_node()
        .descendants()
        .find(|n| n.local_name() == Some("target"))
        .unwrap()
        .handle();
    let verdict = verify_first(&signed, &MockCrypto).unwrap();
    assert!(verdict.is_valid());
    let mv = crate::dsig_crypto::VerifyManifestWithCrypto::verify_manifest_with_crypto(
        &verdict,
        &signed,
        manifest,
        &MockCrypto,
    )
    .unwrap();
    assert!(mv.all_matched());
    assert!(
        mv.references()[0]
            .covered()
            .unwrap()
            .authenticates_namespace_context(target)
    );
}

#[test]
fn comments_in_signature_leaves_are_ignored_and_malformed_signature_base64_is_rejected() {
    let valid_xml = format!(
        concat!(
            r#"<root xmlns:ds="{DSIG_NS}"><target Id="t"/>"#,
            r#"<ds:Signature><ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>"#,
            r#"<ds:SignatureMethod Algorithm="{HMAC_SHA1}"><!--method comment-->"#,
            r#"<ds:HMACOutputLength><!--len comment-->80</ds:HMACOutputLength>"#,
            r#"</ds:SignatureMethod>{reference}</ds:SignedInfo>"#,
            r#"<ds:SignatureValue><!--sig comment-->AAAAAAAAAAAAAA==</ds:SignatureValue>"#,
            r#"</ds:Signature></root>"#,
        ),
        DSIG_NS = DSIG_NS,
        C14N_1_0 = C14N_1_0,
        HMAC_SHA1 = HMAC_SHA1,
        reference = reference("#t", ""),
    );
    let doc = Document::parse(StringEventReader::from_str(&valid_xml)).unwrap();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = dsig::verify_first(&doc).unwrap()
    else {
        panic!("expected SignedInfo verify request");
    };
    assert_eq!(request.hmac_output_length(), Some(80));
    assert_eq!(request.signature().len(), 10);

    for bad_b64 in ["Zg==Zg==", "Zm9!"] {
        let bad_xml = valid_xml.replace("AAAAAAAAAAAAAA==", bad_b64);
        let bad_doc = Document::parse(StringEventReader::from_str(&bad_xml)).unwrap();
        let err = dsig::verify_first(&bad_doc).unwrap_err();
        assert_eq!(err.context(), Some("SignatureValue is not valid base64"));
    }
}

#[test]
fn binary_leaf_decode_and_validate_reject_incomplete_final_quartet_from_flaky_provider() {
    use crate::legacy_dom::node_provider::{
        self, provider_links, provider_metadata, provider_values,
    };
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use exemel::dom::{Navigator, NodeAccessError, NodeHandle, NodeProvider, SourceDocument};
    use std::borrow::Cow;
    use std::sync::Arc;

    struct FlakyBase64Provider {
        document: Document,
        target: NodeHandle,
        armed: Arc<AtomicBool>,
        reads: Arc<AtomicUsize>,
    }

    impl NodeProvider for FlakyBase64Provider {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
            node_provider::visit(&self.document, visitor);
        }
        provider_metadata!(self => &self.document);
        provider_values! {
            self => &self.document;
            kind -> exemel::model::NodeKind;
            expanded_name -> Option<exemel::model::ExpandedName<'_>>;
            qname -> Option<exemel::model::QName<'_>>;
            pi_target -> Option<&str>;
            namespace_node_name -> Option<&str>;
            namespace_binding -> Option<(Option<&str>, &str)>;
        }
        provider_links! {
            self => &self.document;
            parent;
            first_child;
            next_sibling;
            prev_sibling;
            first_attribute;
            next_attribute;
            first_namespace;
            next_namespace;
        }
        fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
            if node == self.target
                && self.armed.load(Ordering::Relaxed)
                && self.reads.fetch_add(1, Ordering::Relaxed) >= 1
            {
                return Ok(Cow::Borrowed("AQ="));
            }
            Ok(Navigator::resolve(&self.document, node)?.string_value())
        }
    }

    let xml = format!(
        concat!(
            r#"<root xmlns:ds="{DSIG_NS}"><target Id="t"/>"#,
            r#"<ds:Signature><ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:test:sig"/>{reference}</ds:SignedInfo>"#,
            r#"<ds:SignatureValue>AQ==</ds:SignatureValue>"#,
            r#"<ds:KeyInfo><ds:X509Data><ds:X509Certificate>AQ==</ds:X509Certificate></ds:X509Data></ds:KeyInfo>"#,
            r#"</ds:Signature></root>"#,
        ),
        DSIG_NS = DSIG_NS,
        C14N_1_0 = C14N_1_0,
        reference = reference("#t", ""),
    );

    for (element_name, expected_context) in [
        ("SignatureValue", "SignatureValue is not valid base64"),
        ("X509Certificate", "X509Certificate is not valid base64"),
    ] {
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let parent = named(&document, element_name);
        let target = document.cursor_children(parent).next().unwrap();
        let armed = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let source = SourceDocument::new(FlakyBase64Provider {
            document,
            target,
            armed: Arc::clone(&armed),
            reads: Arc::clone(&reads),
        })
        .unwrap();
        armed.store(true, Ordering::Relaxed);
        let err = dsig::verify_first(&source).unwrap_err();
        assert_eq!(err.context(), Some(expected_context));
        assert!(reads.load(Ordering::Relaxed) >= 2);
    }
}
