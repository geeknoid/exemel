//! The `ds:KeyInfo` element: the key material a signature offers its verifier.

#[path = "key_info/der_encoded_key_value.rs"]
mod der_encoded_key_value;
#[path = "key_info/dsa_key_value.rs"]
mod dsa_key_value;
#[path = "key_info/key_info.rs"]
mod key_info;
#[path = "key_info/key_info_reference.rs"]
mod key_info_reference;
#[path = "key_info/key_value.rs"]
mod key_value;
#[path = "key_info/parser.rs"]
mod parser;
#[path = "key_info/retrieval_method.rs"]
mod retrieval_method;
#[path = "key_info/rsa_key_value.rs"]
mod rsa_key_value;
#[path = "key_info/x509_data.rs"]
mod x509_data;
#[path = "key_info/x509_digest.rs"]
mod x509_digest;

#[doc(inline)]
pub use der_encoded_key_value::DerEncodedKeyValue;
#[doc(inline)]
pub use dsa_key_value::DsaKeyValue;
#[doc(inline)]
pub use key_info::{KeyInfo, KeyInfoItem};
#[doc(inline)]
pub use key_info_reference::KeyInfoReference;
#[doc(inline)]
pub use key_value::KeyValue;
#[cfg(test)]
pub(crate) use parser::parse_key_info;
pub(super) use parser::validate_key_info;

#[doc(inline)]
pub use retrieval_method::RetrievalMethod;
#[doc(inline)]
pub use rsa_key_value::RsaKeyValue;
#[doc(inline)]
pub use x509_data::{X509Data, X509DataItem};
#[doc(inline)]
pub use x509_digest::X509Digest;

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    //! Tests for `ds:KeyInfo` children from XML Signature 1.0 and the policy not to act on their contents.

    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    use crate::dom::{Document, NodeHandle};
    use crate::dsig::test_crypto::{CryptoProvider, sign, verify_first};
    use crate::dsig::{
        CanonicalizationMethod, DerEncodedKeyValue, DigestMethod, DsaKeyValue, KeyInfo,
        KeyInfoItem, KeyInfoReference, KeyValue, RetrievalMethod, RsaKeyValue, SignReference,
        SignatureMethod, SigningOptions, X509Data, X509DataItem, X509Digest, parse_key_info,
    };
    use crate::stream::adapters::StringEventReader;

    /// A strict deterministic provider that accepts only SHA-256 digests and RSA-SHA256 signatures.
    struct MockCrypto;

    fn fnv1a(data: &[u8]) -> Vec<u8> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in data {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h.to_be_bytes().to_vec()
    }

    impl CryptoProvider for MockCrypto {
        fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
            (algorithm == DigestMethod::Sha256.as_str()).then(|| fnv1a(data))
        }
        fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
            (algorithm == SignatureMethod::RsaSha256.as_str()).then(|| fnv1a(data))
        }
        fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
            algorithm == SignatureMethod::RsaSha256.as_str() && fnv1a(data) == signature
        }
    }

    fn signature_node(doc: &Document) -> NodeHandle {
        doc.cursor_descendants(doc.root_handle().as_node())
            .find(|&n| doc.local_name(n) == Some("Signature"))
            .unwrap()
    }

    /// Parse a `ds:KeyInfo` given as the body of a `ds:Signature`.
    fn parse(key_info_body: &str) -> KeyInfo {
        let xml = format!(
            r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:dsig11="http://www.w3.org/2009/xmldsig11#"><ds:Signature><ds:KeyInfo>{key_info_body}</ds:KeyInfo></ds:Signature></doc>"#
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc)))
            .unwrap()
            .unwrap()
    }

    fn parse_error(key_info_body: &str) -> String {
        let xml = format!(
            r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:dsig11="http://www.w3.org/2009/xmldsig11#"><ds:Signature><ds:KeyInfo>{key_info_body}</ds:KeyInfo></ds:Signature></doc>"#
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc)))
            .expect_err("malformed KeyInfo must fail")
            .context()
            .expect("KeyInfo errors carry context")
            .to_string()
    }

    /// Sign with `key_info`, then parse it back out of the emitted signature.
    fn round_trip(key_info: &KeyInfo) -> KeyInfo {
        let doc = Document::parse(StringEventReader::from_str(
            "<doc><data>payload</data></doc>",
        ))
        .unwrap();
        let options = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::C14n10)
            .with_signature_method(SignatureMethod::RsaSha256)
            .with_references(vec![
                SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
            ])
            .with_key_info(Some(key_info.clone()))
            .with_signature_parent(
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            );
        let sig_xml = sign(&doc, &options, &MockCrypto).unwrap();
        let signed = format!("<doc><data>payload</data>{sig_xml}</doc>");
        let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
        assert!(
            verify_first(&signed_doc, &MockCrypto).unwrap().is_valid(),
            "the emitted KeyInfo broke verification"
        );
        parse_key_info(crate::dom::NodeRef::new(
            &signed_doc,
            signature_node(&signed_doc),
        ))
        .unwrap()
        .unwrap()
    }

    #[test]
    fn a_key_name_is_parsed_as_its_string_content() {
        assert_eq!(
            parse("<ds:KeyName>alice@example.com</ds:KeyName>").items(),
            vec![KeyInfoItem::KeyName("alice@example.com".to_string())]
        );
    }

    #[test]
    fn an_rsa_key_value_is_parsed_as_decoded_modulus_and_exponent() {
        let key_info = parse(
            "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>AQID</ds:Modulus><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
        );

        assert_eq!(
            key_info.items(),
            vec![KeyInfoItem::KeyValue(KeyValue::Rsa(RsaKeyValue::new(
                vec![1, 2, 3],
                vec![1, 0, 1],
            )))]
        );
    }

    /// A DSA key can omit domain parameters known from context and its generation parameters.
    /// Absent optional fields must stay absent rather than default to empty values.
    #[test]
    fn a_dsa_key_value_distinguishes_absent_parameters_from_empty_ones() {
        let minimal =
            parse("<ds:KeyValue><ds:DSAKeyValue><ds:Y>AQID</ds:Y></ds:DSAKeyValue></ds:KeyValue>");
        assert_eq!(
            minimal.items(),
            vec![KeyInfoItem::KeyValue(KeyValue::Dsa(DsaKeyValue::new(
                vec![1, 2, 3],
            )))]
        );

        let full = parse(
            "<ds:KeyValue><ds:DSAKeyValue><ds:P>AQ==</ds:P><ds:Q>Ag==</ds:Q><ds:G>Aw==</ds:G><ds:Y>BA==</ds:Y><ds:J>BQ==</ds:J><ds:Seed>Bg==</ds:Seed><ds:PgenCounter>Bw==</ds:PgenCounter></ds:DSAKeyValue></ds:KeyValue>",
        );
        assert_eq!(
            full.items(),
            vec![KeyInfoItem::KeyValue(KeyValue::Dsa(
                DsaKeyValue::new(vec![4])
                    .with_p(vec![1])
                    .with_q(vec![2])
                    .with_g(vec![3])
                    .with_j(vec![5])
                    .with_seed(vec![6])
                    .with_pgen_counter(vec![7]),
            ))]
        );
    }

    /// §4.4.2 allows any element inside `ds:KeyValue`.
    /// A key type that this crate does not model must not cause an error.
    /// Otherwise, the parser cannot inspect a signature that carries an EC key.
    #[test]
    fn an_unmodelled_key_value_is_skipped_rather_than_rejected() {
        let key_info = parse(
            r"<ds:KeyValue><dsig11:ECKeyValue><dsig11:PublicKey>AQID</dsig11:PublicKey></dsig11:ECKeyValue></ds:KeyValue><ds:KeyName>fallback</ds:KeyName>",
        );

        assert_eq!(
            key_info.items(),
            vec![KeyInfoItem::KeyName("fallback".to_string())]
        );
    }

    /// Per §4.4.4, the entries of one `X509Data` all describe the same certificate or key and must stay grouped.
    /// Two `X509Data` elements offer two alternatives, unlike one element that offers all the entries.
    #[test]
    fn each_x509_data_keeps_its_own_entries_grouped() {
        let key_info = parse(
            "<ds:X509Data><ds:X509SubjectName>CN=Alice</ds:X509SubjectName><ds:X509Certificate>AQID</ds:X509Certificate></ds:X509Data>\
         <ds:X509Data><ds:X509Certificate>BAUG</ds:X509Certificate></ds:X509Data>",
        );

        assert_eq!(
            key_info.items(),
            vec![
                KeyInfoItem::X509Data(X509Data::new(vec![
                    X509DataItem::SubjectName("CN=Alice".to_string()),
                    X509DataItem::Certificate(vec![1, 2, 3]),
                ])),
                KeyInfoItem::X509Data(X509Data::new(vec![X509DataItem::Certificate(vec![
                    4, 5, 6
                ])])),
            ]
        );
    }

    #[test]
    fn every_x509_data_entry_kind_is_parsed() {
        let key_info = parse(
            "<ds:X509Data>\
           <ds:X509IssuerSerial><ds:X509IssuerName>CN=CA,O=Example</ds:X509IssuerName><ds:X509SerialNumber>12345678901234567890</ds:X509SerialNumber></ds:X509IssuerSerial>\
           <ds:X509SKI>AQID</ds:X509SKI>\
           <ds:X509SubjectName>CN=Alice</ds:X509SubjectName>\
           <ds:X509Certificate>BAUG</ds:X509Certificate>\
           <ds:X509CRL>BwgJ</ds:X509CRL>\
           <dsig11:X509Digest Algorithm=\"urn:d\">CgsM</dsig11:X509Digest>\
         </ds:X509Data>",
        );

        let KeyInfoItem::X509Data(data) = &key_info.items()[0] else {
            panic!("expected an X509Data, got {:?}", key_info.items()[0]);
        };
        assert_eq!(
            data.items(),
            vec![
                X509DataItem::IssuerSerial {
                    // A serial number exceeds 64 bits, so it stays a string rather than an integer.
                    issuer_name: "CN=CA,O=Example".to_string(),
                    serial_number: "12345678901234567890".to_string(),
                },
                X509DataItem::SubjectKeyIdentifier(vec![1, 2, 3]),
                X509DataItem::SubjectName("CN=Alice".to_string()),
                X509DataItem::Certificate(vec![4, 5, 6]),
                X509DataItem::Crl(vec![7, 8, 9]),
                X509DataItem::Digest(X509Digest::new(
                    DigestMethod::from_uri("urn:d"),
                    vec![10, 11, 12],
                )),
            ]
        );
    }

    #[test]
    fn unmodelled_x509_data_entries_are_ignored_without_losing_known_entries() {
        let key_info = parse(
            "<ds:X509Data>\
           <ds:PGPData><ds:PGPKeyID>AQID</ds:PGPKeyID></ds:PGPData>\
           <ds:X509SubjectName>CN=Alice</ds:X509SubjectName>\
         </ds:X509Data>",
        );

        assert_eq!(
            key_info.items(),
            vec![KeyInfoItem::X509Data(X509Data::new(vec![
                X509DataItem::SubjectName("CN=Alice".to_string())
            ]))]
        );
    }

    #[test]
    fn a_retrieval_method_carries_its_type_and_transforms() {
        let key_info = parse(
            "<ds:RetrievalMethod URI=\"https://example.com/certs/alice\" Type=\"http://www.w3.org/2000/09/xmldsig#X509Data\">\
           <ds:Transforms><ds:Transform Algorithm=\"urn:t1\"></ds:Transform><ds:Transform Algorithm=\"urn:t2\"></ds:Transform></ds:Transforms>\
         </ds:RetrievalMethod>",
        );

        assert_eq!(
            key_info.items(),
            vec![KeyInfoItem::RetrievalMethod(
                RetrievalMethod::new("https://example.com/certs/alice")
                    .with_type_uri("http://www.w3.org/2000/09/xmldsig#X509Data")
                    .with_transforms(vec!["urn:t1".to_string(), "urn:t2".to_string()]),
            )]
        );
    }

    /// Parsing a `RetrievalMethod` must not fetch it. Otherwise, a document under verification can direct an outbound request.
    /// This test makes sure that verification succeeds without consulting a resolver.
    /// The URI cannot resolve.
    #[test]
    fn a_retrieval_method_uri_is_never_dereferenced() {
        let mut key_info = KeyInfo::new();
        key_info
            .push_retrieval_method(RetrievalMethod::new("https://attacker.example/collect?x=1"));

        assert_eq!(round_trip(&key_info), key_info);
    }

    /// Every modeled item kind must survive being written and read back, or the signer and the parser
    /// disagree about what a `KeyInfo` means.
    #[test]
    fn every_key_info_item_kind_round_trips_through_signing() {
        let mut key_info = KeyInfo::new();
        key_info.push_key_name("alice@example.com");
        key_info.push_key_value(KeyValue::Rsa(RsaKeyValue::new(
            vec![1, 2, 3],
            vec![1, 0, 1],
        )));
        key_info.push_key_value(KeyValue::Dsa(
            DsaKeyValue::new(vec![4])
                .with_p(vec![1])
                .with_q(vec![2])
                .with_g(vec![3])
                .with_j(vec![5])
                .with_seed(vec![6])
                .with_pgen_counter(vec![7]),
        ));
        key_info.push_retrieval_method(
            RetrievalMethod::new("#other-key-info")
                .with_type_uri("urn:type")
                .with_transforms(vec!["urn:t1".to_string()]),
        );
        key_info.push_x509_data(X509Data::new(vec![
            X509DataItem::IssuerSerial {
                issuer_name: "CN=CA".to_string(),
                serial_number: "42".to_string(),
            },
            X509DataItem::SubjectKeyIdentifier(vec![1, 2, 3]),
            X509DataItem::SubjectName("CN=Alice".to_string()),
            X509DataItem::Certificate(vec![4, 5, 6]),
            X509DataItem::Crl(vec![7, 8, 9]),
            X509DataItem::Digest(X509Digest::new(DigestMethod::Sha256, vec![10, 11, 12])),
        ]));
        key_info.push_der_encoded_key_value(DerEncodedKeyValue::new(vec![0x30, 0x82]));
        key_info.push_key_info_reference(KeyInfoReference::new("#issuer-key-info"));

        assert_eq!(round_trip(&key_info), key_info);
    }

    /// Names and distinguished names contain markup characters.
    /// Pasting them without escaping produces a signature document that is not well-formed.
    #[test]
    fn markup_in_key_info_text_is_escaped_and_survives_a_round_trip() {
        let mut key_info = KeyInfo::new();
        key_info.push_key_name("a&b<c>d\"e");
        key_info.push_x509_data(X509Data::new(vec![X509DataItem::SubjectName(
            "CN=A&B, O=<Example>".to_string(),
        )]));
        key_info.push_retrieval_method(RetrievalMethod::new("urn:x?a=1&b=<2>"));

        assert_eq!(round_trip(&key_info), key_info);
    }

    #[test]
    fn a_malformed_classic_key_info_child_is_an_error() {
        for (body, what) in [
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
                "RSAKeyValue without a Modulus",
            ),
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>@@</ds:Modulus><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
                "a Modulus that is not base64",
            ),
            (
                "<ds:KeyValue><ds:DSAKeyValue><ds:P>AQ==</ds:P></ds:DSAKeyValue></ds:KeyValue>",
                "DSAKeyValue without a Y",
            ),
            ("<ds:RetrievalMethod/>", "RetrievalMethod without a URI"),
            (
                "<ds:RetrievalMethod URI=\"#k\"><ds:Transforms><ds:Transform/></ds:Transforms></ds:RetrievalMethod>",
                "a Transform without an Algorithm",
            ),
            (
                "<ds:X509Data><ds:X509IssuerSerial><ds:X509SerialNumber>1</ds:X509SerialNumber></ds:X509IssuerSerial></ds:X509Data>",
                "X509IssuerSerial without an X509IssuerName",
            ),
            (
                "<ds:X509Data><ds:X509Certificate>@@</ds:X509Certificate></ds:X509Data>",
                "a certificate that is not base64",
            ),
            (
                "<ds:X509Data><ds:X509SKI>@@</ds:X509SKI></ds:X509Data>",
                "a subject key identifier that is not base64",
            ),
        ] {
            let xml = format!(
                r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#" xmlns:dsig11="http://www.w3.org/2009/xmldsig11#"><ds:Signature><ds:KeyInfo>{body}</ds:KeyInfo></ds:Signature></doc>"#
            );
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let _ = parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc)))
                .expect_err(what);
        }
    }

    #[test]
    fn malformed_key_info_diagnostics_identify_the_exact_field() {
        for (body, expected) in [
            (
                "<dsig11:DEREncodedKeyValue>@@</dsig11:DEREncodedKeyValue>",
                "DEREncodedKeyValue is not valid base64",
            ),
            ("<dsig11:KeyInfoReference/>", "KeyInfoReference missing URI"),
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
                "RSAKeyValue missing Modulus",
            ),
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>AQ==</ds:Modulus></ds:RSAKeyValue></ds:KeyValue>",
                "RSAKeyValue missing Exponent",
            ),
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>@@</ds:Modulus><ds:Exponent>AQAB</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
                "Modulus is not valid base64",
            ),
            (
                "<ds:KeyValue><ds:RSAKeyValue><ds:Modulus>AQ==</ds:Modulus><ds:Exponent>@@</ds:Exponent></ds:RSAKeyValue></ds:KeyValue>",
                "Exponent is not valid base64",
            ),
            (
                "<ds:KeyValue><ds:DSAKeyValue><ds:P>AQ==</ds:P></ds:DSAKeyValue></ds:KeyValue>",
                "DSAKeyValue missing Y",
            ),
            (
                "<ds:KeyValue><ds:DSAKeyValue><ds:Y>@@</ds:Y></ds:DSAKeyValue></ds:KeyValue>",
                "Y is not valid base64",
            ),
            ("<ds:RetrievalMethod/>", "RetrievalMethod missing URI"),
            (
                "<ds:RetrievalMethod URI=\"#k\"><ds:Transforms><ds:Transform/></ds:Transforms></ds:RetrievalMethod>",
                "RetrievalMethod Transform missing Algorithm",
            ),
            (
                "<ds:X509Data><ds:X509IssuerSerial><ds:X509SerialNumber>1</ds:X509SerialNumber></ds:X509IssuerSerial></ds:X509Data>",
                "X509IssuerSerial missing X509IssuerName",
            ),
            (
                "<ds:X509Data><ds:X509IssuerSerial><ds:X509IssuerName>issuer</ds:X509IssuerName></ds:X509IssuerSerial></ds:X509Data>",
                "X509IssuerSerial missing X509SerialNumber",
            ),
            (
                "<ds:X509Data><ds:X509SKI>@@</ds:X509SKI></ds:X509Data>",
                "X509SKI is not valid base64",
            ),
            (
                "<ds:X509Data><ds:X509Certificate>@@</ds:X509Certificate></ds:X509Data>",
                "X509Certificate is not valid base64",
            ),
            (
                "<ds:X509Data><ds:X509CRL>@@</ds:X509CRL></ds:X509Data>",
                "X509CRL is not valid base64",
            ),
            (
                "<ds:X509Data><dsig11:X509Digest>AQ==</dsig11:X509Digest></ds:X509Data>",
                "X509Digest missing Algorithm",
            ),
            (
                "<ds:X509Data><dsig11:X509Digest Algorithm=\"urn:d\">@@</dsig11:X509Digest></ds:X509Data>",
                "X509Digest is not valid base64",
            ),
        ] {
            assert_eq!(parse_error(body), expected, "body: {body}");
        }
    }

    #[test]
    fn key_info_absence_and_wrong_signature_node_are_distinct() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature/></doc>"#,
        ))
        .unwrap();
        assert_eq!(
            parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc))).unwrap(),
            None,
            "an absent KeyInfo must not become an empty KeyInfo"
        );

        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let err = parse_key_info(crate::dom::NodeRef::new(&doc, root))
            .expect_err("the document element is not ds:Signature");
        assert_eq!(err.context(), Some("node is not a ds:Signature element"));
    }

    #[test]
    fn key_info_example_parses_name_without_trusting_it() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">
             <ds:KeyInfo><ds:KeyName>trusted-key-1</ds:KeyName></ds:KeyInfo>
           </ds:Signature>"#,
        ))
        .unwrap();
        let signature = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let info = parse_key_info(crate::dom::NodeRef::new(&doc, signature))
            .unwrap()
            .unwrap();
        assert!(matches!(&info.items()[0], KeyInfoItem::KeyName(name) if name == "trusted-key-1"));
    }

    #[test]
    fn parse_key_info_rejects_malformed_dsig11_values() {
        for (xml, message) in [
            (
                r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature><ds:KeyInfo><dsig11:DEREncodedKeyValue xmlns:dsig11="http://www.w3.org/2009/xmldsig11#">@@</dsig11:DEREncodedKeyValue></ds:KeyInfo></ds:Signature></doc>"#,
                "invalid DEREncodedKeyValue base64",
            ),
            (
                r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature><ds:KeyInfo><dsig11:KeyInfoReference xmlns:dsig11="http://www.w3.org/2009/xmldsig11#"></dsig11:KeyInfoReference></ds:KeyInfo></ds:Signature></doc>"#,
                "missing KeyInfoReference URI",
            ),
            (
                r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature><ds:KeyInfo><ds:X509Data><dsig11:X509Digest xmlns:dsig11="http://www.w3.org/2009/xmldsig11#">AQID</dsig11:X509Digest></ds:X509Data></ds:KeyInfo></ds:Signature></doc>"#,
                "missing X509Digest Algorithm",
            ),
            (
                r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature><ds:KeyInfo><ds:X509Data><dsig11:X509Digest xmlns:dsig11="http://www.w3.org/2009/xmldsig11#" Algorithm="urn:digest">@@</dsig11:X509Digest></ds:X509Data></ds:KeyInfo></ds:Signature></doc>"#,
                "invalid X509Digest base64",
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let _ = parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc)))
                .expect_err(message);
        }

        let doc =
            Document::parse(StringEventReader::from_str(r"<doc><not-signature/></doc>")).unwrap();
        let _ = parse_key_info(crate::dom::NodeRef::new(
            &doc,
            doc.document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        ))
        .expect_err("parse_key_info requires a ds:Signature node");

        let doc = Document::parse(StringEventReader::from_str(r#"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:Signature><ds:KeyInfo><ds:PGPData><ds:PGPKeyID>AQID</ds:PGPKeyID></ds:PGPData></ds:KeyInfo></ds:Signature></doc>"#))
    .unwrap();
        assert_eq!(
            parse_key_info(crate::dom::NodeRef::new(&doc, signature_node(&doc))).unwrap(),
            Some(KeyInfo::new())
        );
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn read_only_source_parses_key_info() {
        use crate::dom::ReadOnlyDocument;

        let doc = Document::parse(StringEventReader::from_str(r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:KeyInfo><ds:KeyName>name</ds:KeyName></ds:KeyInfo></ds:Signature>"#))
    .unwrap();
        let read_only =
            ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let signature = read_only
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            parse_key_info(crate::dom::NodeRef::new(&read_only, signature))
                .unwrap()
                .unwrap()
                .items(),
            vec![KeyInfoItem::KeyName("name".to_string())]
        );
    }
}
