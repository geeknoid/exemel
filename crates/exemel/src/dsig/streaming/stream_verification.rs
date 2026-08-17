use alloc::vec::Vec;

use super::StreamReference;

/// The final verdict for a payload that a streaming verifier checked.
///
/// A signature that is not valid exposes no coverage.
/// Each reference range identifies events, not byte offsets or document node handles.
///
/// # Examples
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
/// let payload = "<doc><a Id='a'>1</a><b Id='b'>2</b></doc>";
/// let doc = Document::parse(StringEventReader::from_str(payload))?;
/// let sha1 = DigestMethod::from_uri(SHA1);
/// let both = vec![SignReference::new("#a", sha1.clone()), SignReference::new("#b", sha1)];
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(both)
///     .with_detached_signature();
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign(&doc, options)?)?;
/// let metadata = Document::parse(StringEventReader::from_str(&signature.to_xml()))?;
/// let compiled = SignatureForStreaming::compile(metadata)?;
///
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let verdict = compiled.verify_reader(reader, &mut |r| crypto.answer(r), &GlobalPool::new())?;
/// assert!(verdict.is_valid() && verdict.signature_valid() && verdict.references_valid());
/// let uris: Vec<&str> = verdict.references().iter().map(|r| r.uri()).collect();
/// assert_eq!(uris, ["#a", "#b"]);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct StreamVerification {
    pub(super) signature_valid: bool,
    pub(super) references_valid: bool,
    pub(super) references: Vec<StreamReference>,
}

impl StreamVerification {
    /// Returns `true` if the authentication and all reference digests succeeded.
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.signature_valid && self.references_valid
    }
    /// Returns `true` if `SignedInfo` authenticated.
    #[must_use]
    pub const fn signature_valid(&self) -> bool {
        self.signature_valid
    }
    /// Returns `true` if all payload references matched.
    #[must_use]
    pub const fn references_valid(&self) -> bool {
        self.references_valid
    }
    /// Returns the validated reference selections, or an empty slice for a result that is not valid.
    ///
    /// Comments that the selection excludes, and document events that are not canonical, are not
    /// authenticated.
    #[must_use]
    pub fn references(&self) -> &[StreamReference] {
        &self.references
    }
}
