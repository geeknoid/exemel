use alloc::boxed::Box;
use bytesbuf::mem::Memory;
use core::borrow::Borrow;

use super::{profile, session::Session};
use crate::dsig::model::err;
use crate::dsig::sign::{build_signed_info, signature_from_parts};
use crate::dsig::{CryptoRequest, SignRequest, Signature, SignatureStep, SigningOptions};
use crate::model::XmlEvent;
use crate::{Error, Position, Result};

/// A session that signs a stream of XML events and returns a separate, detached signature.
///
/// [`sign_events`](crate::dsig::sign_events) creates the session.
/// Push each event of the complete document, and answer each cryptographic request before you push
/// again.
/// A pending push borrows its event and its interner.
/// After the `EndDocument` event, call [`Self::finish`] and answer its requests to get the signature.
/// The [complete caller example](crate::dsig#complete-caller-example) shows the request handling.
///
/// # Examples
///
/// The event signer gives the same signature as the navigator signer.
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
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::stream::{DtdPolicy, ReaderOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let payload = "<order Id='o1'>12</order>";
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
///     .with_detached_signature();
/// let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let mut reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let mut signer = dsig::sign_events(options.clone(), &memory)?;
/// while let Some(event) = reader.next_event() {
///     crypto.drive(signer.push(&event?)?)?;
/// }
/// let signature = crypto.drive(signer.finish()?)?;
///
/// let doc = Document::parse(StringEventReader::from_str(payload))?;
/// assert_eq!(signature.to_xml(), crypto.drive(dsig::sign(&doc, options)?)?.to_xml());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "feed the complete document and finish the signing session"]
pub struct EventSigner<'a> {
    pub(super) session: Session<'a>,
    pub(super) options: SigningOptions,
}

/// Starts an [`EventSigner`] session after it checks the options against the detached signing profile.
///
/// The function checks the options before it accepts payload events.
/// The [`EventSigner`] example shows a complete session.
///
/// # Examples
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
///
/// let sha1 = DigestMethod::from_uri("http://www.w3.org/2000/09/xmldsig#sha1");
/// let hmac = SignatureMethod::from_uri("http://www.w3.org/2000/09/xmldsig#hmac-sha1");
/// let local = SignReference::new("#o1", sha1.clone());
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, hmac);
/// let memory = GlobalPool::new();
///
/// let attached = options.clone().with_references(vec![local.clone()]);
/// assert!(dsig::sign_events(attached.clone(), &memory).is_err());
/// assert!(dsig::sign_events(attached.with_detached_signature(), &memory).is_ok());
///
/// let external = SignReference::new("https://example.com/order.xml", sha1);
/// let enveloped = local.with_enveloped(true);
/// for reference in [external, enveloped] {
///     let options = options.clone().with_references(vec![reference]).with_detached_signature();
///     assert!(dsig::sign_events(options, &memory).is_err());
/// }
/// ```
///
/// # Errors
///
/// Returns an error in these cases:
///
/// - The options have no algorithm or no reference.
/// - The placement is not detached, or a transform or a URI is not supported.
/// - The metadata goes over the limits of the checked event profile.
pub fn sign_events(
    options: SigningOptions,
    memory: &(dyn Memory + Sync),
) -> Result<EventSigner<'_>> {
    let references = profile::signing(&options)?;
    Ok(EventSigner {
        session: Session::new(references, memory),
        options,
    })
}

impl<'a> EventSigner<'a> {
    /// Starts signing normalized events after checking the detached signing profile.
    ///
    /// # Errors
    ///
    /// Returns an error for unsupported signing options or metadata limits.
    pub fn new(options: SigningOptions, memory: &'a (dyn Memory + Sync)) -> Result<Self> {
        sign_events(options, memory)
    }

    /// Supplies one normalized XML event.
    ///
    /// Answer every cryptographic request of the returned step before you push again.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid structure or namespace context, a duplicate ID, or a resource limit.
    /// It also returns an error for input after a cancellation, a failure, or completion.
    pub fn push<'s>(&'s mut self, event: &'s XmlEvent<'_, '_>) -> Result<SignatureStep<'s, ()>> {
        self.session.push_public(event)
    }

    /// Supplies a sequence of owned or borrowed events.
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
        self.session.push_many_public(events)
    }

    /// Ends the session after `EndDocument`, and then requests the final digests and the signature.
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The session is not complete, or it is cancelled.
    /// - A reference target is missing.
    /// - A cryptographic answer is too large.
    /// - Your code reports a failure.
    pub fn finish(self) -> Result<SignatureStep<'a, Signature>> {
        let options = self.options;
        self.session.finish()?.try_map(move |finished| {
            let signed_info =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Construction validated the detached profile and both required methods in these privately owned options.")]
            build_signed_info(&options, &finished.digests)?;
            if signed_info.len() > profile::MAX_METADATA {
                return Err(Error::resource_limit(Position::START)
                    .with_context("streaming SignedInfo metadata limit exceeded"));
            }
            let algorithm =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Construction and the preceding successful SignedInfo build checked these same immutable required methods.")]
            options.signed_info_methods()?.1.as_str().into();
            Ok(SignatureStep::Crypto(CryptoRequest::Sign(
                SignRequest::new(
                    algorithm,
                    signed_info.as_bytes().to_vec(),
                    Box::new(move |value| {
                        if value.is_empty() || value.len() > profile::MAX_METADATA {
                            return Err(err("invalid or oversized signature response"));
                        }
                        signature_from_parts(options, finished.digests, signed_info, value)
                            .map(SignatureStep::Complete)
                    }),
                ),
            )))
        })
    }
}
