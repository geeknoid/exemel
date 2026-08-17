use bytesbuf::mem::Memory;

use crate::dsig::crypto_handler::drive;
use crate::dsig::{
    CryptoHandler, Signature, SignatureForStreaming, SigningOptions, StreamVerification,
    sign_events,
};
use crate::model::{EventKind, XmlEvent};
use crate::stream::adapters::EventReader;
use crate::{Error, Position, Result};

impl SignatureForStreaming {
    /// Authenticates the signature, and then verifies a complete XML payload from `reader`.
    ///
    /// The method builds no payload tree.
    /// The reader must produce events with these properties:
    ///
    /// - Normalized, namespace-resolved XML with expanded entities.
    /// - Complete document start and end events.
    /// - No DTD and no error recovery.
    ///
    /// A generic reader does not show its parser settings, so configure the producer for these
    /// properties.
    /// For a stream reader, select [`DtdPolicy::Prohibit`](crate::stream::DtdPolicy::Prohibit)
    /// explicitly.
    ///
    /// The method authenticates the metadata before it reads an event or starts a payload digest.
    /// If the authentication fails, the method returns a verdict that is not valid and reads nothing
    /// from `reader`.
    /// Otherwise, the input must reach its end and finish successfully before the method returns coverage.
    /// Your code creates the reader and opens any files.
    ///
    /// `crypto` answers each request with `provide` or `fail`.
    /// After an error or a cancellation, your code must release its digest contexts.
    /// That rule includes a reader failure after a digest context starts.
    ///
    /// # Examples
    ///
    /// A changed payload gives a verdict that is not valid, not an error.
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
    /// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
    /// let changed = StringEventReader::from_str_with_options("<order Id='o1'>13</order>", &reader_options);
    /// let memory = GlobalPool::new();
    /// let verdict = compiled.verify_reader(changed, &mut |r| crypto.answer(r), &memory)?;
    /// assert!(verdict.signature_valid() && !verdict.references_valid());
    /// assert!(!verdict.is_valid() && verdict.references().is_empty());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The reader fails.
    /// - An event breaks the profile. A `Doctype` event also gives an error.
    /// - The input goes over a limit.
    /// - A reference target is missing.
    /// - Your code reports a failure.
    ///
    /// A signature or a digest that does not match gives a verdict that is not valid, not an error.
    pub fn verify_reader<'input>(
        &self,
        mut reader: impl EventReader<'input>,
        crypto: &mut CryptoHandler<'_>,
        memory: &(dyn Memory + Sync),
    ) -> Result<StreamVerification> {
        let mut verifier = drive(
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "verify_events unconditionally wraps its Verify request in Ok; verification failure is represented by its later result, not Err here.")]
            self.verify_events(memory)?,
            crypto,
        )?;
        if verifier.signature_valid() {
            while let Some(event) = reader.next_event() {
                let event = event?;
                check_event(&event)?;
                drive(verifier.push(&event)?, crypto)?;
            }
        }
        drive(verifier.finish()?, crypto)
    }
}

/// Signs a complete XML payload from `reader` with the restricted detached streaming profile.
///
/// The reader must produce events with these properties:
///
/// - Normalized, namespace-resolved XML with expanded entities.
/// - Complete document start and end events.
/// - No DTD and no error recovery.
///
/// A generic reader does not show its parser settings, so configure the producer for these
/// properties.
/// For a stream reader, select [`DtdPolicy::Prohibit`](crate::stream::DtdPolicy::Prohibit)
/// explicitly.
///
/// The function builds no payload tree, inserts no signature, and fetches no other resources.
/// The input must reach its end and finish successfully before the function returns a signature.
/// `crypto` answers the incremental digest requests and the signing request with `provide` or `fail`.
/// After an error or a cancellation, your code must release its digest contexts.
/// That rule includes a reader failure after a digest context starts.
///
/// # Examples
///
/// The options must select detached placement.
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
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::stream::{DtdPolicy, ReaderOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let payload = "<order Id='o1'>12</order>";
/// let reference = SignReference::new("#o1", DigestMethod::from_uri(SHA1));
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![reference]);
/// let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// assert!(dsig::sign_reader(reader, &options, &mut |r| crypto.answer(r), &memory).is_err());
///
/// let options = options.with_detached_signature();
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let signature = dsig::sign_reader(reader, &options, &mut |r| crypto.answer(r), &memory)?;
/// assert!(signature.to_xml().contains(r##"<ds:Reference URI="#o1">"##));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns an error in these cases:
///
/// - The reader fails.
/// - An event breaks the profile. A `Doctype` event also gives an error.
/// - The placement in the options is not detached.
/// - The input goes over a limit.
/// - Your code reports a failure.
pub fn sign_reader<'input>(
    mut reader: impl EventReader<'input>,
    options: &SigningOptions,
    crypto: &mut CryptoHandler<'_>,
    memory: &(dyn Memory + Sync),
) -> Result<Signature> {
    let mut signer = sign_events(options.clone(), memory)?;
    while let Some(event) = reader.next_event() {
        let event = event?;
        check_event(&event)?;
        drive(signer.push(&event)?, crypto)?;
    }
    drive(signer.finish()?, crypto)
}

fn check_event(event: &XmlEvent<'_, '_>) -> Result<()> {
    if matches!(event.kind(), EventKind::Doctype(_)) {
        return Err(Error::unsupported_feature(Position::START)
            .with_context("signature readers require DTD prohibition"));
    }
    Ok(())
}

#[cfg(test)]
mod campaign_reader_tests {
    use super::*;
    use crate::dsig::{
        CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
        SignatureStep,
    };
    use alloc::vec;

    fn fail_digest<'a, T: 'a>(request: CryptoRequest<'a, T>) -> Result<SignatureStep<'a, T>> {
        match request {
            CryptoRequest::Verify(request) => request.provide(true),
            CryptoRequest::DigestStart(request) => request.fail(
                crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("injected digest admission failure"),
            ),
            _ => unreachable!("the fixture fails at the first digest admission"),
        }
    }

    #[test]
    fn reader_verification_returns_crypto_continuation_failures_without_unwinding() {
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![SignReference::new("", DigestMethod::Sha256)])
        .with_detached_signature();
        let digests = vec![vec![1]];
        let info = crate::dsig::sign::build_signed_info(&options, &digests).expect("SignedInfo");
        let signature = crate::dsig::sign::signature_from_parts(options, digests, info, vec![1])
            .expect("signature");
        let metadata =
            crate::dom::Document::parse_str_internal(signature.to_xml()).expect("metadata");
        let compiled =
            super::super::SignatureForStreaming::compile(metadata).expect("streaming profile");
        let memory = bytesbuf::mem::GlobalPool::new();
        let result = compiled.verify_reader(
            crate::stream::adapters::StringEventReader::from_str("<r/>"),
            &mut |request| fail_digest(request),
            &memory,
        );
        assert_eq!(
            result.expect_err("host failure is returned").context(),
            Some("injected digest admission failure")
        );
    }

    #[test]
    fn check_event_rejects_doctype_and_accepts_other_events() {
        let doctype = XmlEvent::new(EventKind::Doctype(crate::model::DoctypeInfo {
            name: crate::model::XmlText::from("r"),
            public_id: None,
            system_id: None,
        }));
        assert_eq!(
            check_event(&doctype)
                .expect_err("doctype must be rejected")
                .context(),
            Some("signature readers require DTD prohibition")
        );
        let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
        check_event(&start).expect("non-doctype event must be accepted");
    }
}
