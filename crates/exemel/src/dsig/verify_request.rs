use crate::dsig::crypto_request::request;
use alloc::{string::String, vec::Vec};

request! {
    /// A request to check the signature value over the canonical `SignedInfo` bytes.
    ///
    /// The verification functions send this request first, before they resolve references or run
    /// transforms.
    /// Select a trusted key for the algorithm and check the signature in constant time.
    /// Answer with [`provide`](Self::provide):
    ///
    /// - `true`: The signature matches. Verification continues with the references.
    /// - `false`: The signature does not match. Verification returns an invalid verdict.
    /// - An error from `fail`: Something prevented the check, for example a missing key service.
    ///
    /// A mismatch is a verdict, not an error.
    /// Do not answer a mismatch with [`fail`](Self::fail).
    ///
    /// # Examples
    ///
    /// Answer `false` to report a signature that does not match:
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
    /// use exemel::dom::{Document, ElementHandle};
    /// use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
    /// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
    /// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
    /// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
    ///     .with_references(vec![reference]);
    /// let mut crypto = Crypto::default();
    /// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
    /// let SignatureStep::Crypto(CryptoRequest::Verify(request)) = dsig::verify(doc.resolve(signature)?)? else {
    ///     return Err("expected a verify request".into());
    /// };
    /// assert_eq!(request.algorithm(), HMAC_SHA1);
    /// assert_eq!(request.hmac_output_length(), None);
    /// let verdict = crypto.drive(request.provide(false)?)?;
    /// assert!(!verdict.is_valid());
    /// assert!(verdict.references().is_empty());
    /// # Ok(())
    /// # }
    /// ```
    VerifyRequest, bool, {
        /// Returns the URI of the signature algorithm.
        ///
        /// Make sure that your policy allows this algorithm before you answer.
        algorithm: String => &str,
        /// Returns the canonical `SignedInfo` bytes that the signature covers.
        data: Vec<u8> => &[u8],
        /// Returns the decoded `SignatureValue` bytes to check.
        signature: Vec<u8> => &[u8],
        /// Returns the truncated HMAC length in bits from `ds:HMACOutputLength`.
        ///
        /// Returns `None` when the signature uses the full HMAC output length.
        /// HMAC is a message authentication code (MAC) made with a hash function and a shared key.
        /// A truncated HMAC keeps only the leftmost bits of the output.
        /// If this method returns `Some(bits)`, compare only the leftmost `bits` of the computed
        /// HMAC with [`Self::signature`], in constant time.
        /// If it returns `None`, compare the full output.
        /// If your provider does not support truncation, stop the operation with [`Self::fail`].
        ///
        /// Exemel returns `Some` only for an HMAC method, and it checks these rules first:
        ///
        /// - The value is a multiple of 8.
        /// - The value is less than the full HMAC length.
        /// - The value is at least half the full length, and at least 80 bits.
        /// - The signature length in bits, `signature().len() * 8`, equals the value.
        hmac_output_length: Option<u32> => Option<u32>,
    }
}
