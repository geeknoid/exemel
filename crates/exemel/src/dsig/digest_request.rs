use crate::dsig::crypto_request::{Continuation, Resume, request};
use alloc::{boxed::Box, vec::Vec};
use compact_str::CompactString;

request! {
    /// A request to hash a complete byte sequence with a digest algorithm.
    ///
    /// [`sign`](fn@crate::dsig::sign) and the `verify` functions send this request once for each
    /// reference.
    /// The data is the content of the reference after its transforms, usually canonical XML.
    /// Answer with [`provide`](Self::provide) and the digest bytes.
    /// If your policy does not allow the algorithm, answer with [`fail`](Self::fail).
    ///
    /// Verification rejects an empty digest as an invalid answer, even when the `DigestValue` in the
    /// signature is empty.
    ///
    /// # Examples
    ///
    /// The data for a `#id` reference is the canonical form of the element with that ID:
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
    /// use sha1::{Digest, Sha1};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let doc = Document::parse(StringEventReader::from_str("<order><item Id='i1'>pen</item></order>"))?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
    ///     .with_references(vec![SignReference::new("#i1", DigestMethod::from_uri(SHA1))]);
    /// let SignatureStep::Crypto(CryptoRequest::Digest(request)) = dsig::sign(&doc, options)? else {
    ///     return Err("expected a digest request".into());
    /// };
    /// assert_eq!(request.algorithm(), SHA1);
    /// assert_eq!(request.data(), b"<item Id=\"i1\">pen</item>");
    /// let digest = Sha1::digest(request.data()).to_vec();
    /// let next = request.provide(digest)?;
    /// assert!(matches!(next, SignatureStep::Crypto(CryptoRequest::Sign(_))));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// You can answer a request only once. A second answer does not compile:
    ///
    /// ```compile_fail
    /// use exemel::dsig::DigestRequest;
    /// fn answer_twice(request: DigestRequest<'_, ()>) {
    ///     let first = request.provide(vec![1]);
    ///     let second = request.provide(vec![2]);
    /// }
    /// ```
    DigestRequest, Vec<u8>, {
        /// Returns the URI of the digest algorithm.
        ///
        /// Make sure that your policy allows this algorithm before you answer.
        algorithm: CompactString => &str,
        /// Returns the complete bytes to hash.
        data: Vec<u8> => &[u8],
    }
}

impl<'a, T> DigestRequest<'a, T> {
    /// Creates a request whose continuation keeps its allocation for the next request.
    pub(crate) fn resuming(
        algorithm: CompactString,
        data: Vec<u8>,
        continuation: Box<dyn Resume<'a, Vec<u8>, T> + 'a>,
    ) -> Self {
        Self {
            algorithm,
            data,
            continuation: Continuation::Resume(continuation),
            failure: None,
        }
    }
}
