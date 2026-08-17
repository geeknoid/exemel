use super::byte_input::ByteInput;
use super::{EventVerifier, SignatureForStreaming, StreamVerification};
use crate::Result;
use crate::dsig::SignatureStep;
use crate::stream::ReaderOptions;
use bytesbuf::mem::Memory;

/// A session that verifies encoded XML that your code supplies in chunks against a detached signature.
///
/// [`SignatureForStreaming::verify_bytes`](crate::dsig::SignatureForStreaming::verify_bytes)
/// creates the session after it authenticates the standalone signature metadata.
/// The session accepts chunks of any size, builds no payload tree, and does no I/O.
/// Answer the cryptographic requests of each push through `Complete(())` before you push again.
/// An owned input moves into the operation.
/// A borrowed input stays borrowed until the operation ends.
/// If you drop a pending request, the session is cancelled.
/// A cryptographic, parser, or processing failure ends the session, and later calls return the
/// failure again.
///
/// At the actual end of the input, call [`Self::finish`] and answer its remaining requests.
/// The session releases no coverage before it completes successfully.
/// The coverage uses the positions of parsed events, not byte offsets.
/// It does not include events that are not canonical.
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
/// # #[cfg(feature = "std")]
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
/// let mut verifier = crypto.drive(compiled.verify_bytes(&memory)?)?;
/// assert!(verifier.signature_valid());
/// for chunk in payload.as_bytes().chunks(5) {
///     crypto.drive(verifier.push(chunk)?)?;
/// }
/// let verdict = crypto.drive(verifier.finish()?)?;
/// assert!(verdict.is_valid());
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// ```
#[derive(Debug)]
#[must_use = "finish byte verification before trusting the payload"]
pub struct ByteVerifier<'a> {
    input: ByteInput,
    verifier: EventVerifier<'a>,
}

impl SignatureForStreaming {
    /// Authenticates `SignedInfo`, and then returns a [`ByteVerifier`] for the payload bytes.
    ///
    /// DTDs are prohibited.
    /// The other parser settings come from [`ReaderOptions::default`].
    /// If you answer the authentication request with `false`, the verifier rejects payload input.
    /// It then finishes with a verdict that is not valid and starts no digest.
    /// The [`ByteVerifier`] example shows a complete session.
    ///
    /// # Errors
    ///
    /// A failure that your code reports for the authentication stays an error, not a verdict that is
    /// not valid.
    pub fn verify_bytes<'a>(
        &self,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<SignatureStep<'a, ByteVerifier<'a>>> {
        self.verify_bytes_with_options(&ByteInput::default_options(), memory)
    }

    /// Authenticates `SignedInfo` like [`Self::verify_bytes`], with the parser settings in `options`.
    ///
    /// The method copies the options and checks them before the authentication request.
    /// The options must prohibit DTDs, resolve namespaces, turn off entity-reference events, and turn
    /// off error recovery.
    /// The parser limits and the limits of the checked event profile both apply.
    /// The document-size limit counts all encoded bytes, which includes byte order marks.
    ///
    /// # Errors
    ///
    /// Returns an error for parser settings that do not fit, or for an authentication failure that your
    /// code reports.
    pub fn verify_bytes_with_options<'a>(
        &self,
        options: &ReaderOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<SignatureStep<'a, ByteVerifier<'a>>> {
        let input = ByteInput::new(options)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "SignatureForStreaming::verify_events unconditionally returns Ok of the pending Verify request; cryptographic failure happens only when that request's continuation is provided, after this propagation.")]
        self.verify_events(memory)?
            .try_map(move |verifier| Ok(SignatureStep::Complete(ByteVerifier { input, verifier })))
    }
}

impl<'a> ByteVerifier<'a> {
    /// Returns `true` if your code authenticated the compiled `SignedInfo`.
    #[must_use]
    pub const fn signature_valid(&self) -> bool {
        self.verifier.signature_valid()
    }

    /// Supplies the next chunk of encoded XML.
    ///
    /// Answer the requests of the returned step until you reach `Complete(())`.
    /// An empty chunk does not mean the end of the input.
    /// The session decodes the input in bounded pieces.
    /// Its buffer grows only to the size of the largest XML construct that is not yet parsed.
    ///
    /// # Errors
    ///
    /// Returns an error if the signature is not authenticated.
    /// It also returns an error for a cancelled or failed session, invalid encoding or XML, a limit, or
    /// a cryptographic failure that your code reports.
    pub fn push<'s>(
        &'s mut self,
        bytes: impl AsRef<[u8]> + Send + 's,
    ) -> Result<SignatureStep<'s, ()>> {
        let session = self.verifier.session.as_mut().ok_or_else(|| {
            crate::Error::invalid_state(crate::Position::START)
                .with_context("cannot feed payload to an unauthenticated signature")
        })?;
        self.input.push(session, bytes)
    }

    /// Ends the payload input, and returns only a final verdict and the authenticated coverage.
    ///
    /// If the authentication failed, finish without any payload.
    /// Otherwise, the session needs complete XML and successful digest answers.
    /// A digest that does not match gives a verdict that is not valid and has no coverage.
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The session is cancelled or failed.
    /// - The encoding or the XML is not complete.
    /// - A reference target is missing.
    /// - A cryptographic answer is not valid.
    /// - Your code reports a failure.
    pub fn finish(self) -> Result<SignatureStep<'a, StreamVerification>> {
        let EventVerifier {
            session,
            signature_valid,
        } = self.verifier;
        let Some(session) = session else {
            return EventVerifier {
                session: None,
                signature_valid,
            }
            .finish();
        };
        self.input.finish(session)?.try_map(move |session| {
            EventVerifier {
                session: Some(session),
                signature_valid,
            }
            .finish()
        })
    }
}
