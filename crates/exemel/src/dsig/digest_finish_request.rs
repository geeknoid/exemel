use crate::dsig::crypto_request::request;
use alloc::vec::Vec;

request! {
    /// A request to finish a digest context and return its digest.
    ///
    /// Finish the context that [`id`](Self::id) identifies, release it, and answer with
    /// [`provide`](Self::provide) and the digest bytes.
    /// After this answer, the operation does not use the ID for this context again.
    /// Verification rejects an empty digest as an invalid answer.
    ///
    /// # Examples
    ///
    /// An empty digest stops verification with an error:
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
    /// let memory = GlobalPool::new();
    /// let mut step = dsig::verify_incremental(doc.resolve(signature)?, &memory)?;
    /// let result = loop {
    ///     step = match step {
    ///         SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => break request.provide(Vec::new()),
    ///         SignatureStep::Crypto(other) => crypto.answer(other)?,
    ///         SignatureStep::Complete(_) => return Err("expected a finish request".into()),
    ///     };
    /// };
    /// assert!(result.is_err());
    /// # Ok(())
    /// # }
    /// ```
    DigestFinishRequest, Vec<u8>, {
        /// Returns the ID of the context to finish.
        id: usize => usize,
    }
}
