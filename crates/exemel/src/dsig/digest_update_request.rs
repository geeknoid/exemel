use crate::dsig::crypto_request::request;
use alloc::vec::Vec;

request! {
    /// A request to add the next piece of data to a digest context.
    ///
    /// Add [`data`](Self::data) to the context that [`id`](Self::id) identifies, then answer with
    /// [`provide`](Self::provide) and `()`.
    /// The requests come in data order.
    /// Each piece contains at most the output chunk size of the operation, 65,536 bytes by default.
    /// Set a different size with
    /// [`SigningOptions::with_output_chunk_size`](crate::dsig::SigningOptions::with_output_chunk_size)
    /// or
    /// [`VerificationOptions::with_output_chunk_size`](crate::dsig::VerificationOptions::with_output_chunk_size).
    ///
    /// # Examples
    ///
    /// With a chunk size of 8 bytes, the canonical element comes in several small pieces:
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
    /// use core::num::NonZeroUsize;
    /// use exemel::dom::Document;
    /// use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
    /// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
    ///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
    ///     .with_output_chunk_size(NonZeroUsize::new(8).ok_or("zero")?);
    /// let memory = GlobalPool::new();
    /// let (mut crypto, mut pieces) = (Crypto::default(), Vec::new());
    /// let mut step = dsig::sign_incremental(&doc, options, &memory)?;
    /// loop {
    ///     step = match step {
    ///         SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
    ///             pieces.push(String::from_utf8(request.data().to_vec())?);
    ///             crypto.answer(CryptoRequest::DigestUpdate(request))?
    ///         }
    ///         SignatureStep::Crypto(other) => crypto.answer(other)?,
    ///         SignatureStep::Complete(_) => break,
    ///     };
    /// }
    /// assert!(pieces.len() > 1);
    /// assert!(pieces.iter().all(|piece| piece.len() <= 8));
    /// assert_eq!(pieces.concat(), "<order Id=\"o1\">12</order>");
    /// # Ok(())
    /// # }
    /// ```
    DigestUpdateRequest, (), {
        /// Returns the ID of the context to update.
        id: usize => usize,
        /// Returns the next bytes to hash.
        data: Vec<u8> => &[u8],
    }
}
