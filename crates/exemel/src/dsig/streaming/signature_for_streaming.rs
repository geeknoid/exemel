use alloc::{boxed::Box, string::String, vec::Vec};
use bytesbuf::mem::Memory;
use core::num::NonZeroUsize;

use super::{EventVerifier, profile, session::Session};
use crate::Result;
use crate::dom::Navigator;
use crate::dsig::{CryptoRequest, SignatureStep, VerifyRequest};

/// A detached signature that is checked and ready to verify a payload event stream.
///
/// A detached signature is a `ds:Signature` element that is outside the content that it signs.
/// This type holds such a signature in a compiled form.
/// The verifier then needs no document tree for the payload.
/// The signature and its payload are separate inputs.
/// Use the type in three steps:
///
/// 1. Compile the signature with [`Self::compile`].
/// 2. Authenticate its `SignedInfo` with [`Self::verify_events`], [`Self::verify_reader`], or
///    `verify_bytes` (with the `std` feature).
/// 3. Supply the complete payload only after the authentication succeeds.
///
/// The [checked event profile](crate::dsig#checked-event-profile) lists the supported references
/// and limits.
/// The [complete caller example](crate::dsig#complete-caller-example) signs payloads, compiles their
/// detached signatures, and verifies them.
///
/// # Examples
///
/// `compile` accepts a plain detached signature.
/// It rejects a signature with `KeyInfo`, and a document that is not a `ds:Signature` element.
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
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, KeyInfo, SignReference};
/// use exemel::dsig::{SignatureForStreaming, SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let payload = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
///     .with_detached_signature();
/// let mut crypto = Crypto::default();
/// let plain = crypto.drive(dsig::sign(&payload, options.clone())?)?;
/// let mut key = KeyInfo::new();
/// key.push_key_name("example key");
/// let named = crypto.drive(dsig::sign(&payload, options.with_key_info(Some(key)))?)?;
///
/// let plain = Document::parse(StringEventReader::from_str(&plain.to_xml()))?;
/// let named = Document::parse(StringEventReader::from_str(&named.to_xml()))?;
/// assert!(SignatureForStreaming::compile(plain).is_ok());
/// assert!(SignatureForStreaming::compile(named).is_err());
/// assert!(SignatureForStreaming::compile(payload).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[must_use]
pub struct SignatureForStreaming {
    pub(super) references: Vec<profile::Reference>,
    pub(super) algorithm: String,
    pub(super) hmac_output_length: Option<u32>,
    pub(super) signed_info: Vec<u8>,
    pub(super) value: Vec<u8>,
}

impl SignatureForStreaming {
    /// Sets the largest number of bytes in one incremental digest update.
    ///
    /// The default is 65,536.
    pub fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        for reference in &mut self.references {
            reference.canonicalization = reference
                .canonicalization
                .clone()
                .with_output_chunk_size(size);
        }
        self
    }

    /// Compiles standalone `ds:Signature` metadata and rejects forms that streaming does not support.
    ///
    /// The method reads no payload and requests no cryptography.
    /// The [type example](SignatureForStreaming#examples) shows a signature that compiles and two
    /// inputs that do not.
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The metadata is malformed or too large.
    /// - The `doc` value holds something other than one `ds:Signature` element.
    /// - The signature uses a form that the [checked event profile](crate::dsig#checked-event-profile)
    ///   does not support.
    pub fn compile<N: Navigator>(doc: N) -> Result<Self> {
        let compiled = profile::metadata(&doc)?;
        drop(doc);
        Ok(compiled)
    }

    /// Requests the authentication of `SignedInfo`, and then returns an [`EventVerifier`].
    ///
    /// The first step is a [`CryptoRequest::Verify`] request.
    /// If you answer `true`, the verifier accepts payload events.
    /// If you answer `false`, the verifier rejects payload events and finishes with a verdict that is
    /// not valid.
    /// The verifier starts no digest in that case.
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
    /// use exemel::dsig::{CryptoRequest, SignatureStep};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let payload = "<order Id='o1'>12</order>";
    /// let doc = Document::parse(StringEventReader::from_str(payload))?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
    ///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
    ///     .with_detached_signature();
    /// let mut crypto = Crypto::default();
    /// let signature = crypto.drive(dsig::sign(&doc, options)?)?;
    /// let metadata = Document::parse(StringEventReader::from_str(&signature.to_xml()))?;
    /// let compiled = SignatureForStreaming::compile(metadata)?;
    /// let memory = GlobalPool::new();
    /// let SignatureStep::Crypto(CryptoRequest::Verify(request)) = compiled.verify_events(&memory)? else {
    ///     return Err("expected a verify request".into());
    /// };
    /// let mut verifier = crypto.drive(request.provide(false)?)?;
    /// assert!(!verifier.signature_valid());
    /// let mut reader = StringEventReader::from_str(payload);
    /// let event = reader.next_event().ok_or("no event")??;
    /// assert!(verifier.push(&event).is_err());
    /// let verdict = crypto.drive(verifier.finish()?)?;
    /// assert!(!verdict.is_valid() && verdict.references().is_empty());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The method itself returns no error.
    /// If you answer its request with `fail`, the next step returns your error, not a verdict that is
    /// not valid.
    pub fn verify_events<'a>(
        &self,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<SignatureStep<'a, EventVerifier<'a>>> {
        let references = self.references.clone();
        Ok(SignatureStep::Crypto(CryptoRequest::Verify(
            VerifyRequest::new(
                self.algorithm.clone(),
                self.signed_info.clone(),
                self.value.clone(),
                self.hmac_output_length,
                Box::new(move |valid| {
                    Ok(SignatureStep::Complete(EventVerifier {
                        session: valid.then(|| Session::new(references, memory)),
                        signature_valid: valid,
                    }))
                }),
            ),
        )))
    }
}
