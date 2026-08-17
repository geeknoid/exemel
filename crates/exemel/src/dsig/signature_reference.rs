use crate::dsig::{CanonicalizationMethod, DigestMethod, SignReference};
use alloc::vec::Vec;

/// A signed reference: the reference configuration and the digest that your code supplied.
///
/// [`Signature::references`](crate::dsig::Signature::references) returns these values in
/// `SignedInfo` order.
/// You cannot change them.
///
/// # Examples
///
/// The digest value is the hash of the canonical referenced content:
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
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use sha1::{Digest, Sha1};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
/// let signature = Crypto::default().drive(dsig::sign(&doc, options)?)?;
/// let reference = signature.references().first().ok_or("no reference")?;
/// assert_eq!(reference.uri(), "#o1");
/// assert!(!reference.enveloped());
/// assert_eq!(reference.canonicalization_method(), CanonicalizationMethod::C14n10);
/// assert_eq!(reference.digest_method().as_str(), SHA1);
/// let expected = Sha1::digest(b"<order Id=\"o1\">12</order>");
/// assert_eq!(reference.digest_value(), expected.as_slice());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SignatureReference {
    reference: SignReference,
    digest_value: Vec<u8>,
}

impl SignatureReference {
    pub(crate) fn new(reference: SignReference, digest_value: Vec<u8>) -> Self {
        Self {
            reference,
            digest_value,
        }
    }

    /// Returns the same-document URI of the reference.
    #[must_use]
    pub fn uri(&self) -> &str {
        self.reference.uri()
    }

    /// Returns `true` if the reference excludes the signature with the enveloped-signature transform.
    #[must_use]
    pub const fn enveloped(&self) -> bool {
        self.reference.enveloped()
    }

    /// Returns the canonicalization method for the referenced content.
    #[must_use]
    pub const fn canonicalization_method(&self) -> CanonicalizationMethod {
        self.reference.canonicalization_method()
    }

    /// Returns the digest algorithm of the reference.
    #[must_use]
    pub const fn digest_method(&self) -> &DigestMethod {
        self.reference.digest_method()
    }

    /// Returns the digest bytes that your code supplied.
    #[must_use]
    pub fn digest_value(&self) -> &[u8] {
        &self.digest_value
    }
}
