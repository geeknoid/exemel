//! Helpers for signing and verifying documents read from event readers.
#![expect(clippy::unwrap_used, reason = "test helpers")]

use crate::support::algorithms::{HMAC_SHA1, SHA1};
use std::cell::Cell;

use crate::support::reader_options;
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::dom::{Document, DocumentLoadOptions, DocumentOptions};
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions,
};
use exemel::stream;
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, Position, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::rc::Rc;

pub(crate) const PAYLOAD: &str = "<root><claim xml:id=\"claim\">hello &amp; world</claim></root>";

pub(crate) const KEY: &[u8] = b"public development-only DSig loading test key";

pub(crate) struct Crypto<'k> {
    key: &'k [u8],
    pub(crate) hashes: BTreeMap<usize, Sha1>,
    pub(crate) calls: Rc<Cell<usize>>,
    pub(crate) starts: usize,
    pub(crate) finishes: usize,
    pub(crate) max_update: usize,
}

impl<'k> Crypto<'k> {
    pub(crate) fn new(key: &'k [u8]) -> Self {
        Self {
            key,
            hashes: BTreeMap::new(),
            calls: Rc::default(),
            starts: 0,
            finishes: 0,
            max_update: 0,
        }
    }

    pub(crate) fn answer<'a, T>(
        &mut self,
        request: CryptoRequest<'a, T>,
    ) -> Result<SignatureStep<'a, T>> {
        self.calls.set(self.calls.get() + 1);
        let refused = || {
            Error::unsupported_feature(Position::new(17, 2, 3))
                .with_context("caller rejected algorithm")
        };
        match request {
            CryptoRequest::Digest(request) => {
                if request.algorithm() != SHA1 {
                    return request.fail(refused());
                }
                let value = Sha1::digest(request.data()).to_vec();
                request.provide(value)
            }
            CryptoRequest::Sign(request) => {
                if request.algorithm() != HMAC_SHA1 {
                    return request.fail(refused());
                }
                let mut mac = <Hmac<Sha1>>::new_from_slice(self.key).unwrap();
                mac.update(request.data());
                request.provide(mac.finalize().into_bytes().to_vec())
            }
            CryptoRequest::Verify(request) => {
                if request.algorithm() != HMAC_SHA1 {
                    return request.fail(refused());
                }
                let mut mac = <Hmac<Sha1>>::new_from_slice(self.key).unwrap();
                mac.update(request.data());
                let valid = mac.verify_slice(request.signature()).is_ok();
                request.provide(valid)
            }
            CryptoRequest::DigestStart(request) => {
                if request.algorithm() != SHA1 {
                    return request.fail(refused());
                }
                assert!(self.hashes.insert(request.id(), Sha1::new()).is_none());
                self.starts += 1;
                request.provide(())
            }
            CryptoRequest::DigestUpdate(request) => {
                self.max_update = self.max_update.max(request.data().len());
                self.hashes
                    .get_mut(&request.id())
                    .unwrap()
                    .update(request.data());
                request.provide(())
            }
            CryptoRequest::DigestFinish(request) => {
                let digest = self.hashes.remove(&request.id()).unwrap().finalize();
                self.finishes += 1;
                request.provide(digest.to_vec())
            }
        }
    }

    pub(crate) fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> Result<T> {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return Ok(value),
                SignatureStep::Crypto(request) => self.answer(request)?,
            };
        }
    }
}

pub(crate) fn options() -> SigningOptions {
    SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(HMAC_SHA1),
    )
    .with_references(vec![
        SignReference::new("#claim", DigestMethod::from_uri(SHA1))
            .with_canonicalization_method(CanonicalizationMethod::Exclusive),
    ])
    .with_detached_signature()
}

pub(crate) fn memory() -> FixedBlockMemory {
    FixedBlockMemory::new(NonZeroU32::new(4096).unwrap())
}

pub(crate) fn document_options() -> DocumentLoadOptions {
    DocumentLoadOptions::new().with_document_options(DocumentOptions::from(reader_options()))
}

pub(crate) fn document(input: impl AsRef<str>) -> Result<Document> {
    {
        let load_options: &DocumentLoadOptions = &document_options();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                input.as_ref(),
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
}

pub(crate) fn events(input: &str) -> StringEventReader<'_> {
    stream::adapters::StringEventReader::from_str_with_options(input, &reader_options())
}

pub(crate) fn signed_xml(crypto: &mut Crypto<'_>, copies: usize) -> String {
    let doc = document(PAYLOAD).unwrap();
    let signature = crypto.drive(dsig::sign(&doc, options()).unwrap()).unwrap();
    PAYLOAD.replace(
        "</root>",
        &format!("{}</root>", signature.to_xml().repeat(copies)),
    )
}
