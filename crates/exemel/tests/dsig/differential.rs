//! Signatures compared against independently produced canonical bytes and crypto vectors.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::{HMAC_SHA1, SHA1};
use crate::support::loading::{Crypto, document, events, memory};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::dom::Document;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::num::NonZeroU32;

#[derive(Deserialize)]
struct Reference {
    uri: String,
    canonical: String,
    digest: String,
}

#[derive(Deserialize)]
struct Vector {
    method: String,
    payload: String,
    key: String,
    references: Vec<Reference>,
    signed_info: String,
    signature: String,
    xml: String,
}

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Vector>,
}

#[derive(Deserialize)]
struct MerlinVector {
    canonical_reference: String,
    canonical_signed_info: String,
    digest: String,
    signature: String,
    declared_hmac_bits: u32,
}

#[derive(Deserialize)]
struct MerlinVectors {
    cases: Vec<MerlinVector>,
}

struct Oracle<'a> {
    vector: &'a Vector,
    exact: bool,
    contexts: BTreeMap<usize, (Sha1, Vec<u8>)>,
    finished: Vec<usize>,
    allow_collected: bool,
}

impl<'a> Oracle<'a> {
    fn new(vector: &'a Vector, exact: bool) -> Self {
        Self {
            vector,
            exact,
            contexts: BTreeMap::new(),
            finished: Vec::new(),
            allow_collected: false,
        }
    }

    fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> T {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return value,
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    assert!(
                        !self.allow_collected,
                        "collected entry points must retain Digest requests"
                    );
                    assert_eq!(request.algorithm(), SHA1);
                    assert!(request.id() < self.vector.references.len());
                    assert!(
                        self.contexts
                            .insert(request.id(), (Sha1::new(), Vec::new()))
                            .is_none()
                    );
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    assert!(request.data().len() <= 65_536);
                    let (hash, bytes) = self.contexts.get_mut(&request.id()).unwrap();
                    hash.update(request.data());
                    bytes.extend_from_slice(request.data());
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    let (hash, bytes) = self.contexts.remove(&request.id()).unwrap();
                    let digest = hash.finalize().to_vec();
                    if self.exact {
                        let expected = &self.vector.references[request.id()];
                        assert_eq!(
                            bytes,
                            expected.canonical.as_bytes(),
                            "{}",
                            self.vector.method
                        );
                        assert_eq!(STANDARD.encode(&digest), expected.digest);
                    }
                    self.finished.push(request.id());
                    request.provide(digest).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    assert_eq!(request.algorithm(), HMAC_SHA1);
                    assert_eq!(request.data(), self.vector.signed_info.as_bytes());
                    if self.exact {
                        assert_eq!(STANDARD.encode(request.signature()), self.vector.signature);
                    }
                    let mut mac = <Hmac<Sha1>>::new_from_slice(self.vector.key.as_bytes()).unwrap();
                    mac.update(request.data());
                    let valid = mac.verify_slice(request.signature()).is_ok();
                    request.provide(valid).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                    assert_eq!(request.algorithm(), HMAC_SHA1);
                    assert_eq!(request.data(), self.vector.signed_info.as_bytes());
                    let mut mac = <Hmac<Sha1>>::new_from_slice(self.vector.key.as_bytes()).unwrap();
                    mac.update(request.data());
                    let signature = mac.finalize().into_bytes().to_vec();
                    assert_eq!(STANDARD.encode(&signature), self.vector.signature);
                    request.provide(signature).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                    assert!(
                        self.allow_collected,
                        "incremental paths must not collect this reference"
                    );
                    assert_eq!(request.algorithm(), SHA1);
                    let id = self.finished.len();
                    let expected = &self.vector.references[id];
                    assert_eq!(request.data(), expected.canonical.as_bytes());
                    let digest = Sha1::digest(request.data()).to_vec();
                    assert_eq!(STANDARD.encode(&digest), expected.digest);
                    self.finished.push(id);
                    request.provide(digest).unwrap()
                }
            };
        }
    }
}

#[test]
fn pinned_merlin_hmac_bytes_and_declared_parameters() {
    let vectors: MerlinVectors =
        serde_json::from_str(include_str!("data/merlin_hmac_oracle.json")).unwrap();
    assert_eq!(vectors.cases.len(), 2);
    for vector in vectors.cases {
        let xml = format!(
            "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">{}<SignatureValue>{}</SignatureValue>{}</Signature>",
            vector.canonical_signed_info, vector.signature, vector.canonical_reference
        );
        let truncation = match vector.declared_hmac_bits {
            160 => None,
            80 => Some(80),
            bits => panic!("unexpected declared HMAC length {bits}"),
        };
        for (input, valid) in [
            (&xml, true),
            (&xml.replace("some text", "changed text"), false),
        ] {
            let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
            let SignatureStep::Crypto(CryptoRequest::Verify(request)) =
                dsig::verify_first(&doc).unwrap()
            else {
                panic!("SignedInfo authentication must precede reference digests");
            };
            assert_eq!(request.algorithm(), HMAC_SHA1);
            assert_eq!(request.data(), vector.canonical_signed_info.as_bytes());
            assert_eq!(STANDARD.encode(request.signature()), vector.signature);
            assert_eq!(request.hmac_output_length(), truncation);
            assert_eq!(
                u32::try_from(request.signature().len() * 8).unwrap(),
                vector.declared_hmac_bits
            );
            let mut mac = <Hmac<Sha1>>::new_from_slice(b"secret").unwrap();
            mac.update(request.data());
            if truncation.is_some() {
                mac.verify_truncated_left(request.signature()).unwrap();
            } else {
                mac.verify_slice(request.signature()).unwrap();
            }
            let SignatureStep::Crypto(CryptoRequest::Digest(request)) =
                request.provide(true).unwrap()
            else {
                panic!("the existing navigator route must retain collected requests");
            };
            assert_eq!(request.algorithm(), SHA1);
            if valid {
                assert_eq!(request.data(), vector.canonical_reference.as_bytes());
            }
            let digest = Sha1::digest(request.data()).to_vec();
            assert_eq!(STANDARD.encode(&digest) == vector.digest, valid);
            let SignatureStep::Complete(result) = request.provide(digest).unwrap() else {
                panic!("one reference must complete after its digest");
            };
            assert_eq!(result.is_valid(), valid);
            let object = doc
                .cursor_descendants(doc.root_handle().as_node())
                .find(|&node| doc.local_name(node) == Some("Object"))
                .unwrap();
            assert_eq!(result.covers(object), valid);
            assert_eq!(
                result.covers(doc.cursor_first_child(object).unwrap()),
                valid
            );
            assert!(!result.covers(doc.root_handle().as_node()));
        }
    }
}

#[test]
fn six_event_modes_match_independent_canonical_and_crypto_vectors() {
    let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
    let cases: Vec<Vector> = [
        include_str!("data/event_vectors.json"),
        include_str!("data/event_xml_id_vectors.json"),
    ]
    .into_iter()
    .flat_map(|fixture| serde_json::from_str::<Vectors>(fixture).unwrap().cases)
    .collect();
    assert_eq!(cases.len(), 12);
    for vector in &cases {
        let memory = FixedBlockMemory::new(NonZeroU32::new(4096).unwrap());
        let metadata = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&vector.xml)).unwrap(),
        )
        .unwrap();
        let mut oracle = Oracle::new(vector, true);
        let mut verifier = oracle.drive(metadata.verify_events(&memory).unwrap());
        assert!(verifier.signature_valid());
        let mut input = StringEventReader::from_str_with_options(&vector.payload, &reader_options);
        while let Some(event) = input.next_event() {
            oracle.drive(verifier.push(&event.unwrap()).unwrap());
        }
        let result = oracle.drive(verifier.finish().unwrap());
        assert!(result.is_valid(), "{}", vector.method);
        assert_eq!(result.references().len(), 2);
        for (reference, expected) in result.references().iter().zip(&vector.references) {
            assert_eq!(reference.uri(), expected.uri);
        }
        assert_eq!(oracle.finished.len(), 2);
        assert!(oracle.contexts.is_empty());

        let method = CanonicalizationMethod::try_from(vector.method.as_str()).unwrap();
        let options = SigningOptions::new(method, SignatureMethod::from_uri(HMAC_SHA1))
            .with_detached_signature()
            .with_references(vector.references.iter().map(|reference| {
                SignReference::new(&reference.uri, DigestMethod::from_uri(SHA1))
                    .with_canonicalization_method(method)
            }));
        #[cfg(feature = "std")]
        for size in [1, 7, 8192] {
            let mut signer = dsig::sign_bytes(options.clone(), &memory).unwrap();
            let mut signing_oracle = Oracle::new(vector, true);
            for chunk in vector.payload.as_bytes().chunks(size) {
                signing_oracle.drive(signer.push(chunk).unwrap());
            }
            let signature = signing_oracle.drive(signer.finish().unwrap());
            assert_eq!(
                STANDARD.encode(signature.signature_value()),
                vector.signature
            );
            assert_eq!(signing_oracle.finished.len(), 2);
            assert_eq!(signing_oracle.contexts.len(), 0);

            let mut verification_oracle = Oracle::new(vector, true);
            let mut verifier = verification_oracle.drive(metadata.verify_bytes(&memory).unwrap());
            for chunk in vector.payload.as_bytes().chunks(size) {
                verification_oracle.drive(verifier.push(chunk).unwrap());
            }
            let result = verification_oracle.drive(verifier.finish().unwrap());
            assert!(result.is_valid());
            assert_eq!(result.references().len(), 2);
            assert_eq!(verification_oracle.finished.len(), 2);
            assert_eq!(verification_oracle.contexts.len(), 0);
        }
        let doc = Document::parse(StringEventReader::from_str(&vector.payload)).unwrap();
        let mut collected = Oracle::new(vector, true);
        collected.allow_collected = true;
        let signature = collected.drive(dsig::sign(&doc, options.clone()).unwrap());
        assert_eq!(
            STANDARD.encode(signature.signature_value()),
            vector.signature
        );
        assert_eq!(collected.finished.len(), 2);
        let mut incremental = Oracle::new(vector, true);
        let signature =
            incremental.drive(dsig::sign_incremental(&doc, options.clone(), &memory).unwrap());
        assert_eq!(
            STANDARD.encode(signature.signature_value()),
            vector.signature
        );
        assert_eq!(incremental.finished.len(), 2);
        let mut signer = dsig::sign_events(options, &memory).unwrap();
        let mut oracle = Oracle::new(vector, true);
        let mut input = StringEventReader::from_str_with_options(&vector.payload, &reader_options);
        while let Some(event) = input.next_event() {
            oracle.drive(signer.push(&event.unwrap()).unwrap());
        }
        let signature = oracle.drive(signer.finish().unwrap());
        assert_eq!(
            STANDARD.encode(signature.signature_value()),
            vector.signature
        );
        assert!(oracle.contexts.is_empty());
    }
}

#[test]
fn independently_signed_event_vectors_reject_payload_and_signature_changes() {
    let vectors: Vectors = serde_json::from_str(include_str!("data/event_vectors.json")).unwrap();
    for vector in &vectors.cases {
        for alter_signature in [false, true] {
            let memory = FixedBlockMemory::new(NonZeroU32::new(4096).unwrap());
            let xml = if alter_signature {
                let mut value = STANDARD.decode(&vector.signature).unwrap();
                value[0] ^= 1;
                vector
                    .xml
                    .replace(&vector.signature, &STANDARD.encode(value))
            } else {
                vector.xml.clone()
            };
            let metadata = SignatureForStreaming::compile(
                Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            )
            .unwrap();
            let mut oracle = Oracle::new(vector, false);
            let mut verifier = oracle.drive(metadata.verify_events(&memory).unwrap());
            assert_eq!(verifier.signature_valid(), !alter_signature);
            if verifier.signature_valid() {
                let changed = vector.payload.replace("A &amp; B", "tampered");
                let mut input = StringEventReader::from_str_with_options(
                    &changed,
                    &ReaderOptions::default().with_dtd(DtdPolicy::Prohibit),
                );
                while let Some(event) = input.next_event() {
                    oracle.drive(verifier.push(&event.unwrap()).unwrap());
                }
            }
            let result = oracle.drive(verifier.finish().unwrap());
            assert!(!result.is_valid());
            assert_eq!(result.references(), []);
            assert!(oracle.contexts.is_empty());
            assert_eq!(oracle.finished.len(), if alter_signature { 0 } else { 2 });
        }
    }
}

#[test]
fn independent_openssl_vectors_cover_all_canonicalization_modes() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Reference {
        uri: String,
    }
    #[derive(Deserialize)]
    struct Vector {
        method: String,
        payload: String,
        key: String,
        references: Vec<Reference>,
        signature: String,
        xml: String,
    }
    #[derive(Deserialize)]
    struct Vectors {
        cases: Vec<Vector>,
    }
    let mut checked = 0;
    for fixture in [
        include_str!("data/event_vectors.json"),
        include_str!("data/event_xml_id_vectors.json"),
    ] {
        for vector in serde_json::from_str::<Vectors>(fixture).unwrap().cases {
            let mut crypto = Crypto::new(vector.key.as_bytes());
            let compiled = SignatureForStreaming::compile(document(&vector.xml).unwrap()).unwrap();
            let verdict = compiled
                .verify_reader(
                    events(&vector.payload),
                    &mut |r| crypto.answer(r),
                    &memory(),
                )
                .unwrap();
            assert!(verdict.is_valid(), "{}", vector.method);
            assert_eq!(verdict.references().len(), vector.references.len());
            let method = CanonicalizationMethod::try_from(vector.method.as_str()).unwrap();
            let options = SigningOptions::new(method, SignatureMethod::from_uri(HMAC_SHA1))
                .with_detached_signature()
                .with_references(vector.references.iter().map(|reference| {
                    SignReference::new(&reference.uri, DigestMethod::from_uri(SHA1))
                        .with_canonicalization_method(method)
                }));
            let signature = dsig::sign_reader(
                events(&vector.payload),
                &options,
                &mut |r| crypto.answer(r),
                &memory(),
            )
            .unwrap();
            assert_eq!(
                STANDARD.encode(signature.signature_value()),
                vector.signature
            );
            let doc = document(&vector.payload).unwrap();
            let collected = crypto.drive(dsig::sign(&doc, options).unwrap()).unwrap();
            assert_eq!(
                STANDARD.encode(collected.signature_value()),
                vector.signature
            );
            assert!(crypto.hashes.is_empty());
            assert_eq!(crypto.starts, crypto.finishes);
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
}
