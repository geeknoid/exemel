use crate::dsig::crypto_request::request;
use alloc::string::String;

request! {
    /// A request to create a digest context for an incremental digest.
    ///
    /// An incremental digest hashes the content of one reference in several pieces.
    /// A digest context is your hash state for that reference.
    /// The incremental functions, such as [`sign_incremental`](crate::dsig::sign_incremental), send
    /// this request, then [`DigestUpdateRequest`](crate::dsig::DigestUpdateRequest) for each piece,
    /// then [`DigestFinishRequest`](crate::dsig::DigestFinishRequest).
    ///
    /// Create a context for the algorithm, store it under [`id`](Self::id), and answer with
    /// [`provide`](Self::provide) and `()`.
    /// The ID is unique only in this operation.
    /// Your code owns the context and must release it if the operation fails or stops early.
    ///
    /// # Examples
    ///
    /// Each reference gets its own context:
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
    /// use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
    /// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = Document::parse(StringEventReader::from_str("<order><a Id='a'/><b Id='b'/></order>"))?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method).with_references(vec![
    ///     SignReference::new("#a", DigestMethod::from_uri(SHA1)),
    ///     SignReference::new("#b", DigestMethod::from_uri(SHA1)),
    /// ]);
    /// let memory = GlobalPool::new();
    /// let (mut crypto, mut ids) = (Crypto::default(), Vec::new());
    /// let mut step = dsig::sign_incremental(&doc, options, &memory)?;
    /// let signature = loop {
    ///     step = match step {
    ///         SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
    ///             ids.push((request.id(), request.algorithm().to_owned()));
    ///             crypto.answer(CryptoRequest::DigestStart(request))?
    ///         }
    ///         SignatureStep::Crypto(other) => crypto.answer(other)?,
    ///         SignatureStep::Complete(signature) => break signature,
    ///     };
    /// };
    /// assert_eq!(ids, [(0, SHA1.to_owned()), (1, SHA1.to_owned())]);
    /// assert_eq!(signature.references().len(), 2);
    /// # Ok(())
    /// # }
    /// ```
    DigestStartRequest, (), {
        /// Returns the URI of the digest algorithm.
        ///
        /// Make sure that your policy allows this algorithm before you answer.
        algorithm: String => &str,
        /// Returns the ID of the new context. It is unique only in this operation.
        id: usize => usize,
    }
}
