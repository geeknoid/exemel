//! A complete caller-driven signing and verification example.
//!
//! This example uses a public test key and legacy HMAC-SHA1.
//! It is not a key-management or production algorithm policy.
//!
//! Run with `cargo run -p exemel --features dsig --example dsig_request_driver`.
use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};
use exemel::{Error, Position, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, btree_map::Entry};

const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
const TEST_KEY: &[u8] = b"public interoperability example key";

fn failure(message: &'static str) -> Error {
    Error::well_formedness(Position::START).with_context(message)
}

#[derive(Default)]
struct CallerCrypto {
    hashes: BTreeMap<usize, Sha1>,
}

impl CallerCrypto {
    fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> Result<T> {
        let result = (|| {
            loop {
                step = match step {
                    SignatureStep::Complete(value) => return Ok(value),
                    SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                        if request.algorithm() == SHA1 {
                            let value = Sha1::digest(request.data()).to_vec();
                            request.provide(value)?
                        } else {
                            request.fail(failure("digest algorithm not approved"))?
                        }
                    }
                    SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                        if request.algorithm() == HMAC_SHA1 {
                            let mut mac = <Hmac<Sha1>>::new_from_slice(TEST_KEY)
                                .map_err(|_error| failure("caller key initialization failed"))?;
                            mac.update(request.data());
                            request.provide(mac.finalize().into_bytes().to_vec())?
                        } else {
                            request.fail(failure("signature algorithm not approved"))?
                        }
                    }
                    SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                        if request.algorithm() == HMAC_SHA1 {
                            let mut mac = <Hmac<Sha1>>::new_from_slice(TEST_KEY)
                                .map_err(|_error| failure("caller key initialization failed"))?;
                            mac.update(request.data());
                            // Exemel checks a declared truncation against the signature length.
                            let valid = if request.hmac_output_length().is_some() {
                                mac.verify_truncated_left(request.signature()).is_ok()
                            } else {
                                mac.verify_slice(request.signature()).is_ok()
                            };
                            request.provide(valid)?
                        } else {
                            request.fail(failure("signature algorithm not approved"))?
                        }
                    }
                    SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                        if request.algorithm() == SHA1 {
                            match self.hashes.entry(request.id()) {
                                Entry::Vacant(entry) => {
                                    entry.insert(Sha1::new());
                                }
                                Entry::Occupied(_) => {
                                    return Err(failure("duplicate digest context"));
                                }
                            }
                            request.provide(())?
                        } else {
                            request.fail(failure("digest algorithm not approved"))?
                        }
                    }
                    SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                        let hash = self
                            .hashes
                            .get_mut(&request.id())
                            .ok_or_else(|| failure("missing digest context"))?;
                        hash.update(request.data());
                        request.provide(())?
                    }
                    SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                        let hash = self
                            .hashes
                            .remove(&request.id())
                            .ok_or_else(|| failure("missing digest context"))?;
                        request.provide(hash.finalize().to_vec())?
                    }
                };
            }
        })();
        if result.is_err() {
            self.hashes.clear();
        }
        result
    }
}

fn run() -> Result<()> {
    let source = "<doc><item Id=\"item\">hello</item></doc>";
    let options = SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(HMAC_SHA1),
    )
    .with_references(vec![
        SignReference::new("#item", DigestMethod::from_uri(SHA1))
            .with_canonicalization_method(CanonicalizationMethod::Exclusive),
    ])
    .with_detached_signature();

    {
        let mut crypto = CallerCrypto::default();
        let mut doc = Document::parse(StringEventReader::from_str(source))?;
        let parent = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .ok_or_else(|| failure("missing document element"))?;
        let insertion_options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::from_uri(HMAC_SHA1),
        )
        .with_references(options.references().to_vec());
        let signature_node =
            crypto.drive(dsig::sign_and_insert(&mut doc, parent, insertion_options)?)?;
        let result = crypto.drive(dsig::verify(doc.resolve(signature_node)?)?)?;
        let text = doc
            .root()
            .as_node()
            .descendants()
            .find(|&node| node.string_value() == "hello" && node.local_name().is_none())
            .ok_or_else(|| failure("missing consumed text"))?;
        if !result.is_valid() || !result.covers(text.handle()) {
            return Err(failure("consumed text is not authenticated"));
        }
        assert_eq!(text.string_value(), "hello");
    };

    {
        let memory = GlobalPool::new();
        let mut crypto = CallerCrypto::default();
        let mut signer = dsig::sign_events(options.clone(), &memory)?;
        let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
        let mut input = StringEventReader::from_str_with_options(source, &reader_options);
        while let Some(event) = input.next_event() {
            crypto.drive(signer.push(&event?)?)?;
        }
        let signature = crypto.drive(signer.finish()?)?;
        assert!(crypto.hashes.is_empty());
        let metadata = SignatureForStreaming::compile(Document::parse(
            StringEventReader::from_str(&(signature.to_xml())),
        )?)?;
        let mut verifier = crypto.drive(metadata.verify_events(&memory)?)?;
        if verifier.signature_valid() {
            let mut input = StringEventReader::from_str_with_options(source, &reader_options);
            while let Some(event) = input.next_event() {
                crypto.drive(verifier.push(&event?)?)?;
            }
        }
        let result = crypto.drive(verifier.finish()?)?;
        if !result.is_valid() {
            return Err(failure("event payload is not authenticated"));
        }
        assert_eq!(result.references().len(), 1);
        assert_eq!(result.references()[0].uri(), "#item");
        assert_eq!(result.references()[0].start_event(), 3);
        assert_eq!(result.references()[0].end_event(), 5);
        assert!(crypto.hashes.is_empty());
    };
    #[cfg(feature = "std")]
    {
        let memory = GlobalPool::new();
        let mut crypto = CallerCrypto::default();
        let mut signer = dsig::sign_bytes(options, &memory)?;
        for chunk in source.as_bytes().chunks(7) {
            crypto.drive(signer.push(chunk)?)?;
        }
        let signature = crypto.drive(signer.finish()?)?;
        assert!(crypto.hashes.is_empty());
        let metadata = SignatureForStreaming::compile(Document::parse(
            StringEventReader::from_str(&(signature.to_xml())),
        )?)?;
        let mut verifier = crypto.drive(metadata.verify_bytes(&memory)?)?;
        if verifier.signature_valid() {
            for chunk in source.as_bytes().chunks(3) {
                crypto.drive(verifier.push(chunk)?)?;
            }
        }
        let result = crypto.drive(verifier.finish()?)?;
        if !result.is_valid() {
            return Err(failure("byte payload is not authenticated"));
        }
        assert_eq!(result.references().len(), 1);
        assert_eq!(result.references()[0].uri(), "#item");
        assert!(crypto.hashes.is_empty());
    };
    Ok(())
}

fn main() -> Result<()> {
    run()
}

#[test]
fn run_succeeds() -> Result<()> {
    run()
}
