use crate::dsig::{CanonicalizationMethod, KeyInfo, SignatureMethod, SignatureReference};
use alloc::{string::String, vec::Vec};
use core::fmt;

/// A completed signature: the signed values and the `ds:Signature` XML, separate from the source.
///
/// The signing functions return this value.
/// It does not borrow the source document, and you cannot change it.
/// [`to_xml`](Self::to_xml), [`write_xml`](Self::write_xml), and [`Display`](core::fmt::Display)
/// write the same XML.
/// They write `SignedInfo` exactly as it was signed.
///
/// Insert the XML only at the placement that you declared.
/// A change to the inherited namespaces or `xml:*` context can change the inclusive canonical form.
/// Then the signature does not verify.
/// To keep the document unchanged if signing fails, use
/// [`sign_and_insert`](crate::dsig::sign_and_insert).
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
/// use exemel::dom::Document;
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method.clone())
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
/// let signature = Crypto::default().drive(dsig::sign(&doc, options)?)?;
/// assert_eq!(signature.canonicalization_method(), CanonicalizationMethod::Exclusive);
/// assert_eq!(signature.signature_method(), &method);
/// assert_eq!(signature.key_info(), None);
///
/// let mut written = String::new();
/// signature.write_xml(&mut written)?;
/// assert_eq!(written, signature.to_xml());
/// assert_eq!(written, signature.to_string());
/// assert!(written.contains("<ds:Reference URI=\"#o1\">"));
/// # Ok(())
/// # }
/// ```
///
/// You cannot change the completed signature bytes. This code does not compile:
///
/// ```compile_fail
/// use exemel::dsig::Signature;
/// fn alter(signature: &mut Signature) {
///     signature.signature_value().push(0);
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    canonicalization_method: CanonicalizationMethod,
    method: SignatureMethod,
    references: Vec<SignatureReference>,
    value: Vec<u8>,
    key_info: Option<KeyInfo>,
    xml: String,
}

impl Signature {
    pub(crate) fn new(
        canonicalization_method: CanonicalizationMethod,
        signature_method: SignatureMethod,
        references: Vec<SignatureReference>,
        signature_value: Vec<u8>,
        key_info: Option<KeyInfo>,
        xml: String,
    ) -> Self {
        Self {
            canonicalization_method,
            method: signature_method,
            references,
            value: signature_value,
            key_info,
            xml,
        }
    }

    /// Returns the canonicalization method of `SignedInfo`.
    #[must_use]
    pub const fn canonicalization_method(&self) -> CanonicalizationMethod {
        self.canonicalization_method
    }

    /// Returns the signature method that the options selected.
    #[must_use]
    pub const fn signature_method(&self) -> &SignatureMethod {
        &self.method
    }

    /// Returns the signed references and their digests, in `SignedInfo` order.
    #[must_use]
    pub fn references(&self) -> &[SignatureReference] {
        &self.references
    }

    /// Returns the signature bytes that your code supplied.
    #[must_use]
    pub fn signature_value(&self) -> &[u8] {
        &self.value
    }

    /// Returns the `KeyInfo` from the options, if any.
    ///
    /// `KeyInfo` only describes a key. It is not a reason to trust that key.
    #[must_use]
    pub const fn key_info(&self) -> Option<&KeyInfo> {
        self.key_info.as_ref()
    }

    /// Returns the complete `ds:Signature` XML.
    #[must_use]
    pub fn to_xml(&self) -> String {
        self.xml.clone()
    }

    /// Writes the complete `ds:Signature` XML to a string destination.
    ///
    /// # Errors
    ///
    /// Returns the error of the destination.
    pub fn write_xml(&self, destination: &mut (impl fmt::Write + ?Sized)) -> fmt::Result {
        destination.write_str(&self.xml)
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.xml)
    }
}
