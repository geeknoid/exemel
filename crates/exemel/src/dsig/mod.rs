//! Sign XML documents and verify XML Signatures with cryptography that your application supplies.
//!
//! An XML Signature is a `ds:Signature` element that lets a verifier detect changes to XML content.
//! A signature holds one or more references.
//! A reference is a `ds:Reference` element that selects some content and records its digest.
//! A digest is a cryptographic hash of content.
//! A transform changes the selected content before hashing.
//! Canonicalization puts XML into one standard byte form, as described in [`crate::c14n`].
//!
//! Exemel resolves references, runs transforms, and canonicalizes XML.
//! Exemel never computes a digest or a signature, and it never selects a key.
//! Your application selects the trusted keys, approves the algorithms, and supplies each digest and signature result.
//! Exemel never fetches an external reference URI or a key retrieval URI.
//!
//! This module needs the `dsig` feature, and it supports `no_std` with `alloc`.
//! XSLT transforms also need the `dsig-xslt` feature.
//!
//! # Answer cryptographic requests
//!
//! Each signing operation and each verification operation returns `Result<SignatureStep<'a, T>>`.
//! A [`SignatureStep::Crypto`] value holds one [`CryptoRequest`], and the operation waits for your answer.
//! A [`SignatureStep::Complete`] value holds the result of the operation.
//! You can do one of three things with a request:
//!
//! - Call `provide` with the result: The operation continues and returns its next step.
//! - Call `fail` with an error: The operation stops and returns your error unchanged.
//! - Drop the request: The operation stops (cancels) and releases its borrow of the document.
//!
//! A request is for one use only, and it owns its bytes.
//! You can borrow the bytes while you wait for asynchronous cryptography.
//! Requests are `Send`, so an asynchronous task can move a request to a different thread.
//! Requests are local values, and they need no runtime and no synchronous I/O.
//!
//! A signature mismatch is `provide(false)` on a [`VerifyRequest`], and it is not an error.
//! Errors never appear inside [`SignatureStep::Complete`].
//! `Complete` means that the operation finished.
//! It does not mean that a [`Verification`] is valid.
//!
//! This example signs an order.
//! The loop answers the digest request with SHA-1 and the signature request with HMAC-SHA1:
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
//! use exemel::stream::adapters::StringEventReader;
//! use hmac::{Hmac, KeyInit, Mac};
//! use sha1::{Digest, Sha1};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
//! let method = SignatureMethod::from_uri("http://www.w3.org/2000/09/xmldsig#hmac-sha1");
//! let sha1 = DigestMethod::from_uri("http://www.w3.org/2000/09/xmldsig#sha1");
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", sha1)]);
//! let mut step = dsig::sign(&doc, options)?;
//! let signature = loop {
//!     step = match step {
//!         SignatureStep::Complete(signature) => break signature,
//!         SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
//!             let digest = Sha1::digest(request.data()).to_vec();
//!             request.provide(digest)?
//!         }
//!         SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
//!             let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").map_err(|_| "bad key")?;
//!             mac.update(request.data());
//!             request.provide(mac.finalize().into_bytes().to_vec())?
//!         }
//!         SignatureStep::Crypto(_) => return Err("unexpected request".into()),
//!     };
//! };
//! assert_eq!(signature.signature_value().len(), 20);
//! # Ok(())
//! # }
//! ```
//!
//! The other examples in this module use a hidden `Crypto` helper.
//! The helper answers each kind of request in the same way, with SHA-1 and HMAC-SHA1.
//! The legacy algorithms and the fixed key are for examples only.
//! The [complete caller example](#complete-caller-example) shows all six kinds of request.
//!
//! For asynchronous cryptography, wait for the result of your service before you call `provide`.
//! Give a service error to `fail`, not to `provide(false)`.
//! Keep external digest handles in a guard that the operation owns, and that releases them when the operation stops early.
//!
//! The synchronous operations that read from an event reader take a borrowed [`CryptoHandler`] instead.
//! The handler answers each request with `provide` or `fail`, and returns the next step unchanged.
//! It can borrow local state that is not `Send`.
//! Your code still selects the trusted keys and algorithms.
//! These event reader operations do not need `std`.
//!
//! # Sign a document
//!
//! [`sign()`] borrows any [`Navigator`](crate::dom::Navigator), and it gives an owned, immutable [`Signature`].
//! [`Signature::to_xml`] returns the signature element as a string.
//! [`Signature::write_xml`] writes the same element to a formatting destination.
//! Neither method changes the source document.
//!
//! [`sign_and_insert`] holds an exclusive borrow of a [`Document`](crate::dom::Document).
//! It adds the completed signature as the last child of the parent element that you name.
//! If the operation fails or stops early, the document does not change.
//!
//! [`SigningOptions::new`] needs an explicit canonicalization method and an explicit signature method.
//! Add at least one [`SignReference`] with a URI and a digest method.
//! The default configuration is not complete, on purpose.
//! The URI of a reference selects content in one of these ways:
//!
//! - An empty URI selects the whole document.
//! - A `#id` URI selects the element with that ID.
//! - A supported `XPointer` URI selects content in the same document.
//!
//! Signing does not support external references.
//! Before it makes any request, signing rejects key metadata that is not complete.
//!
//! This example adds a signature for one order to its parent element:
//!
//! ```
//! # mod support {
//! #     use exemel::dsig::{CryptoRequest, SignatureStep};
//! #     use hmac::{Hmac, KeyInit, Mac};
//! #     use sha1::{Digest, Sha1};
//! #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
//! #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
//! #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
//! #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
//! #         mac.update(data);
//! #         mac
//! #     }
//! #     #[derive(Default)]
//! #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
//! #     impl Crypto {
//! #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
//! #             loop {
//! #                 step = match step {
//! #                     SignatureStep::Complete(value) => return Ok(value),
//! #                     SignatureStep::Crypto(request) => self.answer(request)?,
//! #                 };
//! #             }
//! #         }
//! #         pub fn answer<'a, T>(
//! #             &mut self,
//! #             request: CryptoRequest<'a, T>,
//! #         ) -> exemel::Result<SignatureStep<'a, T>> {
//! #             match request {
//! #                 CryptoRequest::Digest(r) => {
//! #                     let d = Sha1::digest(r.data()).to_vec();
//! #                     r.provide(d)
//! #                 }
//! #                 CryptoRequest::Sign(r) => {
//! #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
//! #                     r.provide(s)
//! #                 }
//! #                 CryptoRequest::Verify(r) => {
//! #                     let ok = match r.hmac_output_length() {
//! #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
//! #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
//! #                     };
//! #                     r.provide(ok)
//! #                 }
//! #                 CryptoRequest::DigestStart(r) => {
//! #                     self.0.insert(r.id(), Sha1::new());
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestUpdate(r) => {
//! #                     if let Some(h) = self.0.get_mut(&r.id()) {
//! #                         h.update(r.data());
//! #                     }
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestFinish(r) => {
//! #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
//! #                     r.provide(d.unwrap_or_default())
//! #                 }
//! #             }
//! #         }
//! #     }
//! # }
//! # use support::{Crypto, HMAC_SHA1, SHA1, mac};
//! use exemel::dom::{Document, ElementHandle};
//! use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureMethod, SigningOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let xml = "<orders><order Id='o1'>12</order></orders>";
//! let mut doc = Document::parse(StringEventReader::from_str(xml))?;
//! let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
//! let method = SignatureMethod::from_uri(HMAC_SHA1);
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
//! let mut crypto = Crypto::default();
//! let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
//! assert_eq!(doc.resolve(signature)?.local_name(), Some("Signature"));
//! assert!(doc.to_xml_string()?.ends_with("</ds:Signature></orders>"));
//! # Ok(())
//! # }
//! ```
//!
//! ## Choose where the signature goes
//!
//! Inclusive canonicalization of `SignedInfo` can include context that the signature inherits from its ancestors.
//! This context is the namespace declarations and the `xml:*` attributes.
//! Use [`SignReference::with_enveloped`] when the signature goes inside the content that a reference selects.
//! [`sign_and_insert`] tests this condition, and it takes the canonical context from the actual parent.
//! It rejects a placement in the options that does not agree with the actual parent.
//! For a standalone [`sign()`] with inclusive canonicalization, declare the future parent or a detached placement.
//! If you move a signature to a different context, its signed bytes can change, and verification can fail.
//! The [`sign()`] examples show a placement error.
//!
//! # Verify a signature
//!
//! [`verify()`] verifies the signature that you select.
//! [`verify_first`] verifies the first signature in document order, and [`verify_all`] verifies each signature.
//! Their `_with_options` variants take borrowed [`VerificationOptions`].
//! Each operation gives a [`Verification`].
//!
//! Each path authenticates `SignedInfo` before it resolves references or runs transforms.
//! An operational error stops the operation.
//! An invalid signature gives an invalid result, and not an error.
//!
//! Verification takes a [`NodeRef`](crate::dom::NodeRef) that belongs to the source of the signature.
//! The coverage of a [`Verification`] is the set of source nodes that the signature authenticates.
//! Keep the original document to resolve the node handles in the coverage.
//! A clone or a new parse of the document makes different node identities.
//!
//! This example verifies a signature, then uses only the content that the signature covers:
//!
//! ```
//! # mod support {
//! #     use exemel::dsig::{CryptoRequest, SignatureStep};
//! #     use hmac::{Hmac, KeyInit, Mac};
//! #     use sha1::{Digest, Sha1};
//! #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
//! #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
//! #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
//! #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
//! #         mac.update(data);
//! #         mac
//! #     }
//! #     #[derive(Default)]
//! #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
//! #     impl Crypto {
//! #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
//! #             loop {
//! #                 step = match step {
//! #                     SignatureStep::Complete(value) => return Ok(value),
//! #                     SignatureStep::Crypto(request) => self.answer(request)?,
//! #                 };
//! #             }
//! #         }
//! #         pub fn answer<'a, T>(
//! #             &mut self,
//! #             request: CryptoRequest<'a, T>,
//! #         ) -> exemel::Result<SignatureStep<'a, T>> {
//! #             match request {
//! #                 CryptoRequest::Digest(r) => {
//! #                     let d = Sha1::digest(r.data()).to_vec();
//! #                     r.provide(d)
//! #                 }
//! #                 CryptoRequest::Sign(r) => {
//! #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
//! #                     r.provide(s)
//! #                 }
//! #                 CryptoRequest::Verify(r) => {
//! #                     let ok = match r.hmac_output_length() {
//! #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
//! #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
//! #                     };
//! #                     r.provide(ok)
//! #                 }
//! #                 CryptoRequest::DigestStart(r) => {
//! #                     self.0.insert(r.id(), Sha1::new());
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestUpdate(r) => {
//! #                     if let Some(h) = self.0.get_mut(&r.id()) {
//! #                         h.update(r.data());
//! #                     }
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestFinish(r) => {
//! #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
//! #                     r.provide(d.unwrap_or_default())
//! #                 }
//! #             }
//! #         }
//! #     }
//! # }
//! # use support::{Crypto, HMAC_SHA1, SHA1, mac};
//! use exemel::dom::{Document, ElementHandle};
//! use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureMethod, SigningOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let xml = "<orders><order Id='o1'>12</order><note>not signed</note></orders>";
//! let mut doc = Document::parse(StringEventReader::from_str(xml))?;
//! let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
//! let method = SignatureMethod::from_uri(HMAC_SHA1);
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
//! let mut crypto = Crypto::default();
//! let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
//!
//! let verification = crypto.drive(dsig::verify(doc.resolve(signature)?)?)?;
//! assert!(verification.is_valid());
//! let mut texts = doc.resolve(root)?.descendants().filter(|node| node.local_name().is_none());
//! let (order, note) = (texts.next().ok_or("no order")?, texts.next().ok_or("no note")?);
//! assert_eq!((order.string_value(), note.string_value()), ("12".into(), "not signed".into()));
//! assert!(verification.covers(order.handle()));
//! assert!(!verification.covers(note.handle()));
//! # Ok(())
//! # }
//! ```
//!
//! ## What a valid result guarantees
//!
//! Use [`Verification::is_valid`] and [`Verification::covers`] for the exact nodes that your application reads.
//! A matching tag name or reference URI does not prevent XML Signature Wrapping.
//! In this attack, the signed content moves away from the location where the application reads.
//!
//! These rules apply to coverage:
//!
//! - The coverage of an element does not mean that its attributes or descendants are covered.
//! - [`SignedReference::anchor`] records the node that the reference first selects.
//! - [`SignedReference::nodes`] records the coverage after the transforms.
//! - A base64 or XSLT transform makes bytes, so it cannot give node coverage.
//! - An invalid result has no signed coverage.
//!
//! A result is a snapshot.
//! Do not use it again after a change to the document, or with a different navigator.
//! After any edit to a verified [`Document`](crate::dom::Document), its coverage tests return `false`.
//! [`Verification::suspicious_wrapping`] gives advice only.
//!
//! ## What verification does not do
//!
//! Verification does not decide which keys to trust.
//! Your code selects the key when it answers a [`VerifyRequest`].
//! Use vetted cryptographic implementations, and an independent policy for keys, certificates, revocation, and authorization.
//! A [`KeyInfo`] value is metadata that the document supplies, and it gives no permission to trust its key.
//! A variant of an algorithm enum, or a custom algorithm URI, does not approve that algorithm.
//!
//! ## Verify a manifest
//!
//! A manifest is a `ds:Manifest` element with its own list of references.
//! Core verification does not compare the digests of manifest references.
//! A valid signature over a manifest does not mean that the references of the manifest match.
//! [`Verification::verify_manifest`] compares them after a valid core verification.
//! The signature must authenticate the manifest contents and their namespace context.
//! Coverage of the manifest tag alone is not sufficient.
//! If the coverage is partial, the operation fails before it reads reference fields or runs transforms.
//! [`ManifestVerification::all_matched`] applies a strict policy for all references.
//! Your application decides which manifests it must verify.
//!
//! # Hash large references in chunks
//!
//! The incremental functions send the content of a reference to your code in chunks.
//! Then your code does not need a buffer for all the reference bytes.
//! These are the incremental functions:
//!
//! - Signing: [`sign_incremental`] and [`sign_and_insert_incremental`].
//! - Verification: [`verify_incremental`], [`verify_first_incremental`], and [`verify_all_incremental`], each with a `_with_options` variant.
//! - Manifests: [`Verification::verify_manifest_incremental`].
//!
//! Each incremental function takes a final [`bytesbuf::mem::Memory`] argument, also in `no_std` builds.
//! The functions use `DigestStart`, `DigestUpdate`, and `DigestFinish` requests.
//! A digest context is the hash state of your application for one reference.
//! Each update holds at most 65,536 bytes by default.
//! Digest IDs are local to one operation.
//! Release the contexts after completion, failure, or cancellation.
//! The other functions request complete digests with one `Digest` request for each reference.
//!
//! Incremental verification streams a reference when its transforms are only `XPath` filters, enveloped filters, and an optional final canonicalization.
//! Other transform chains use collected `Digest` requests, so your code must answer both kinds of request.
//! Authentication still comes before each reference transform and each digest.
//!
//! `SignedInfo`, the signature metadata, and the coverage still use collected storage.
//! Canonicalization can fail after a digest context starts.
//! The source and the memory provider stay borrowed until the operation completes or your code drops it.
//! Insertion is still atomic.
//! The operations start no background work, no runtime, and no I/O.
//! Each answer moves the operation to the next request or to completion.
//!
//! Use the incremental functions when large reference buffers use most of the memory.
//! For small inputs, the requests and the memory blocks can add time and memory.
//! Inputs with many elements can also take longer.
//! The chunk size does not limit the total memory, or the time between two requests.
//!
//! This example verifies with incremental digests:
//!
//! ```
//! # mod support {
//! #     use exemel::dsig::{CryptoRequest, SignatureStep};
//! #     use hmac::{Hmac, KeyInit, Mac};
//! #     use sha1::{Digest, Sha1};
//! #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
//! #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
//! #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
//! #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
//! #         mac.update(data);
//! #         mac
//! #     }
//! #     #[derive(Default)]
//! #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
//! #     impl Crypto {
//! #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
//! #             loop {
//! #                 step = match step {
//! #                     SignatureStep::Complete(value) => return Ok(value),
//! #                     SignatureStep::Crypto(request) => self.answer(request)?,
//! #                 };
//! #             }
//! #         }
//! #         pub fn answer<'a, T>(
//! #             &mut self,
//! #             request: CryptoRequest<'a, T>,
//! #         ) -> exemel::Result<SignatureStep<'a, T>> {
//! #             match request {
//! #                 CryptoRequest::Digest(r) => {
//! #                     let d = Sha1::digest(r.data()).to_vec();
//! #                     r.provide(d)
//! #                 }
//! #                 CryptoRequest::Sign(r) => {
//! #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
//! #                     r.provide(s)
//! #                 }
//! #                 CryptoRequest::Verify(r) => {
//! #                     let ok = match r.hmac_output_length() {
//! #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
//! #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
//! #                     };
//! #                     r.provide(ok)
//! #                 }
//! #                 CryptoRequest::DigestStart(r) => {
//! #                     self.0.insert(r.id(), Sha1::new());
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestUpdate(r) => {
//! #                     if let Some(h) = self.0.get_mut(&r.id()) {
//! #                         h.update(r.data());
//! #                     }
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestFinish(r) => {
//! #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
//! #                     r.provide(d.unwrap_or_default())
//! #                 }
//! #             }
//! #         }
//! #     }
//! # }
//! # use support::{Crypto, HMAC_SHA1, SHA1, mac};
//! use bytesbuf::mem::GlobalPool;
//! use exemel::dom::{Document, ElementHandle};
//! use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureMethod, SigningOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let xml = "<orders><order Id='o1'>12</order></orders>";
//! let mut doc = Document::parse(StringEventReader::from_str(xml))?;
//! let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
//! let method = SignatureMethod::from_uri(HMAC_SHA1);
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
//! let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
//! crypto.drive(dsig::sign_and_insert_incremental(&mut doc, root, options, &memory)?)?;
//!
//! let verification = crypto.drive(dsig::verify_first_incremental(&doc, &memory)?)?;
//! assert!(verification.is_valid());
//! # Ok(())
//! # }
//! ```
//!
//! # Algorithms and keys
//!
//! [`DigestMethod`], [`SignatureMethod`], and [`CanonicalizationMethod`] name the algorithms.
//! Each digest and signature method has a URI, and the requests show that URI to your code.
//! The `Custom` variants hold any other URI, for example SHA-1 or HMAC.
//! [`CanonicalizationMethod::from_mode`] and [`CanonicalizationMethod::with_comments`] build a method from a [`crate::c14n::CanonicalizationMode`].
//!
//! Verification accepts one signature method parameter, `ds:HMACOutputLength`, and rejects all other parameters.
//! [`VerifyRequest::hmac_output_length`] gives the rules for this truncated HMAC.
//! [`SigningOptions::with_key_info`] adds a [`KeyInfo`] element to a signature.
//! [`KeyInfo`] is metadata that the document supplies, and it does not make a key trusted.
//!
//! ```
//! use exemel::c14n::CanonicalizationMode;
//! use exemel::dsig::{CanonicalizationMethod, DigestMethod, SignatureMethod};
//!
//! let sha256 = DigestMethod::from_uri("http://www.w3.org/2001/04/xmlenc#sha256");
//! assert_eq!(sha256, DigestMethod::Sha256);
//! let hmac = SignatureMethod::from_uri("http://www.w3.org/2000/09/xmldsig#hmac-sha1");
//! assert!(matches!(hmac, SignatureMethod::Custom(_)));
//! let method = CanonicalizationMethod::from_mode(CanonicalizationMode::Exclusive).with_comments(true);
//! assert_eq!(method, CanonicalizationMethod::ExclusiveComments);
//! assert_eq!(method.as_str(), "http://www.w3.org/2001/10/xml-exc-c14n#WithComments");
//! ```
//!
//! # Limit verification work
//!
//! [`VerificationOptions`] sets the limits of a verification.
//! A [`TransformBudget`] limits the work of the reference transforms.
//! All the references of one navigator signature or one manifest share one budget.
//! [`verify_all_with_options`] starts a new budget for each signature.
//! It also applies a total budget to the whole call, which [`VerificationOptions::with_operation_budget`] sets.
//!
//! The budget does not count parsing, the first canonicalization of `SignedInfo`, or your cryptography.
//! An unlimited budget is only for trusted workloads.
//! Namespace expansion and inner `XPath` work use the same remaining allowance.
//! The next filter node or the next reference does not restore that allowance.
//!
//! ```
//! # mod support {
//! #     use exemel::dsig::{CryptoRequest, SignatureStep};
//! #     use hmac::{Hmac, KeyInit, Mac};
//! #     use sha1::{Digest, Sha1};
//! #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
//! #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
//! #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
//! #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
//! #         mac.update(data);
//! #         mac
//! #     }
//! #     #[derive(Default)]
//! #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
//! #     impl Crypto {
//! #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
//! #             loop {
//! #                 step = match step {
//! #                     SignatureStep::Complete(value) => return Ok(value),
//! #                     SignatureStep::Crypto(request) => self.answer(request)?,
//! #                 };
//! #             }
//! #         }
//! #         pub fn answer<'a, T>(
//! #             &mut self,
//! #             request: CryptoRequest<'a, T>,
//! #         ) -> exemel::Result<SignatureStep<'a, T>> {
//! #             match request {
//! #                 CryptoRequest::Digest(r) => {
//! #                     let d = Sha1::digest(r.data()).to_vec();
//! #                     r.provide(d)
//! #                 }
//! #                 CryptoRequest::Sign(r) => {
//! #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
//! #                     r.provide(s)
//! #                 }
//! #                 CryptoRequest::Verify(r) => {
//! #                     let ok = match r.hmac_output_length() {
//! #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
//! #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
//! #                     };
//! #                     r.provide(ok)
//! #                 }
//! #                 CryptoRequest::DigestStart(r) => {
//! #                     self.0.insert(r.id(), Sha1::new());
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestUpdate(r) => {
//! #                     if let Some(h) = self.0.get_mut(&r.id()) {
//! #                         h.update(r.data());
//! #                     }
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestFinish(r) => {
//! #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
//! #                     r.provide(d.unwrap_or_default())
//! #                 }
//! #             }
//! #         }
//! #     }
//! # }
//! # use support::{Crypto, HMAC_SHA1, SHA1, mac};
//! use exemel::dom::{Document, ElementHandle};
//! use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureMethod, SigningOptions, TransformBudget, VerificationOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let xml = "<orders><order Id='o1'>12</order></orders>";
//! let mut doc = Document::parse(StringEventReader::from_str(xml))?;
//! let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
//! let method = SignatureMethod::from_uri(HMAC_SHA1);
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
//! let mut crypto = Crypto::default();
//! crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
//!
//! let limits = VerificationOptions::new()
//!     .with_transform_budget(TransformBudget::new(100_000))
//!     .with_max_signatures(4);
//! let results = crypto.drive(dsig::verify_all_with_options(&doc, &limits)?)?;
//! assert_eq!(results.len(), 1);
//! assert!(results.iter().all(|result| result.is_valid()));
//! # Ok(())
//! # }
//! ```
//!
//! ## XSLT transforms
//!
//! A signature can use an XSLT stylesheet as a reference transform.
//! Verification returns an error for such a signature, unless [`VerificationOptions::with_xslt_transforms`] allows it.
//! The `dsig-xslt` feature contains the XSLT transform.
//! Without the feature, a permitted XSLT transform gives an error that names the feature.
//! An XSLT transform makes bytes, so it gives no node coverage.
//!
//! # Sign and verify event streams
//!
//! The event operations sign and verify a payload without a document tree.
//! [`SignatureForStreaming::compile`] compiles detached signature metadata from a navigator.
//! Its event verifier authenticates `SignedInfo` before it accepts payload events.
//! [`SignatureForStreaming::verify_reader`] verifies a payload from an event reader.
//! [`sign_events`] and [`sign_reader`] sign a payload in the same profile.
//! These operations use incremental digest requests.
//! Your code owns the hash contexts, and it must release them after completion, failure, or cancellation.
//!
//! With `std`, `sign_bytes` and `SignatureForStreaming::verify_bytes` take encoded XML chunks.
//! They use the same profile, and they do no I/O and build no payload tree.
//! Their `_with_options` variants take a parser configuration, and they reject unsafe parsing modes before input.
//! Answer each push until it gives `Complete(())`.
//! Then call `finish` at the actual end of the input.
//! Byte coverage uses the positions of parsed events, and not byte offsets.
//!
//! ```
//! # mod support {
//! #     use exemel::dsig::{CryptoRequest, SignatureStep};
//! #     use hmac::{Hmac, KeyInit, Mac};
//! #     use sha1::{Digest, Sha1};
//! #     pub const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
//! #     pub const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
//! #     pub fn mac(data: &[u8]) -> Hmac<Sha1> {
//! #         let mut mac = Hmac::<Sha1>::new_from_slice(b"example key").expect("any key");
//! #         mac.update(data);
//! #         mac
//! #     }
//! #     #[derive(Default)]
//! #     pub struct Crypto(pub std::collections::BTreeMap<usize, Sha1>);
//! #     impl Crypto {
//! #         pub fn drive<T>(&mut self, mut step: SignatureStep<'_, T>) -> exemel::Result<T> {
//! #             loop {
//! #                 step = match step {
//! #                     SignatureStep::Complete(value) => return Ok(value),
//! #                     SignatureStep::Crypto(request) => self.answer(request)?,
//! #                 };
//! #             }
//! #         }
//! #         pub fn answer<'a, T>(
//! #             &mut self,
//! #             request: CryptoRequest<'a, T>,
//! #         ) -> exemel::Result<SignatureStep<'a, T>> {
//! #             match request {
//! #                 CryptoRequest::Digest(r) => {
//! #                     let d = Sha1::digest(r.data()).to_vec();
//! #                     r.provide(d)
//! #                 }
//! #                 CryptoRequest::Sign(r) => {
//! #                     let s = mac(r.data()).finalize().into_bytes().to_vec();
//! #                     r.provide(s)
//! #                 }
//! #                 CryptoRequest::Verify(r) => {
//! #                     let ok = match r.hmac_output_length() {
//! #                         Some(_) => mac(r.data()).verify_truncated_left(r.signature()).is_ok(),
//! #                         None => mac(r.data()).verify_slice(r.signature()).is_ok(),
//! #                     };
//! #                     r.provide(ok)
//! #                 }
//! #                 CryptoRequest::DigestStart(r) => {
//! #                     self.0.insert(r.id(), Sha1::new());
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestUpdate(r) => {
//! #                     if let Some(h) = self.0.get_mut(&r.id()) {
//! #                         h.update(r.data());
//! #                     }
//! #                     r.provide(())
//! #                 }
//! #                 CryptoRequest::DigestFinish(r) => {
//! #                     let d = self.0.remove(&r.id()).map(|h| h.finalize().to_vec());
//! #                     r.provide(d.unwrap_or_default())
//! #                 }
//! #             }
//! #         }
//! #     }
//! # }
//! # use support::{Crypto, HMAC_SHA1, SHA1, mac};
//! use bytesbuf::mem::GlobalPool;
//! use exemel::dom::Document;
//! use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
//! use exemel::dsig::{SignatureForStreaming, SignatureMethod, SigningOptions};
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::stream::{DtdPolicy, ReaderOptions};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let payload = "<order Id='o1'>12</order>";
//! let reader_options = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
//! let method = SignatureMethod::from_uri(HMAC_SHA1);
//! let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
//!     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))])
//!     .with_detached_signature();
//! let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
//! let reader = StringEventReader::from_str_with_options(payload, &reader_options);
//! let signature = dsig::sign_reader(reader, &options, &mut |r| crypto.answer(r), &memory)?;
//!
//! let metadata = Document::parse(StringEventReader::from_str(&signature.to_xml()))?;
//! let compiled = SignatureForStreaming::compile(metadata)?;
//! let reader = StringEventReader::from_str_with_options(payload, &reader_options);
//! let verification = compiled.verify_reader(reader, &mut |r| crypto.answer(r), &memory)?;
//! assert!(verification.is_valid());
//! # Ok(())
//! # }
//! ```
//!
//! ## Checked event profile
//!
//! The event operations accept only detached signatures with whole-document references or bare `#id` references.
//! Each reference has no transform, or one of the six canonicalization variants.
//! The event operations reject these features:
//!
//! - External references and `XPointer` references.
//! - `XPath`, XSLT, and enveloped transforms.
//! - Key metadata, and method parameters other than `HMACOutputLength`.
//! - Insertion that depends on the placement of the signature.
//!
//! Bare IDs and empty URIs exclude comments, also with a canonicalization method that keeps comments.
//! Inherited namespaces and `xml:*` attributes that apply to a subtree are part of its canonical bytes.
//!
//! The event operations have these limits:
//!
//! - 64 references, 16,384 metadata nodes, and 1 MiB of counted metadata strings.
//! - A separate limit of 1 MiB each for the canonical `SignedInfo`, the signature bytes, and all the digest answers together.
//! - 256 open elements, 4096 attributes and 4096 namespace declarations for each element, and 4 MiB of counted open context.
//! - Separate limits of 65,536 entries and 4 MiB for distinct IDs and for interned names.
//! - 64 GiB of total canonical work, which includes the structure tests and every reference.
//!
//! The built-in names count toward the name limit.
//! Each digest update holds at most 65,536 bytes by default.
//! Borrowed text events have no separate size limit.
//!
//! Event positions are one-based and inclusive.
//! A position range identifies the selected events.
//! It does not authenticate excluded comments, declarations, or whitespace outside the range.
//! Inherited context that applies to the range can be outside it.
//! Do not show a payload as authenticated before the input is complete and the final verification succeeds.
//! If the first signature test fails, the verifier accepts no payload.
//! Call `finish` on that verifier to get its invalid result.
//!
//! ## Supply a correct reader
//!
//! [`SignatureForStreaming::verify_reader`] and [`sign_reader`] read from an [`EventReader`](crate::stream::adapters::EventReader).
//! Configure the reader for normalized, namespace-resolved events with expanded entities and full document markers.
//! It must also prohibit DTDs and must not recover from errors.
//! Exemel cannot examine the parser options of a generic reader, so your code must configure them.
//! With [`StringEventReader::from_str_with_options`](crate::stream::adapters::StringEventReader::from_str_with_options) and the file and reader equivalents, select [`DtdPolicy::Prohibit`](crate::stream::DtdPolicy::Prohibit) explicitly.
//! The default stream readers allow internal DTDs.
//!
//! The payload paths use incremental digest requests, and they do not build a payload tree.
//! If the first authentication fails, the result is invalid, and the operation reads no payload event and starts no payload digest.
//! Otherwise, all the input must parse and finish before the operation returns signed coverage.
//! Your code constructs the reader and opens any file.
//! Your code must release unfinished digest contexts after errors, including parse errors and I/O errors.
//!
//! # Main types
//!
//! The main types and functions of this module are these:
//!
//! - [`SigningOptions`] and [`SignReference`]: The configuration of a signature.
//! - [`sign()`] and [`sign_and_insert`]: Sign a navigator, or sign and add the signature to a document.
//! - [`Signature`]: A completed signature that you can write as XML.
//! - [`verify()`], [`verify_first`], and [`verify_all`]: Verify signatures in a navigator.
//! - [`Verification`] and [`SignedReference`]: The result of a verification and the coverage of each reference.
//! - [`ManifestVerification`]: The result of [`Verification::verify_manifest`].
//! - [`SignatureStep`] and [`CryptoRequest`]: The requests that your code answers.
//! - [`CryptoHandler`]: The answer callback for the event reader operations.
//! - [`VerificationOptions`] and [`TransformBudget`]: The limits of a verification.
//! - [`KeyInfo`]: Key metadata in a signature. It does not make a key trusted.
//! - [`SignatureForStreaming`], [`EventSigner`], and [`EventVerifier`]: Event stream signing and verification.
//!
//! # Complete caller example
//!
//! The example below signs, inserts, and verifies a navigator signature.
//! Then it signs and verifies an event stream and, with `std`, an encoded byte stream.
//! The caller keeps the digest contexts between pushes, and releases them after errors or cancellation.
//! Here, the end of the scope of each operation drops all the remaining contexts.
//!
//! The example uses the `hmac`, `sha1`, and `bytesbuf` test memory dependencies, which are only for development.
//! Its public test key and legacy algorithms are only for interoperability examples.
//! In production, use the trusted keys, approved algorithms, and memory implementation of your application.
//! Do not trust a key only because `KeyInfo` names it.
//!
#![doc = concat!("```rust\n", include_str!("../../examples/dsig/request_driver.rs"), "\n```")]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod algorithm;
mod base64;
mod crypto_handler;
mod crypto_request;
mod digest_finish_request;
mod digest_request;
mod digest_start_request;
mod digest_update_request;
#[path = "key_info.rs"]
mod key_info_types;
mod manifest_verification;
mod model;
mod navigator_crypto;
mod sign;
mod sign_request;
mod signature;
mod signature_reference;
mod signature_step;
mod streaming;
mod transform_budget;
mod transform_reader;

mod verification_options;
mod verify;
mod verify_request;
#[doc(inline)]
pub use crypto_handler::CryptoHandler;
#[doc(inline)]
pub use verification_options::VerificationOptions;

pub(crate) use algorithm::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
    C14N_EXCLUSIVE_COMMENTS,
};
#[doc(inline)]
pub use algorithm::{CanonicalizationMethod, DigestMethod, SignatureMethod};
use algorithm::{
    DSIG_NS, DSIG11_NS, EXC_C14N_NS, TRANSFORM_BASE64, TRANSFORM_ENVELOPED, TRANSFORM_XPATH,
    TRANSFORM_XSLT, digest_name, hmac_output_bits,
};
pub(crate) use base64::{encode as base64_encode, encode_into as base64_encode_into};
#[doc(inline)]
pub use crypto_request::CryptoRequest;
#[doc(inline)]
pub use digest_finish_request::DigestFinishRequest;
#[doc(inline)]
pub use digest_request::DigestRequest;
#[doc(inline)]
pub use digest_start_request::DigestStartRequest;
#[doc(inline)]
pub use digest_update_request::DigestUpdateRequest;
#[cfg(test)]
pub(crate) use key_info_types::parse_key_info;
use key_info_types::validate_key_info;
#[doc(inline)]
pub use key_info_types::{
    DerEncodedKeyValue, DsaKeyValue, KeyInfo, KeyInfoItem, KeyInfoReference, KeyValue,
    RetrievalMethod, RsaKeyValue, X509Data, X509DataItem, X509Digest,
};
#[doc(inline)]
pub use manifest_verification::{ManifestReference, ManifestVerification};
#[doc(inline)]
pub use sign::{
    Reference as SignReference, SigningOptions, sign, sign_and_insert, sign_and_insert_incremental,
    sign_incremental,
};
#[doc(inline)]
pub use sign_request::SignRequest;
#[doc(inline)]
pub use signature::Signature;
#[doc(inline)]
pub use signature_reference::SignatureReference;
#[doc(inline)]
pub use signature_step::SignatureStep;
#[cfg(feature = "std")]
#[doc(inline)]
pub use streaming::{ByteSigner, ByteVerifier, sign_bytes, sign_bytes_with_options};
#[doc(inline)]
pub use streaming::{
    EventSigner, EventVerifier, SignatureForStreaming, StreamReference, StreamVerification,
    sign_events, sign_reader,
};
#[doc(inline)]
pub use transform_budget::TransformBudget;
#[doc(inline)]
pub use verify::{
    SignedReference, Verification, verify, verify_all, verify_all_incremental,
    verify_all_incremental_with_options, verify_all_with_options, verify_first,
    verify_first_incremental, verify_first_incremental_with_options, verify_first_with_options,
    verify_incremental, verify_incremental_with_options, verify_with_options,
};
#[doc(inline)]
pub use verify_request::VerifyRequest;

#[cfg(test)]
mod test_crypto {
    use crate::Result;
    use crate::dom::Navigator;
    use crate::dsig::{CryptoRequest, SignatureStep, SigningOptions, Verification};
    use alloc::{string::String, vec::Vec};

    pub(super) trait CryptoProvider {
        fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>>;
        fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>>;
        fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool;
    }

    fn drive<'a, T: 'a>(mut step: SignatureStep<'a, T>, crypto: &dyn CryptoProvider) -> Result<T> {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return Ok(value),
                SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                    let value = crypto
                        .digest(request.algorithm(), request.data())
                        .ok_or_else(|| super::model::err("test digest failed"))?;
                    request.provide(value)?
                }
                SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                    let value = crypto
                        .sign(request.algorithm(), request.data())
                        .ok_or_else(|| super::model::err("test signing failed"))?;
                    request.provide(value)?
                }
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    let valid =
                        crypto.verify(request.algorithm(), request.data(), request.signature());
                    request.provide(valid)?
                }
                SignatureStep::Crypto(_) => {
                    return Err(super::model::err(
                        "unexpected incremental request in navigator tests",
                    ));
                }
            };
        }
    }

    pub(super) fn sign(
        doc: &(impl Navigator + ?Sized),
        options: &SigningOptions,
        crypto: &dyn CryptoProvider,
    ) -> Result<String> {
        Ok(drive(super::sign(doc, options.clone())?, crypto)?.to_xml())
    }

    pub(super) fn verify_first(
        doc: &(impl Navigator + ?Sized),
        crypto: &dyn CryptoProvider,
    ) -> Result<Verification> {
        drive(super::verify_first(doc)?, crypto)
    }
}
