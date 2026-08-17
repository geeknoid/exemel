use alloc::string::String;

/// The range of payload events that one validated reference selects.
///
/// The range is inclusive, and it counts events from one.
/// Comments are not part of the selection, even when their event position is in the range.
///
/// # Examples
///
/// The events are the document start, `<doc>`, `<item>`, the text, `</item>`, `</doc>`, and the
/// document end.
/// The reference selects events 3 to 5.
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
/// let payload = "<doc><item Id='item'>hello</item></doc>";
/// let doc = Document::parse(StringEventReader::from_str(payload))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#item", DigestMethod::from_uri(SHA1))])
///     .with_detached_signature();
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign(&doc, options)?)?;
/// let metadata = Document::parse(StringEventReader::from_str(&signature.to_xml()))?;
/// let compiled = SignatureForStreaming::compile(metadata)?;
/// let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
/// let reader = StringEventReader::from_str_with_options(payload, &reader_options);
/// let verdict = compiled.verify_reader(reader, &mut |r| crypto.answer(r), &GlobalPool::new())?;
/// let reference = verdict.references().first().ok_or("no reference")?;
/// assert_eq!(reference.uri(), "#item");
/// assert_eq!((reference.start_event(), reference.end_event()), (3, 5));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StreamReference {
    pub(super) uri: String,
    pub(super) start: u64,
    pub(super) end: u64,
}

impl StreamReference {
    /// Returns the authenticated reference URI.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }
    /// Returns the position of the first event in the range, which is the selected start tag.
    ///
    /// Positions start at one.
    #[must_use]
    pub const fn start_event(&self) -> u64 {
        self.start
    }
    /// Returns the position of the last event in the range, which is the selected end tag.
    ///
    /// Positions start at one.
    #[must_use]
    pub const fn end_event(&self) -> u64 {
        self.end
    }
}
