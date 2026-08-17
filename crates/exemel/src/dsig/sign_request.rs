use crate::dsig::crypto_request::request;
use alloc::{string::String, vec::Vec};

request! {
    /// A request to sign the canonical `SignedInfo` bytes with a key that your code selects.
    ///
    /// `SignedInfo` is the part of a signature that lists the references and their digests.
    /// The signing functions send this request once, after all reference digests.
    /// Select a trusted key for the algorithm, sign the data, and answer with
    /// [`provide`](Self::provide) and the signature bytes.
    /// If your policy does not allow the algorithm, or no key is available, answer with
    /// [`fail`](Self::fail).
    ///
    /// # Examples
    ///
    /// Sign the `SignedInfo` bytes with an HMAC key:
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
    /// use exemel::dom::Document;
    /// use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
    /// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
    /// use exemel::stream::adapters::StringEventReader;
    /// use hmac::Mac;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
    ///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
    /// let mut crypto = Crypto::default();
    /// let mut step = dsig::sign(&doc, options)?;
    /// let signature = loop {
    ///     step = match step {
    ///         SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
    ///             assert_eq!(request.algorithm(), HMAC_SHA1);
    ///             assert!(request.data().starts_with(b"<ds:SignedInfo"));
    ///             let value = mac(request.data()).finalize().into_bytes().to_vec();
    ///             request.provide(value)?
    ///         }
    ///         SignatureStep::Crypto(other) => crypto.answer(other)?,
    ///         SignatureStep::Complete(signature) => break signature,
    ///     };
    /// };
    /// assert_eq!(signature.signature_value().len(), 20);
    /// # Ok(())
    /// # }
    /// ```
    SignRequest, Vec<u8>, {
        /// Returns the URI of the signature algorithm.
        ///
        /// Make sure that your policy allows this algorithm before you answer.
        algorithm: String => &str,
        /// Returns the canonical `SignedInfo` bytes to sign.
        data: Vec<u8> => &[u8],
    }
}
