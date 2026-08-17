use crate::Result;
use crate::dsig::CryptoRequest;

/// The next step of a signing or verification operation: a request for your code, or the result.
///
/// Answer each [`Crypto`](Self::Crypto) request once, and continue with the step that the answer
/// returns.
/// Errors come back as `Err`, separate from the steps.
/// If you drop a step before the end, the operation stops and releases its borrow of the document.
///
/// [`Complete`](Self::Complete) means that the operation ended without an error.
/// For verification, it does not mean that the signature is valid.
/// Look at [`Verification::is_valid`](crate::dsig::Verification::is_valid) before you use a
/// verification result.
///
/// # Examples
///
/// A changed document still gives a complete step, but the verdict is not valid:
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
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<order total='12'/>"))?;
/// let order = doc.document_element_handle().ok_or("no root")?;
/// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference]);
/// let mut crypto = Crypto::default();
/// crypto.drive(dsig::sign_and_insert(&mut doc, order.as_node(), options)?)?;
///
/// let pending = dsig::verify_first(&doc)?;
/// assert!(matches!(pending, SignatureStep::Crypto(_)));
/// drop(pending);
/// doc.edit_element(order)?.set_attribute("total", "99")?;
///
/// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
/// assert!(verdict.signature_valid());
/// assert!(!verdict.references_valid() && !verdict.is_valid());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "answer the crypto request or consume the completed value"]
pub enum SignatureStep<'a, T> {
    /// A request that your code must answer.
    Crypto(CryptoRequest<'a, T>),
    /// The operation ended without an error and returned its result.
    Complete(T),
}

impl<'a, T: 'a> SignatureStep<'a, T> {
    pub(crate) fn try_map<U: 'a>(
        self,
        map: impl FnOnce(T) -> Result<SignatureStep<'a, U>> + Send + 'a,
    ) -> Result<SignatureStep<'a, U>> {
        match self {
            Self::Complete(value) => map(value),
            Self::Crypto(request) => Ok(SignatureStep::Crypto(request.map(map))),
        }
    }
}
