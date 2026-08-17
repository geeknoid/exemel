use super::byte_input::ByteInput;
use super::{EventSigner, sign_events};
use crate::Result;
use crate::dsig::{Signature, SignatureStep, SigningOptions};
use crate::stream::ReaderOptions;
use bytesbuf::mem::Memory;

/// A session that makes a detached signature for encoded XML that your code supplies in chunks.
///
/// The session builds no payload document tree and does no I/O.
/// A chunk can split a byte order mark, a declaration, a character, or an XML token.
/// Each push keeps its input until you answer every cryptographic request and reach `Complete(())`.
/// An owned input moves into the operation.
/// A borrowed input stays borrowed until the operation ends.
/// If you drop a pending request, the session is cancelled.
/// A cryptographic, parser, or processing failure ends the session, and later calls return the
/// failure again.
///
/// An empty chunk does not mean the end of the input.
/// At the actual end of the input, call [`Self::finish`] and answer its requests to get the signature.
/// The checked detached event profile and its limits apply.
/// The session decodes the input in bounded pieces.
/// Its buffer grows only to the size of the largest XML construct that is not yet parsed.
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
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::stream::{DtdPolicy, ReaderOptions};
///
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
///     .with_detached_signature();
/// let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
/// let mut signer = dsig::sign_bytes(options.clone(), &memory)?;
/// for chunk in ["<order Id", "='o1'>1", "2</order>"] {
///     crypto.drive(signer.push(chunk)?)?;
/// }
/// let signature = crypto.drive(signer.finish()?)?;
///
/// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// assert_eq!(signature.to_xml(), crypto.drive(dsig::sign(&doc, options)?)?.to_xml());
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// ```
#[derive(Debug)]
#[must_use = "finish byte signing and answer every crypto request"]
pub struct ByteSigner<'a> {
    input: ByteInput,
    signer: EventSigner<'a>,
}

/// Starts a [`ByteSigner`] session for encoded XML, with DTDs prohibited.
///
/// The other parser settings come from [`ReaderOptions::default`].
/// Your code supplies the input and does all the requested cryptography.
/// This function does no I/O.
/// The [`ByteSigner`] example shows a complete session.
///
/// # Errors
///
/// Returns the errors of [`sign_events`] for metadata and a placement that are not supported.
pub fn sign_bytes(options: SigningOptions, memory: &(dyn Memory + Sync)) -> Result<ByteSigner<'_>> {
    sign_bytes_with_options(options, &ByteInput::default_options(), memory)
}

/// Starts a [`ByteSigner`] session with the parser settings in `reader_options`.
///
/// The function copies the reader options.
/// The options must prohibit DTDs, resolve namespaces, turn off entity-reference events, and turn
/// off error recovery.
/// The other parser limits are separate from the limits of the checked event profile, and both apply.
/// The document-size limit counts all encoded bytes, which includes byte order marks.
///
/// # Examples
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::{DtdPolicy, ReaderOptions};
///
/// let sha1 = DigestMethod::from_uri("http://www.w3.org/2000/09/xmldsig#sha1");
/// let hmac = SignatureMethod::from_uri("http://www.w3.org/2000/09/xmldsig#hmac-sha1");
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, hmac)
///     .with_references(vec![SignReference::new("#o1", sha1)])
///     .with_detached_signature();
/// let memory = GlobalPool::new();
/// let parse_dtd = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
/// assert!(dsig::sign_bytes_with_options(options.clone(), &parse_dtd, &memory).is_err());
/// let prohibit = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// assert!(dsig::sign_bytes_with_options(options, &prohibit, &memory).is_ok());
/// ```
///
/// # Errors
///
/// Returns an error for parser settings that do not fit, or for signing metadata that is not
/// supported.
/// The function checks both before it accepts input.
pub fn sign_bytes_with_options<'a>(
    options: SigningOptions,
    reader_options: &ReaderOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<ByteSigner<'a>> {
    Ok(ByteSigner {
        input: ByteInput::new(reader_options)?,
        signer: sign_events(options, memory)?,
    })
}

impl<'a> ByteSigner<'a> {
    /// Starts signing encoded XML with DTDs prohibited.
    ///
    /// # Errors
    ///
    /// Returns an error when the signing options do not fit the detached profile.
    pub fn new(options: SigningOptions, memory: &'a (dyn Memory + Sync)) -> Result<Self> {
        sign_bytes(options, memory)
    }

    /// Starts signing with explicit parser options.
    ///
    /// # Errors
    ///
    /// Returns an error for unsupported parser settings or signing metadata.
    pub fn with_options(
        options: SigningOptions,
        reader_options: &ReaderOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<Self> {
        sign_bytes_with_options(options, reader_options, memory)
    }

    /// Supplies the next chunk of bytes.
    ///
    /// Answer the requests of the returned step until you reach `Complete(())`.
    ///
    /// # Errors
    ///
    /// Returns an error for a cancelled or failed session, invalid encoding or XML, or a parser or
    /// event limit.
    /// A cryptographic failure that your code reports stays an error.
    pub fn push<'s>(
        &'s mut self,
        bytes: impl AsRef<[u8]> + Send + 's,
    ) -> Result<SignatureStep<'s, ()>> {
        self.input.push(&mut self.signer.session, bytes)
    }

    /// Ends the input, makes sure that it is complete, and then requests the final digests and the signature.
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - The session is cancelled or failed.
    /// - The encoding or the XML is truncated.
    /// - A reference target is missing.
    /// - A cryptographic answer is not valid.
    /// - Your code reports a failure.
    pub fn finish(self) -> Result<SignatureStep<'a, Signature>> {
        let EventSigner { session, options } = self.signer;
        self.input
            .finish(session)?
            .try_map(move |session| EventSigner { session, options }.finish())
    }
}
