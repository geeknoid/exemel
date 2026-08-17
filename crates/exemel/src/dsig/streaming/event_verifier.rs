use alloc::vec::Vec;
use core::borrow::Borrow;

use super::{StreamVerification, session::Session};
use crate::dsig::SignatureStep;
use crate::model::XmlEvent;
use crate::{Error, Position, Result};

/// A session that verifies a stream of payload events against a separate, detached signature.
///
/// [`SignatureForStreaming::verify_events`](crate::dsig::SignatureForStreaming::verify_events)
/// creates the session after it authenticates `SignedInfo`.
/// If [`Self::signature_valid`] is `false`, supply no payload and call [`Self::finish`].
/// Otherwise, supply the complete event document and answer every cryptographic request.
/// No payload is authenticated until the final verification succeeds.
/// The [complete caller example](crate::dsig#complete-caller-example) shows the request handling.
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
/// let mut verifier = crypto.drive(compiled.verify_events(&memory)?)?;
/// assert!(verifier.signature_valid());
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let mut reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// while let Some(event) = reader.next_event() {
///     crypto.drive(verifier.push(&event?)?)?;
/// }
/// let verdict = crypto.drive(verifier.finish()?)?;
/// assert!(verdict.is_valid());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "finish verification before consuming any authenticated payload"]
pub struct EventVerifier<'a> {
    pub(super) session: Option<Session<'a>>,
    pub(super) signature_valid: bool,
}

impl<'a> EventVerifier<'a> {
    /// Returns `true` if your code authenticated the compiled `SignedInfo`.
    #[must_use]
    pub const fn signature_valid(&self) -> bool {
        self.signature_valid
    }

    /// Supplies one payload event.
    ///
    /// Metadata that is not authenticated cannot start transforms.
    ///
    /// # Errors
    ///
    /// Returns an error if the signature is not authenticated.
    /// It also returns an error for an invalid structure or namespace context, a duplicate ID, a
    /// resource limit, or a cancelled or completed session.
    pub fn push<'s>(&'s mut self, event: &'s XmlEvent<'_, '_>) -> Result<SignatureStep<'s, ()>> {
        self.session
            .as_mut()
            .ok_or_else(|| {
                Error::invalid_state(Position::START)
                    .with_context("cannot feed payload to an unauthenticated signature")
            })?
            .push_public(event)
    }

    /// Supplies a sequence of owned or borrowed payload events.
    ///
    /// The session keeps the events while you answer the cryptographic requests.
    /// Resolve the returned step before you supply more input.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::push`].
    /// After a failure, the session reads no more events from `events`.
    pub fn push_many<'s, 'e: 's, I, E>(&'s mut self, events: I) -> Result<SignatureStep<'s, ()>>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 's,
        E: Borrow<XmlEvent<'e, 'e>> + Send + 's,
    {
        self.session
            .as_mut()
            .ok_or_else(|| {
                Error::invalid_state(Position::START)
                    .with_context("cannot feed payload to an unauthenticated signature")
            })?
            .push_many_public(events)
    }

    /// Validates all references after the complete payload, and returns only the final coverage.
    ///
    /// A digest that does not match gives a verdict that is not valid, not an error.
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The session is not complete, or it is cancelled.
    /// - A reference target is missing.
    /// - A digest answer is too large.
    /// - Your code reports a failure.
    pub fn finish(self) -> Result<SignatureStep<'a, StreamVerification>> {
        let Some(session) = self.session else {
            return Ok(SignatureStep::Complete(StreamVerification {
                signature_valid: false,
                references_valid: false,
                references: Vec::new(),
            }));
        };
        session.finish()?.try_map(|finished| {
            Ok(SignatureStep::Complete(StreamVerification {
                signature_valid: true,
                references_valid: finished.matched,
                references: if finished.matched {
                    finished.coverage
                } else {
                    Vec::new()
                },
            }))
        })
    }
}
