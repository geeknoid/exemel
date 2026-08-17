use alloc::string::String;
use alloc::vec;
use core::slice;

use alloc::vec::Vec;

use super::{DerEncodedKeyValue, KeyInfoReference, KeyValue, RetrievalMethod, X509Data};

/// One typed child of a `ds:KeyInfo` element.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{KeyInfo, KeyInfoItem};
///
/// let mut key_info = KeyInfo::new();
/// key_info.push_key_name("signing-key-2024");
/// for item in key_info.iter() {
///     if let KeyInfoItem::KeyName(name) = item {
///         assert_eq!(name, "signing-key-2024");
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyInfoItem {
    /// A `ds:KeyName`: a name that the application uses for the key (section 4.4.1).
    KeyName(String),
    /// A `ds:KeyValue`: a public key in the signature (section 4.4.2).
    KeyValue(KeyValue),
    /// A `ds:RetrievalMethod`: a pointer to key information in a different location (section 4.4.3).
    RetrievalMethod(RetrievalMethod),
    /// A `ds:X509Data`: X.509 certificates and identifiers (section 4.4.4).
    X509Data(X509Data),
    /// A `dsig11:DEREncodedKeyValue`.
    DerEncodedKeyValue(DerEncodedKeyValue),
    /// A `dsig11:KeyInfoReference`.
    KeyInfoReference(KeyInfoReference),
}

/// The key information that a signature offers to its verifier.
///
/// The library reads `KeyInfo`, but it does not interpret it.
/// Your code selects the trusted keys when it answers a [`CryptoRequest`](crate::dsig::CryptoRequest).
/// The requests do not select keys from `KeyInfo`.
/// Your code must already hold the trusted keys.
/// Key trust depends on a trust store, certificate path validation, revocation state, and the
/// algorithm policy of your application.
/// If you select a key from the document, the document selects its own verification key.
/// That does not establish trust.
///
/// Build these values to include key information in a signature.
/// Construction does not examine key strength or certificate trust.
/// Iteration by reference and by value keeps the order of the entries.
/// Verification returns an error if the signature contains a malformed `KeyInfo` element.
///
/// The library never fetches the `URI` of a [`RetrievalMethod`].
/// A fetch gives the document under verification control of an outbound request.
///
/// The library skips children that it does not model: `PGPData`, `SPKIData`, `MgmtData`, and
/// extension elements.
/// Section 4.4 of the XML Signature specification tells applications to skip children that they do
/// not understand.
///
/// # Examples
///
/// The signature contains the key name, but the name does not make the key trusted.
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
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, KeyInfo, KeyInfoItem};
/// use exemel::dsig::{SignReference, SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut key_info = KeyInfo::new();
/// key_info.push_key_name("trusted-key-1");
/// assert!(matches!(key_info.items(), [KeyInfoItem::KeyName(name)] if name == "trusted-key-1"));
///
/// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
///     .with_detached_signature()
///     .with_key_info(Some(key_info.clone()));
/// let signature = Crypto::default().drive(dsig::sign(&doc, options)?)?;
/// assert_eq!(signature.key_info(), Some(&key_info));
/// assert!(signature.to_xml().contains("<ds:KeyName>trusted-key-1</ds:KeyName>"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct KeyInfo {
    /// The recognized `KeyInfo` child values in document order.
    items: Vec<KeyInfoItem>,
}

impl KeyInfo {
    /// Creates an empty `KeyInfo`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the recognized entries, in document order.
    #[must_use]
    pub fn items(&self) -> &[KeyInfoItem] {
        &self.items
    }

    /// Returns an iterator over the recognized entries, in document order.
    pub fn iter(&self) -> slice::Iter<'_, KeyInfoItem> {
        self.items.iter()
    }

    /// Returns a mutable iterator over the recognized entries in document order.
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, KeyInfoItem> {
        self.items.iter_mut()
    }

    /// Returns `true` if this `KeyInfo` has no recognized entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Adds a `KeyName` entry at the end.
    pub fn push_key_name(&mut self, name: impl Into<String>) {
        self.items.push(KeyInfoItem::KeyName(name.into()));
    }

    /// Adds a `KeyValue` entry at the end.
    pub fn push_key_value(&mut self, value: KeyValue) {
        self.items.push(KeyInfoItem::KeyValue(value));
    }

    /// Adds a `RetrievalMethod` entry at the end.
    pub fn push_retrieval_method(&mut self, value: RetrievalMethod) {
        self.items.push(KeyInfoItem::RetrievalMethod(value));
    }

    /// Adds an `X509Data` entry at the end.
    pub fn push_x509_data(&mut self, value: X509Data) {
        self.items.push(KeyInfoItem::X509Data(value));
    }

    /// Adds a `DEREncodedKeyValue` entry at the end.
    pub fn push_der_encoded_key_value(&mut self, value: DerEncodedKeyValue) {
        self.items.push(KeyInfoItem::DerEncodedKeyValue(value));
    }

    /// Adds a `KeyInfoReference` entry at the end.
    pub fn push_key_info_reference(&mut self, value: KeyInfoReference) {
        self.items.push(KeyInfoItem::KeyInfoReference(value));
    }
}

impl AsRef<[KeyInfoItem]> for KeyInfo {
    fn as_ref(&self) -> &[KeyInfoItem] {
        self.items()
    }
}

impl FromIterator<KeyInfoItem> for KeyInfo {
    fn from_iter<T: IntoIterator<Item = KeyInfoItem>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

impl Extend<KeyInfoItem> for KeyInfo {
    fn extend<T: IntoIterator<Item = KeyInfoItem>>(&mut self, iter: T) {
        self.items.extend(iter);
    }
}

impl<'a> IntoIterator for &'a KeyInfo {
    type Item = &'a KeyInfoItem;
    type IntoIter = slice::Iter<'a, KeyInfoItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut KeyInfo {
    type Item = &'a mut KeyInfoItem;
    type IntoIter = slice::IterMut<'a, KeyInfoItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for KeyInfo {
    type Item = KeyInfoItem;
    type IntoIter = vec::IntoIter<KeyInfoItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}
