//! An HMAC-SHA1 driver that answers resumable crypto requests.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test helpers")]

use exemel::dsig::{
    CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions,
};
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};

pub(crate) const DIGEST: &str = "urn:test:sha1";

pub(crate) const SIGNATURE: &str = "urn:test:hmac-sha1";

pub(crate) fn options() -> SigningOptions {
    SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(SIGNATURE),
    )
    .with_references(vec![
        SignReference::new("", DigestMethod::from_uri(DIGEST)).with_enveloped(true),
    ])
}

pub(crate) fn digest(data: &[u8]) -> Vec<u8> {
    Sha1::digest(data).to_vec()
}

pub(crate) fn signature(data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha1>::new_from_slice(b"test fixture key").unwrap();
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

pub(crate) fn drive<'a, T: 'a>(mut step: SignatureStep<'a, T>) -> exemel::Result<T> {
    loop {
        step = match step {
            SignatureStep::Complete(value) => return Ok(value),
            SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                assert_eq!(request.algorithm(), DIGEST);
                let value = digest(request.data());
                request.provide(value)?
            }
            SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                assert_eq!(request.algorithm(), SIGNATURE);
                let value = signature(request.data());
                request.provide(value)?
            }
            SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                assert_eq!(request.algorithm(), SIGNATURE);
                let mut mac = Hmac::<Sha1>::new_from_slice(b"test fixture key").unwrap();
                mac.update(request.data());
                let valid = mac.verify_slice(request.signature()).is_ok();
                request.provide(valid)?
            }
            SignatureStep::Crypto(_) => {
                panic!("navigator operations must use complete-byte requests")
            }
        };
    }
}
