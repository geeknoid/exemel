use crate::dsig::{CryptoRequest, SignatureStep};
use crate::{Error, LockCell, Position, Result};
use alloc::sync::Arc;

/// A callback that answers one cryptographic request and returns the next step.
///
/// The reader functions, such as [`sign_reader`](crate::dsig::sign_reader) and
/// [`SignatureForStreaming::verify_reader`](crate::dsig::SignatureForStreaming::verify_reader),
/// take this callback instead of returning each request to you.
/// Call `provide` or `fail` on the request, and return the result unchanged.
/// The callback runs synchronously, and it can borrow local state that is not `Send`.
///
/// Exemel supplies no cryptography and no trusted keys.
/// Answer a signature mismatch with `false`, not with an error.
/// Your code owns the incremental digest contexts, and it must release them after an error or a
/// cancellation.
/// The digest IDs are unique only in one operation, so a later operation can use them again.
///
/// # Examples
///
/// A closure can answer the requests of a payload signature and of its verification:
///
/// ```
/// # mod support {
/// #     use exemel::dsig::{CryptoRequest, SignatureStep};
/// #     use hmac::{Hmac, KeyInit, Mac};
/// #     use sha1::{Digest, Sha1};
/// #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
/// #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
/// #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
/// #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
/// #         mac.update(data);
/// #         mac
/// #     }
/// #     #[derive(Default)]
/// #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
/// #     impl Crypto {
/// #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
/// #             loop {
/// #                 step = match step {
/// #                     SignatureStep::Complete(value) => return Ok(value),
/// #                     SignatureStep::Crypto(request) => self.answer(request)?,
/// #                 };
/// #             }
/// #         }
/// #         pub fn answer<'a, T>(
/// #             &mut self,
/// #             request: CryptoRequest<'a, T>,
/// #         ) -> exemel::Result<SignatureStep<'a, T>> {
/// #             match request {
/// #                 CryptoRequest::Digest(r) => {
/// #                     let d = Sha1::digest(r.data()).to_vec();
/// #                     r.provide(d)
/// #                 }
/// #                 CryptoRequest::Sign(r) => {
/// #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
/// #                     r.provide(s)
/// #                 }
/// #                 CryptoRequest::Verify(r) => {
/// #                     let ok = match r.hmac_output_length() {
/// #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
/// #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
/// #                     };
/// #                     r.provide(ok)
/// #                 }
/// #                 CryptoRequest::DigestStart(r) => {
/// #                     self.0.insert(r.id(), Sha1::new());
/// #                     r.provide(())
/// #                 }
/// #                 CryptoRequest::DigestUpdate(r) => {
/// #                     if let Some(h) = self.0.get_mut(&r.id()) {
/// #                         h.update(r.data());
/// #                     }
/// #                     r.provide(())
/// #                 }
/// #                 CryptoRequest::DigestFinish(r) => {
/// #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
/// #                     r.provide(d.unwrap_or_default())
/// #                 }
/// #             }
/// #         }
/// #     }
/// # }
/// # use support::{Crypto, HMAC_SHA1, SHA1, mac};
/// use bytesbuf::mem::GlobalPool;
/// use exemel::dom::Document;
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureForStreaming, SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::stream::{DtdPolicy, ReaderOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let payload = "<order Id='o1'>12</order>";
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let reference = SignReference::new("#o1", DigestMethod::from_uri(SHA1))
///     .with_canonicalization_method(CanonicalizationMethod::Exclusive);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference])
///     .with_detached_signature();
/// let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let signature = dsig::sign_reader(reader, &options, &mut |r| crypto.answer(r), &memory)?;
///
/// let metadata = Document::parse(StringEventReader::from_str(&signature.to_xml()))?;
/// let compiled = SignatureForStreaming::compile(metadata)?;
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let verdict = compiled.verify_reader(reader, &mut |r| crypto.answer(r), &memory)?;
/// assert!(verdict.is_valid());
/// # Ok(())
/// # }
/// ```
pub type CryptoHandler<'c> =
    dyn for<'a> FnMut(CryptoRequest<'a, ()>) -> Result<SignatureStep<'a, ()>> + 'c;

pub(super) fn drive<'a, T: Send + 'a>(
    step: SignatureStep<'a, T>,
    crypto: &mut CryptoHandler<'_>,
) -> Result<T> {
    if let SignatureStep::Complete(value) = step {
        return Ok(value);
    }
    let result = Arc::new(LockCell::new(None));
    let output = Arc::clone(&result);
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "the Complete variant returned above; try_map on Crypto only wraps the continuation and returns Ok without invoking it")]
    let mut step = step.try_map(move |value| {
        *output.borrow_mut() = Some(value);
        Ok(SignatureStep::Complete(()))
    })?;
    while let SignatureStep::Crypto(request) = step {
        step = crypto(request)?;
    }
    result.borrow_mut().take().ok_or_else(|| {
        Error::invalid_state(Position::START)
            .with_context("crypto callback did not resume its request")
    })
}
