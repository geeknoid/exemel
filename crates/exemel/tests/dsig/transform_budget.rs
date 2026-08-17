//! The per-signature transform budget.
#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test assertions"
)]

use crate::dsig_crypto::{
    TRANSFORM_BASE64, TRANSFORM_XPATH, verify_all_with_options, verify_first,
    verify_first_with_options,
};
use crate::legacy_dom::LegacyNavigator;
use crate::support::algorithms::{C14N_1_0, C14N_EXCLUSIVE, SHA1};
use crate::support::fixture::{base64_encode, fixture, named, reference, seal, transform, xpath};
use crate::support::mock_crypto::{MockCrypto, StrictAcceptingCrypto};
use core::fmt::Write as _;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::TransformBudget;
use exemel::stream::adapters::StringEventReader;

/// Accepts allowed signature algorithms so verification reaches phase 2 and runs the transform chain.
const ACCEPTING: StrictAcceptingCrypto = StrictAcceptingCrypto::with_constant_digest(0, 20);

/// A signature whose reference filters a wide payload through an `XPath` transform — the
/// once-per-node evaluation the budget exists to bound.
fn xpath_filtering_signature_with_id(id: &str, payload_nodes: usize) -> String {
    let payload = (0..payload_nodes).fold(String::new(), |mut acc, i| {
        let _ = write!(acc, "<n>{i}</n>");
        acc
    });
    format!(
        "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">\
         <SignedInfo>\
         <CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
         <SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>\
         <Reference URI=\"#{id}\">\
         <Transforms><Transform Algorithm=\"{TRANSFORM_XPATH}\">\
         <XPath>self::node()</XPath></Transform></Transforms>\
         <DigestMethod Algorithm=\"{SHA1}\"/>\
         <DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue></Reference>\
         </SignedInfo><SignatureValue>AA==</SignatureValue>\
         <Object Id=\"{id}\">{payload}</Object></Signature>"
    )
}

fn xpath_filtering_signature(payload_nodes: usize) -> String {
    xpath_filtering_signature_with_id("data", payload_nodes)
}

#[test]
fn exhausted_budget_is_a_clean_error() {
    let doc = Document::parse(StringEventReader::from_str(
        &(xpath_filtering_signature(64)),
    ))
    .unwrap();
    let err = verify_first_with_options(&doc, &ACCEPTING, TransformBudget::new(4)).unwrap_err();
    assert!(
        err.to_string().contains("budget"),
        "expected a budget error, got {err}"
    );
}

#[test]
fn sufficient_budget_verifies() {
    let doc = Document::parse(StringEventReader::from_str(
        &(xpath_filtering_signature(64)),
    ))
    .unwrap();
    assert!(verify_first_with_options(&doc, &ACCEPTING, TransformBudget::default()).is_ok());
}

#[test]
fn unlimited_budget_never_runs_out() {
    let doc = Document::parse(StringEventReader::from_str(
        &(xpath_filtering_signature(64)),
    ))
    .unwrap();
    assert!(verify_first_with_options(&doc, &ACCEPTING, TransformBudget::unlimited()).is_ok());
}

#[test]
fn default_entry_points_apply_the_default_budget() {
    let doc =
        Document::parse(StringEventReader::from_str(&(xpath_filtering_signature(8)))).unwrap();
    assert!(verify_first(&doc, &ACCEPTING).is_ok());
}

#[test]
fn budget_is_per_signature_not_shared() {
    // Two identical signatures, with a budget that comfortably covers one. If the budget were
    // shared across signatures the second would fail.
    let first = xpath_filtering_signature_with_id("a", 4);
    let second = xpath_filtering_signature_with_id("b", 4);
    let doc = Document::parse(StringEventReader::from_str(
        &(format!("<doc>{first}{second}</doc>")),
    ))
    .unwrap();
    let results = verify_all_with_options(&doc, &ACCEPTING, TransformBudget::new(1000)).unwrap();
    assert_eq!(results.len(), 2);
}

#[test]
fn budget_accessors_round_trip() {
    assert_eq!(TransformBudget::new(7).steps(), Some(7));
    assert_eq!(TransformBudget::unlimited().steps(), None);
    assert_eq!(TransformBudget::default().steps(), Some(1 << 28));
}

#[test]
fn namespace_expansion_is_admitted_before_reference_workspaces() {
    let mut doc = fixture(r#"<target Id="t"/>"#, &reference("#t", &xpath("true()")));
    seal(&mut doc);
    let mut namespaces = String::new();
    for i in 0..32 {
        write!(namespaces, " xmlns:p{i}='urn:{i}'").unwrap();
    }
    let unsigned = format!("<unsigned{namespaces}>{}</unsigned>", "<child/>".repeat(50));
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(&unsigned))
        .unwrap();
    assert!(verify_first(&doc, &MockCrypto).unwrap().is_valid());
    for limit in [0, 500] {
        assert_eq!(
            verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(limit))
                .unwrap_err()
                .context(),
            Some("signature transform budget exhausted")
        );
    }
}

#[test]
fn namespace_heavy_octets_share_the_transform_budget() {
    let mut namespaces = String::new();
    for i in 0..32 {
        write!(namespaces, " xmlns:p{i}='urn:{i}'").unwrap();
    }
    let xml = format!("<output{namespaces}>{}</output>", "<child/>".repeat(50));
    let body = format!("<target Id='t'>{}</target>", base64_encode(xml.as_bytes()));
    let mut doc = fixture(
        &body,
        &reference("#t", &(transform(TRANSFORM_BASE64) + &transform(C14N_1_0))),
    );
    seal(&mut doc);
    let base64_bytes = doc.string_value(named(&doc, "target")).len() as u64;
    assert_eq!(
        verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(base64_bytes + 500))
            .unwrap_err()
            .context(),
        Some("signature transform budget exhausted")
    );
    assert!(
        verify_first_with_options(
            &doc,
            &MockCrypto,
            TransformBudget::new(base64_bytes + 20_000)
        )
        .unwrap()
        .is_valid()
    );
}

#[test]
fn orphan_apex_xml_attributes_exhaust_the_budget() {
    let body = format!(
        r#"<target Id="t" xml:lang="{}">{}</target>"#,
        "l".repeat(64 * 1024),
        "<c/>".repeat(64)
    );
    let mut doc = fixture(&body, &reference("#t", &xpath("self::c")));
    seal(&mut doc);
    let err =
        verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(1 << 20)).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("signature transform budget exhausted"));
}

#[test]
fn zero_output_orphan_namespace_subset_walk_exhausts_transform_budget() {
    // Select only the `xmlns:p` namespace node on `<target>` and run Exclusive C14N without
    // `InclusiveNamespaces`, which walks every unselected descendant `<e/>` while emitting 0 bytes.
    let body = format!(
        r#"<target Id="t" xmlns:p="urn:p">{}</target>"#,
        "<e/>".repeat(600)
    );
    let transforms = format!(
        "{}{}",
        xpath("parent::target and name() = 'p' and not(self::*)"),
        transform(C14N_EXCLUSIVE)
    );
    let mut doc = fixture(&body, &reference("#t", &transforms));
    seal(&mut doc);

    // Measure budget needed for selection + XPath + subset walk; a budget smaller than the subset
    // walk must fail even though Exclusive C14N emits 0 bytes for the orphan namespace node.
    let err = verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(1500)).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("signature transform budget exhausted"));

    // Generous budget succeeds, confirming the signature itself is valid and empty-output.
    let verified =
        verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(100_000)).unwrap();
    assert!(verified.is_valid());
}

#[test]
fn empty_nodeset_chained_xpath_transforms_exhaust_transform_budget() {
    let mut long_expr = String::from("string-length('");
    long_expr.push_str(&"x".repeat(4096));
    long_expr.push_str("') > 0");
    let mut transforms = xpath("false()");
    for _ in 0..8 {
        transforms.push_str(&xpath(&long_expr));
    }
    let mut doc = fixture(
        r#"<target Id="t"><a/></target>"#,
        &reference("#t", &transforms),
    );
    seal(&mut doc);

    // Even though `false()` empties the node-set on the first transform, the subsequent `<ds:XPath>`
    // text extraction, compilation, and scope walks must still debit the transform budget.
    let err = verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(4000)).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(err.context(), Some("signature transform budget exhausted"));

    let verified =
        verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(200_000)).unwrap();
    assert!(verified.is_valid());
}

#[test]
fn verify_all_with_options_charges_c14n11_signed_info_ancestor_xml_base() {
    for (xml_base, should_exhaust_tiny_budget) in [
        ("http://example.test/very-long-base-directory-path/", true),
        ("", false),
    ] {
        let xml = format!(
            concat!(
                r#"<root xml:base="{xml_base}">"#,
                r#"<Signature xmlns="http://www.w3.org/2000/09/xmldsig#">"#,
                r#"<SignedInfo>"#,
                r#"<CanonicalizationMethod Algorithm="http://www.w3.org/2006/12/xml-c14n11"/>"#,
                r#"<SignatureMethod Algorithm="http://www.w3.org/2000/09/xmldsig#dsa-sha1"/>"#,
                r##"<Reference URI="#d">"##,
                r#"<DigestMethod Algorithm="{SHA1}"/>"#,
                r#"<DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue>"#,
                r#"</Reference>"#,
                r#"</SignedInfo>"#,
                r#"<SignatureValue>AA==</SignatureValue>"#,
                r#"<Object Id="d">ok</Object>"#,
                r#"</Signature></root>"#,
            ),
            xml_base = xml_base,
            SHA1 = SHA1,
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let results =
            verify_all_with_options(&doc, &ACCEPTING, TransformBudget::default()).unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].is_valid());

        if should_exhaust_tiny_budget {
            let err =
                verify_all_with_options(&doc, &ACCEPTING, TransformBudget::new(10)).unwrap_err();
            assert_eq!(err.category(), ErrorCategory::ResourceLimit);
        }
    }
}
