//! `KeyInfo` metadata: construction, validation, signing, and verification.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::dsig_crypto::{sign, verify_first};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::fixture::{fixture, reference};
use crate::support::hash;
use crate::support::mock_crypto::{self, MockCrypto, XmlDsig11MockCrypto};
use core::iter;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::{
    self, CanonicalizationMethod, DerEncodedKeyValue, DigestMethod, DsaKeyValue, KeyInfo,
    KeyInfoItem, KeyInfoReference, KeyValue, RetrievalMethod, RsaKeyValue, SignReference,
    SignatureMethod, SigningOptions, X509Data, X509DataItem, X509Digest,
};
use exemel::stream::adapters::StringEventReader;

fn options(info: KeyInfo) -> SigningOptions {
    SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::RsaSha256,
    )
    .with_references(vec![
        SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
    ])
    .with_key_info(Some(info))
}

fn metadata(item: KeyInfoItem) -> KeyInfo {
    iter::once(item).collect()
}

fn dsa(key: DsaKeyValue) -> KeyInfo {
    metadata(KeyInfoItem::KeyValue(KeyValue::Dsa(key)))
}

fn serial(value: &str) -> KeyInfo {
    metadata(KeyInfoItem::X509Data(
        iter::once(X509DataItem::IssuerSerial {
            issuer_name: "CN=CA".into(),
            serial_number: value.into(),
        })
        .collect(),
    ))
}

fn assert_rejected_before_crypto(info: KeyInfo, expected: &str) {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<doc><data>payload</data></doc>",
    ))
    .unwrap();
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let before = doc.to_xml_string().unwrap();
    let revision = doc.revision();
    let before_nodes: Vec<_> = doc
        .cursor_descendants(doc.root_handle().as_node())
        .collect();
    let options = options(info);
    let error = dsig::sign(&doc, options.clone()).unwrap_err();
    assert!(error.is_well_formedness());
    assert_eq!(error.position(), Position::START);
    assert_eq!(error.context(), Some(expected));
    let error = dsig::sign_and_insert(&mut doc, parent, options).unwrap_err();
    assert!(error.is_well_formedness());
    assert_eq!(error.position(), Position::START);
    assert_eq!(error.context(), Some(expected));
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);
    assert_eq!(
        doc.cursor_descendants(doc.root_handle().as_node())
            .collect::<Vec<_>>(),
        before_nodes
    );
}

#[test]
fn metadata_values_expose_borrowed_fields_and_builders() {
    let dsa = DsaKeyValue::new(vec![4])
        .with_p(vec![1])
        .with_q(vec![2])
        .with_g(vec![3])
        .with_j(vec![5])
        .with_seed(vec![6])
        .with_pgen_counter(vec![7]);
    assert_eq!(dsa.p(), Some(&[1][..]));
    assert_eq!(dsa.q(), Some(&[2][..]));
    assert_eq!(dsa.g(), Some(&[3][..]));
    assert_eq!(dsa.y(), &[4]);
    assert_eq!(dsa.j(), Some(&[5][..]));
    assert_eq!(dsa.seed(), Some(&[6][..]));
    assert_eq!(dsa.pgen_counter(), Some(&[7][..]));
    assert_eq!(DsaKeyValue::new(vec![4]).p(), None);

    let rsa = RsaKeyValue::new(vec![8], vec![9]);
    assert_eq!(rsa.modulus(), &[8]);
    assert_eq!(rsa.exponent(), &[9]);
    assert_eq!(DerEncodedKeyValue::new(vec![10]).der(), &[10]);
    assert_eq!(KeyInfoReference::new("#key").uri(), "#key");

    let method = RetrievalMethod::new("#key")
        .with_type_uri("urn:key")
        .with_transforms(vec!["urn:transform".to_string()]);
    assert_eq!(method.uri(), "#key");
    assert_eq!(method.type_uri(), Some("urn:key"));
    assert_eq!(method.transforms(), &["urn:transform"]);

    let data = X509Data::new(vec![X509DataItem::Digest(X509Digest::new(
        DigestMethod::Sha256,
        vec![11],
    ))]);
    let X509DataItem::Digest(digest) = &data.items()[0] else {
        panic!("expected certificate digest");
    };
    assert_eq!(digest.algorithm(), &DigestMethod::Sha256);
    assert_eq!(digest.digest(), &[11]);

    let mut info = KeyInfo::new();
    info.push_x509_data(data);
    assert!(matches!(info.items(), [KeyInfoItem::X509Data(_)]));
}

#[test]
fn retrieval_transforms_accept_iterators_and_preserve_owned_string_buffers() {
    let borrowed = RetrievalMethod::new("#key").with_transforms(["urn:first", "urn:first"]);
    assert_eq!(borrowed.transforms(), &["urn:first", "urn:first"]);

    let uri = String::from("urn:owned");
    let allocation = uri.as_ptr();
    let owned = RetrievalMethod::new("#key").with_transforms(iter::once(uri));
    assert_eq!(owned.transforms(), &["urn:owned"]);
    assert_eq!(owned.transforms()[0].as_ptr(), allocation);

    let empty = RetrievalMethod::new("#key").with_transforms(iter::empty::<String>());
    assert_eq!(empty.transforms(), Vec::<String>::new());
}

#[test]
fn offered_key_info_does_not_select_a_verification_key_or_dereference_uri() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>payload</data></doc>",
    ))
    .unwrap();
    let base = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![
            SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
        ])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let mut offered = KeyInfo::new();
    offered.push_key_name("not-the-key-that-signed-this");
    offered.push_key_value(KeyValue::Rsa(RsaKeyValue::new(vec![9; 32], vec![1, 0, 1])));
    offered.push_retrieval_method(RetrievalMethod::new("https://attacker.example/collect?x=1"));

    for key_info in [None, Some(offered)] {
        let sig_xml = sign(&doc, &base.clone().with_key_info(key_info), &MockCrypto).unwrap();
        let signed = Document::parse(StringEventReader::from_str(
            &(format!("<doc><data>payload</data>{sig_xml}</doc>")),
        ))
        .unwrap();
        assert!(verify_first(&signed, &MockCrypto).unwrap().is_valid());
    }
}

#[test]
fn incomplete_dsa_pairs_fail_before_any_crypto_or_insertion() {
    for key in [
        DsaKeyValue::new([1]).with_p([2]),
        DsaKeyValue::new([1]).with_q([2]),
        DsaKeyValue::new([1]).with_p([2]).with_g([3]),
    ] {
        assert_rejected_before_crypto(dsa(key), "DSAKeyValue requires P and Q together");
    }
    for key in [
        DsaKeyValue::new([1]).with_seed([2]),
        DsaKeyValue::new([1]).with_pgen_counter([2]),
    ] {
        assert_rejected_before_crypto(
            dsa(key),
            "DSAKeyValue requires Seed and PgenCounter together",
        );
    }
}

#[test]
fn dsa_generator_is_independent_of_the_optional_pairs() {
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    for (key, expected, absent) in [
        (DsaKeyValue::new([1]), "<ds:Y>AQ==</ds:Y>", "<ds:P>"),
        (
            DsaKeyValue::new([1]).with_p([2]).with_q([3]),
            "<ds:P>Ag==</ds:P><ds:Q>Aw==</ds:Q>",
            "<ds:G>",
        ),
        (
            DsaKeyValue::new([1]).with_g([4]),
            "<ds:G>BA==</ds:G>",
            "<ds:P>",
        ),
        (
            DsaKeyValue::new([1]).with_seed([5]).with_pgen_counter([6]),
            "<ds:Seed>BQ==</ds:Seed><ds:PgenCounter>Bg==</ds:PgenCounter>",
            "<ds:Q>",
        ),
    ] {
        let xml = sign(&doc, &options(dsa(key)), &MockCrypto).unwrap();
        assert!(xml.contains(expected), "{xml}");
        assert!(!xml.contains(absent), "{xml}");
    }
}

#[test]
fn empty_x509_groups_fail_before_any_crypto_or_insertion() {
    assert_rejected_before_crypto(
        metadata(KeyInfoItem::X509Data(X509Data::default())),
        "X509Data requires at least one entry",
    );
}

#[test]
fn invalid_serial_lexemes_fail_before_any_crypto_or_insertion() {
    for value in [
        "",
        " ",
        "+",
        "-",
        "1.0",
        "1e2",
        "0x10",
        "1 2",
        "+-1",
        "--1",
        "not-an-integer",
        "１２",
        "\u{a0}1",
        "1\u{b}",
    ] {
        assert_rejected_before_crypto(serial(value), "X509SerialNumber must be an integer");
    }
}

#[test]
fn signed_integer_serials_have_no_machine_integer_or_trust_limit() {
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    for value in [
        "0",
        "-0",
        "+0",
        "00042",
        "+42",
        "-42",
        " \t+00042\r\n",
        "123456789012345678901234567890123456789012345678901234567890",
        "-123456789012345678901234567890123456789012345678901234567890",
    ] {
        let xml = sign(&doc, &options(serial(value)), &MockCrypto).unwrap();
        let signature = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let node = signature
            .cursor_descendants(signature.root_handle().as_node())
            .find(|&node| signature.local_name(node) == Some("X509SerialNumber"))
            .unwrap();
        assert_eq!(signature.string_value(node), value);
    }
}

#[test]
fn metadata_validation_does_not_impose_crypto_or_uri_policy() {
    let doc = Document::parse(StringEventReader::from_str("<doc/>")).unwrap();
    let info: KeyInfo = [
        KeyInfoItem::KeyValue(KeyValue::Rsa(RsaKeyValue::new([1], [1]))),
        KeyInfoItem::RetrievalMethod(
            RetrievalMethod::new("urn:custom:key").with_transforms(["urn:custom:t"]),
        ),
        KeyInfoItem::X509Data(
            [
                X509DataItem::Certificate(vec![1]),
                X509DataItem::Digest(X509Digest::new(DigestMethod::from_uri("urn:d"), [2])),
            ]
            .into_iter()
            .collect(),
        ),
        KeyInfoItem::DerEncodedKeyValue(DerEncodedKeyValue::new([3])),
        KeyInfoItem::KeyInfoReference(KeyInfoReference::new("urn:key")),
    ]
    .into_iter()
    .collect();
    assert!(
        sign(&doc, &options(info), &MockCrypto)
            .unwrap()
            .contains("urn:custom:t")
    );
    assert!(
        !sign(&doc, &options(KeyInfo::new()), &MockCrypto)
            .unwrap()
            .contains("<ds:KeyInfo")
    );
}

#[test]
fn mutable_metadata_iteration_preserves_neighbors_and_order() {
    let name = |value: &str| KeyInfoItem::KeyName(value.into());
    let mut info: KeyInfo = [name("first"), name("old"), name("last")]
        .into_iter()
        .collect();
    *info.iter_mut().nth(1).unwrap() = name("middle");
    for item in &mut info {
        if *item == name("middle") {
            *item = name("new");
        }
    }
    let expected = [name("first"), name("new"), name("last")];
    assert!(info.iter().eq(&expected));
    assert!(info.into_iter().eq(expected));

    let cert = |byte| X509DataItem::Certificate(vec![byte]);
    let mut data = X509Data::new([cert(1), cert(2), cert(3)]);
    *data.iter_mut().nth(1).unwrap() = cert(4);
    for item in &mut data {
        if *item == cert(4) {
            *item = cert(5);
        }
    }
    let expected = [cert(1), cert(5), cert(3)];
    assert!(data.iter().eq(&expected));
    assert!(data.into_iter().eq(expected));
}

#[test]
fn typed_collections_collect_and_extend_preserving_order_and_groups() {
    let mut info: KeyInfo = iter::empty().collect();
    info.extend(iter::empty());
    assert!(info.is_empty());
    let mut first: X509Data = iter::empty().collect();
    first.extend(iter::empty());
    assert_eq!(first.items(), []);
    first.extend(iter::once(X509DataItem::SubjectName("CN=one".into())));
    assert_eq!(first.items(), &[X509DataItem::SubjectName("CN=one".into())]);
    first.extend([
        X509DataItem::Certificate(vec![1]),
        X509DataItem::Crl(vec![2]),
    ]);
    let second: X509Data = iter::once(X509DataItem::Certificate(vec![3])).collect();
    let expected = [
        KeyInfoItem::KeyName("name".into()),
        KeyInfoItem::X509Data(first.clone()),
        KeyInfoItem::X509Data(second),
        KeyInfoItem::KeyInfoReference(KeyInfoReference::new("#key")),
    ];
    info.extend(iter::once(expected[0].clone()));
    assert_eq!(info.items(), &expected[..1]);
    info.extend(expected[1..].iter().cloned());
    assert_eq!(info.items(), &expected);
    assert_eq!(expected.clone().into_iter().collect::<KeyInfo>(), info);
    assert_eq!(
        first.into_iter().collect::<Vec<_>>(),
        [
            X509DataItem::SubjectName("CN=one".into()),
            X509DataItem::Certificate(vec![1]),
            X509DataItem::Crl(vec![2]),
        ],
    );
}

#[test]
fn retrieval_method_constructor_has_no_optional_metadata() {
    let value = RetrievalMethod::new("#key");
    assert_eq!(value.uri(), "#key");
    assert_eq!(value.type_uri(), None);
    assert_eq!((value.transforms()).len(), 0);

    let mut key_info = KeyInfo::new();
    key_info.push_retrieval_method(value);
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>payload</data></doc>",
    ))
    .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![SignReference::new("", DigestMethod::Sha256)])
        .with_key_info(Some(key_info))
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = sign(&doc, &options, &MockCrypto).unwrap();
    assert!(
        signature.contains(r##"<ds:RetrievalMethod URI="#key"></ds:RetrievalMethod>"##),
        "{signature}"
    );
    assert!(
        !signature.contains(r##"<ds:RetrievalMethod URI="#key"><ds:Transforms>"##),
        "{signature}"
    );
}

#[test]
fn metadata_iteration_preserves_order_and_owned_values() {
    let mut info = KeyInfo::new();
    info.push_key_name(String::from("first"));
    info.push_key_info_reference(KeyInfoReference::new("#second"));
    let borrowed: Vec<_> = (&info).into_iter().cloned().collect();
    assert_eq!(borrowed.as_slice(), info.as_ref());
    assert_eq!(info.clone().into_iter().collect::<Vec<_>>(), borrowed);
    assert_eq!(hash(&info), hash(&info.clone()));
    assert_eq!(KeyInfo::default().into_iter().count(), 0);
    assert_eq!((&KeyInfo::default()).into_iter().count(), 0);

    let x509 = X509Data::new(vec![
        X509DataItem::SubjectName("first".into()),
        X509DataItem::SubjectKeyIdentifier(vec![1, 2]),
    ]);
    let borrowed: Vec<_> = (&x509).into_iter().cloned().collect();
    assert_eq!(borrowed.as_slice(), x509.as_ref());
    assert_eq!(x509.clone().into_iter().collect::<Vec<_>>(), borrowed);
    assert_eq!(hash(&x509), hash(&x509.clone()));
    assert_eq!(X509Data::default().into_iter().count(), 0);
}

#[test]
fn xmldsig11_key_info_round_trips() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>key material by reference</data></doc>",
    ))
    .unwrap();
    let mut key_info = KeyInfo::new();
    key_info.push_x509_data(X509Data::new(vec![X509DataItem::Digest(X509Digest::new(
        DigestMethod::Sha256,
        vec![1, 2, 3, 4, 5],
    ))]));
    key_info.push_key_info_reference(KeyInfoReference::new("#issuer-key-info"));
    key_info.push_der_encoded_key_value(DerEncodedKeyValue::new(vec![0x30, 0x82, 0x01, 0x0a]));

    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::EcdsaSha256)
        .with_references(vec![
            SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
        ])
        .with_key_info(Some(key_info.clone()))
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &opts, &XmlDsig11MockCrypto).unwrap();
    assert!(sig_xml.contains("dsig11:X509Digest"));
    assert!(sig_xml.contains("dsig11:KeyInfoReference"));
    assert!(sig_xml.contains("dsig11:DEREncodedKeyValue"));

    let signed = format!("<doc><data>key material by reference</data>{sig_xml}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    assert!(sig_xml.contains("<dsig11:DEREncodedKeyValue>MIIBCg==</dsig11:DEREncodedKeyValue>"));
    assert!(
        verify_first(&signed_doc, &XmlDsig11MockCrypto)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn empty_key_info_is_not_emitted() {
    let doc = Document::parse(StringEventReader::from_str("<doc><data>x</data></doc>")).unwrap();
    let opts = mock_crypto::options(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .with_key_info(Some(KeyInfo::new()));
    let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
    assert!(!sig_xml.contains("<ds:KeyInfo"));
}

#[test]
fn duplicate_key_metadata_fails_but_repeatable_key_names_remain_legal() {
    let xml = fixture("<target Id='t'/>", &reference("#t", ""))
        .to_xml_string()
        .unwrap();
    for content in [
        "<ds:KeyInfo/><ds:KeyInfo/>",
        "<ds:KeyInfo><ds:KeyValue><ds:RSAKeyValue><ds:Modulus>AQ==</ds:Modulus><ds:Modulus>Ag==</ds:Modulus><ds:Exponent>AQ==</ds:Exponent></ds:RSAKeyValue></ds:KeyValue></ds:KeyInfo>",
        "<ds:KeyInfo><ds:KeyValue><ds:DSAKeyValue><ds:Y>AQ==</ds:Y><ds:Y>Ag==</ds:Y></ds:DSAKeyValue></ds:KeyValue></ds:KeyInfo>",
        "<ds:KeyInfo><ds:RetrievalMethod URI='key'><ds:Transforms/><ds:Transforms/></ds:RetrievalMethod></ds:KeyInfo>",
        "<ds:KeyInfo><ds:X509Data><ds:X509IssuerSerial><ds:X509IssuerName>a</ds:X509IssuerName><ds:X509IssuerName>b</ds:X509IssuerName><ds:X509SerialNumber>1</ds:X509SerialNumber></ds:X509IssuerSerial></ds:X509Data></ds:KeyInfo>",
    ] {
        let changed = xml.replace("</ds:Signature>", &format!("{content}</ds:Signature>"));
        let doc = Document::parse(StringEventReader::from_str(&changed)).unwrap();
        assert!(
            dsig::verify_first(&doc)
                .unwrap_err()
                .context()
                .unwrap()
                .starts_with("duplicate ")
        );
    }

    let changed = xml.replace("</ds:Signature>", "<ds:KeyInfo><ds:KeyName>a</ds:KeyName><ds:KeyName>b</ds:KeyName></ds:KeyInfo></ds:Signature>");
    let doc = Document::parse(StringEventReader::from_str(&changed)).unwrap();
    assert!(matches!(
        dsig::verify_first(&doc).unwrap(),
        dsig::SignatureStep::Crypto(_)
    ));
}

#[test]
fn key_value_rejects_multiple_key_elements_before_requesting_crypto() {
    let source = fixture("<target Id='t'/>", &reference("#t", ""))
        .to_xml_string()
        .unwrap();
    let source = source.replace(
        "</ds:Signature>",
        "<ds:KeyInfo><ds:KeyValue><first xmlns='urn:key'/><second xmlns='urn:key'/>\
         </ds:KeyValue></ds:KeyInfo></ds:Signature>",
    );
    let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    for error in [
        dsig::verify_first(&doc).unwrap_err(),
        dsig::verify_first_incremental(&doc, &memory).unwrap_err(),
    ] {
        assert_eq!(
            error.context(),
            Some("KeyValue must contain at most one key element")
        );
    }
}

/// Verification takes its key from the `CryptoProvider`, never from the document. A `KeyInfo`
/// offering a different key than the provider's key must not change the outcome.
/// A signature with no `KeyInfo` must verify the same way.
#[test]
fn key_info_does_not_influence_verification() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>payload</data></doc>",
    ))
    .unwrap();
    let base = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![
            SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
        ])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );

    let mut misleading = KeyInfo::new();
    misleading.push_key_name("not-the-key-that-signed-this");
    misleading.push_key_value(KeyValue::Rsa(RsaKeyValue::new(vec![9; 32], vec![1, 0, 1])));

    for key_info in [None, Some(misleading)] {
        let sig_xml = sign(&doc, &base.clone().with_key_info(key_info), &MockCrypto).unwrap();
        let signed = Document::parse(StringEventReader::from_str(
            &(format!("<doc><data>payload</data>{sig_xml}</doc>")),
        ))
        .unwrap();
        assert!(verify_first(&signed, &MockCrypto).unwrap().is_valid());
    }
}

#[test]
fn key_info_validation_handles_extension_elements_optional_dsa_fields_and_missing_metadata() {
    let wrap = |key_info: &str| {
        let xml = format!(
            concat!(
                r#"<root xmlns:ds="http://www.w3.org/2000/09/xmldsig#" "#,
                r#"xmlns:dsig11="http://www.w3.org/2009/xmldsig11#">"#,
                r#"<target Id="t"/>"#,
                r#"<ds:Signature>"#,
                r#"<ds:SignedInfo>"#,
                r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
                r#"<ds:SignatureMethod Algorithm="urn:test:sig"/>"#,
                r##"<ds:Reference URI="#t">"##,
                r#"<ds:DigestMethod Algorithm="urn:test:dig"/>"#,
                r#"<ds:DigestValue>AQAB</ds:DigestValue>"#,
                r#"</ds:Reference>"#,
                r#"</ds:SignedInfo>"#,
                r#"<ds:SignatureValue>AQAB</ds:SignatureValue>"#,
                r#"<ds:KeyInfo>{key_info}</ds:KeyInfo>"#,
                r#"</ds:Signature></root>"#,
            ),
            key_info = key_info,
        );
        Document::parse(StringEventReader::from_str(&xml)).unwrap()
    };

    // Valid extension elements, KeyName with comment, and DSAKeyValue omitting optional P/Q/G.
    for valid_key_info in [
        "<ds:KeyName>key<!--ignored comment--></ds:KeyName>",
        r#"<other:Extension xmlns:other="urn:other"/>"#,
        r#"<ds:KeyValue><other:CustomKey xmlns:other="urn:other"/></ds:KeyValue>"#,
        "<ds:KeyValue><ds:DSAKeyValue><ds:Y>AQAB</ds:Y></ds:DSAKeyValue></ds:KeyValue>",
        r#"<ds:X509Data><other:CustomX509 xmlns:other="urn:other"/></ds:X509Data>"#,
    ] {
        assert!(
            dsig::verify_first(&wrap(valid_key_info)).is_ok(),
            "expected valid KeyInfo: {valid_key_info}"
        );
    }

    // Missing required attributes/elements and malformed base64 in X509Certificate.
    for (invalid_key_info, expected_context) in [
        ("<dsig11:KeyInfoReference/>", "KeyInfoReference missing URI"),
        (
            "<ds:KeyValue><ds:RSAKeyValue><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
            "RSAKeyValue missing Modulus",
        ),
        (
            "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>AQAB</ds:Modulus></ds:RSAKeyValue></ds:KeyValue>",
            "RSAKeyValue missing Exponent",
        ),
        (
            r##"<ds:RetrievalMethod URI="#k"><ds:Transforms><ds:Transform/></ds:Transforms></ds:RetrievalMethod>"##,
            "RetrievalMethod Transform missing Algorithm",
        ),
        (
            "<ds:X509Data><ds:X509IssuerSerial><ds:X509SerialNumber>1</ds:X509SerialNumber></ds:X509IssuerSerial></ds:X509Data>",
            "X509IssuerSerial missing X509IssuerName",
        ),
        (
            "<ds:X509Data><ds:X509IssuerSerial><ds:X509IssuerName>CN=A</ds:X509IssuerName></ds:X509IssuerSerial></ds:X509Data>",
            "X509IssuerSerial missing X509SerialNumber",
        ),
        (
            "<ds:X509Data><dsig11:X509Digest>AQAB</dsig11:X509Digest></ds:X509Data>",
            "X509Digest missing Algorithm",
        ),
        (
            "<ds:X509Data><ds:X509Certificate>AQ=</ds:X509Certificate></ds:X509Data>",
            "X509Certificate is not valid base64",
        ),
        (
            "<ds:X509Data><ds:X509Certificate>Zg==Zg==</ds:X509Certificate></ds:X509Data>",
            "X509Certificate is not valid base64",
        ),
        (
            "<ds:X509Data><ds:X509Certificate>Zm=9</ds:X509Certificate></ds:X509Data>",
            "X509Certificate is not valid base64",
        ),
        (
            "<ds:X509Data><ds:X509Certificate>Zm9!</ds:X509Certificate></ds:X509Data>",
            "X509Certificate is not valid base64",
        ),
    ] {
        let err = dsig::verify_first(&wrap(invalid_key_info)).unwrap_err();
        assert_eq!(
            err.context(),
            Some(expected_context),
            "input: {invalid_key_info}"
        );
    }
}
