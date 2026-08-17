//! Building an XML Signature 1.1 `ds:Signature` over a set of references.

use crate::dom::NodeSource;
use core::num::NonZeroUsize;

use crate::dom::{Document, Navigator, NavigatorExt, NodeHandle};
use crate::escape::{EscapeConfig, write_escaped};
use crate::{NodeKind, Result};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use core::fmt::Write as _;

use crate::dsig::crypto_request::Resume;
use crate::dsig::model::err;
use crate::dsig::verify::c14n_options;
use crate::dsig::{
    CanonicalizationMethod, CryptoRequest, DSIG_NS, DSIG11_NS, DigestMethod, DigestRequest,
    KeyInfo, KeyInfoItem, KeyValue, RetrievalMethod, SignRequest, Signature, SignatureMethod,
    SignatureReference, SignatureStep, TRANSFORM_ENVELOPED, X509Data, X509DataItem,
};
use crate::dsig::{base64_encode, base64_encode_into, digest_name};
use core::ops::Deref;

/// One reference to sign: a URI, a digest method, a canonicalization method, and an enveloped flag.
///
/// A reference names the content that a signature protects.
/// Create it with [`new`](Self::new), change it with the `with_*` methods, and pass it to
/// [`SigningOptions::with_references`].
/// The constructors only store the configuration. [`sign`] resolves the URI later.
///
/// The URI must point into the same document. [`sign`] supports these forms:
///
/// - `""`: The whole document, without comments.
/// - `"#id"`: The element with the ID `id`, without comments.
/// - `"#xpointer(/)"`: The whole document. Comments stay only if the canonicalization method keeps them.
/// - `"#xpointer(id('id'))"`: The element with the ID `id`. Comments stay only if the canonicalization
///   method keeps them.
///
/// An ID is the value of any attribute with the local name `id`, `Id`, `iD`, or `ID`, in any
/// namespace.
/// [`sign`] returns an error for an external URI, another `XPointer` form, an unknown ID, or an ID
/// that two elements share.
///
/// The enveloped-signature transform removes the signature element from the referenced content
/// before the digest.
/// Apply it when the signature goes inside the content that the reference covers.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{CanonicalizationMethod, DigestMethod, SignReference};
///
/// let reference = SignReference::new("#claim", DigestMethod::Sha256);
/// assert_eq!(reference.uri(), "#claim");
/// assert_eq!(reference.canonicalization_method(), CanonicalizationMethod::C14n10);
/// assert!(!reference.enveloped());
///
/// let whole_document = reference
///     .with_uri("")
///     .with_enveloped(true)
///     .with_canonicalization_method(CanonicalizationMethod::Exclusive);
/// assert_eq!(whole_document.uri(), "");
/// assert!(whole_document.enveloped());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Reference {
    uri: String,
    enveloped: bool,
    digest_method: DigestMethod,
    canonicalization: CanonicalizationMethod,
}

impl Reference {
    /// Creates a reference with a URI, a digest method, and inclusive Canonical XML 1.0 without comments.
    ///
    /// The enveloped-signature transform is off.
    #[must_use]
    pub fn new(uri: impl AsRef<str>, digest_method: DigestMethod) -> Self {
        Self {
            uri: uri.as_ref().into(),
            enveloped: false,
            digest_method,
            canonicalization: CanonicalizationMethod::C14n10,
        }
    }

    /// Returns the URI of the content to sign.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Sets the URI of the content to sign.
    ///
    /// The [type documentation](Self) lists the supported forms.
    #[must_use]
    pub fn with_uri(mut self, uri: impl AsRef<str>) -> Self {
        self.uri = uri.as_ref().into();
        self
    }

    /// Returns `true` if the reference applies the enveloped-signature transform.
    #[must_use]
    pub const fn enveloped(&self) -> bool {
        self.enveloped
    }

    /// Sets whether the reference applies the enveloped-signature transform.
    ///
    /// Apply it when the signature goes inside the content that the reference covers.
    #[must_use]
    pub const fn with_enveloped(mut self, enveloped: bool) -> Self {
        self.enveloped = enveloped;
        self
    }

    /// Returns the digest algorithm of this reference.
    #[must_use]
    pub const fn digest_method(&self) -> &DigestMethod {
        &self.digest_method
    }

    /// Sets the digest algorithm of this reference.
    ///
    /// The digest requests for this reference report the URI of this algorithm.
    #[must_use]
    pub fn with_digest_method(mut self, digest_method: DigestMethod) -> Self {
        self.digest_method = digest_method;
        self
    }

    /// Returns the canonicalization method for the referenced content.
    #[must_use]
    pub const fn canonicalization_method(&self) -> CanonicalizationMethod {
        self.canonicalization
    }

    /// Sets the canonicalization method for the referenced content.
    #[must_use]
    pub const fn with_canonicalization_method(
        mut self,
        canonicalization: CanonicalizationMethod,
    ) -> Self {
        self.canonicalization = canonicalization;
        self
    }
}

/// The algorithms, references, key information, and placement for a new signature.
///
/// [`new`](Self::new) sets the two required algorithms: the canonicalization method for
/// `SignedInfo` and the signature method.
/// `SignedInfo` is the part of the signature that lists the references and their digests.
/// Add at least one reference with [`with_references`](Self::with_references).
/// [`Default`] sets no algorithms, no references, no `KeyInfo`, and no placement.
/// That configuration is not complete, and it does not select algorithms for you.
/// The signing functions reject an incomplete configuration before they send a request.
///
/// The placement tells the signing functions where the signature will go.
/// With inclusive canonicalization, the canonical `SignedInfo` contains namespace declarations and
/// `xml:*` attributes from its ancestors.
/// Thus an inclusive method needs a declared placement:
/// [`with_signature_parent`](Self::with_signature_parent) or
/// [`with_detached_signature`](Self::with_detached_signature).
/// An exclusive method needs no placement.
/// [`sign_and_insert`] sets the parent for you.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{
///     CanonicalizationMethod, DigestMethod, SignatureMethod, SigningOptions, SignReference,
/// };
///
/// let options = SigningOptions::default()
///     .with_canonicalization_method(CanonicalizationMethod::Exclusive)
///     .with_signature_method(SignatureMethod::RsaSha256)
///     .with_references(vec![SignReference::new("#claim", DigestMethod::Sha256)])
///     .with_detached_signature();
/// assert_eq!(options.references()[0].uri(), "#claim");
/// assert!(options.detached_signature());
/// assert_eq!(options.signature_parent(), None);
/// // Pass the options to `sign`, then answer its cryptographic requests.
/// ```
///
/// A digest method cannot be a signature method. This code does not compile:
///
/// ```compile_fail,E0308
/// use exemel::dsig::{DigestMethod, SigningOptions};
/// let _ = SigningOptions::default().with_signature_method(DigestMethod::Sha256);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SigningOptions {
    canonicalization_method: Option<CanonicalizationMethod>,
    signature_method: Option<SignatureMethod>,
    references: Vec<Reference>,
    key_info: Option<KeyInfo>,
    placement: Option<Placement>,
    output_chunk_size: NonZeroUsize,
}

impl Default for SigningOptions {
    fn default() -> Self {
        Self {
            canonicalization_method: None,
            signature_method: None,
            references: Vec::new(),
            key_info: None,
            placement: None,
            output_chunk_size: crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Placement {
    Under(NodeHandle),
    Detached,
}

impl SigningOptions {
    /// Returns the largest number of bytes in one incremental digest update.
    ///
    /// The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Sets the largest number of bytes in one incremental digest update.
    ///
    /// Only [`sign_incremental`] and [`sign_and_insert_incremental`] use this value.
    #[must_use]
    pub const fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Creates options with the canonicalization method for `SignedInfo` and the signature method.
    ///
    /// Add at least one reference.
    /// With an inclusive canonicalization method, also declare a signature parent or a detached
    /// signature.
    /// [`Default`] leaves both algorithms unset.
    #[must_use]
    pub fn new(
        canonicalization_method: CanonicalizationMethod,
        signature_method: SignatureMethod,
    ) -> Self {
        Self::default()
            .with_canonicalization_method(canonicalization_method)
            .with_signature_method(signature_method)
    }

    /// Returns the canonicalization method for `SignedInfo`, or `None` if it is not set.
    #[must_use]
    pub const fn canonicalization_method(&self) -> Option<CanonicalizationMethod> {
        self.canonicalization_method
    }

    /// Sets the canonicalization method for `SignedInfo`.
    #[must_use]
    pub fn with_canonicalization_method(
        mut self,
        canonicalization_method: CanonicalizationMethod,
    ) -> Self {
        self.canonicalization_method = Some(canonicalization_method);
        self
    }

    /// Returns the signature method, or `None` if it is not set.
    #[must_use]
    pub const fn signature_method(&self) -> Option<&SignatureMethod> {
        self.signature_method.as_ref()
    }

    /// Sets the signature method.
    ///
    /// The [`SignRequest`] reports the URI of this method.
    #[must_use]
    pub fn with_signature_method(mut self, signature_method: SignatureMethod) -> Self {
        self.signature_method = Some(signature_method);
        self
    }

    /// Returns the references to sign.
    #[must_use]
    pub fn references(&self) -> &[Reference] {
        &self.references
    }

    /// Sets the references to sign.
    ///
    /// Signing requires between one and 1,024 references.
    #[must_use]
    pub fn with_references(mut self, references: impl IntoIterator<Item = Reference>) -> Self {
        self.references = references.into_iter().collect();
        self
    }

    /// Returns the `KeyInfo` to write after `SignatureValue`, if any.
    #[must_use]
    pub fn key_info(&self) -> Option<&KeyInfo> {
        self.key_info.as_ref()
    }

    /// Sets the `KeyInfo` to write after `SignatureValue`.
    ///
    /// Before the first request, signing makes sure that each DSA key has P and Q together, and Seed
    /// and `PgenCounter` together.
    /// It also makes sure that each `X509Data` has at least one entry and that each serial number is an
    /// integer.
    /// It does not check key strength or trust.
    #[must_use]
    pub fn with_key_info(mut self, key_info: Option<KeyInfo>) -> Self {
        self.key_info = key_info;
        self
    }

    /// Declares that you will insert the signature as a child of `parent`.
    ///
    /// `parent` must be a connected element in the navigator that you later pass to [`sign`].
    /// A node from another source is a programming error.
    /// Whether the navigator detects such a node depends on the navigator.
    #[must_use]
    pub const fn with_signature_parent(mut self, parent: NodeHandle) -> Self {
        self.placement = Some(Placement::Under(parent));
        self
    }

    /// Declares that the signature will stand alone and inherit no context.
    #[must_use]
    pub const fn with_detached_signature(mut self) -> Self {
        self.placement = Some(Placement::Detached);
        self
    }

    /// Returns the declared parent, or `None` for a detached or undeclared placement.
    #[must_use]
    pub const fn signature_parent(&self) -> Option<NodeHandle> {
        match self.placement {
            Some(Placement::Under(parent)) => Some(parent),
            _ => None,
        }
    }

    /// Returns `true` if the declared placement is detached.
    #[must_use]
    pub const fn detached_signature(&self) -> bool {
        matches!(self.placement, Some(Placement::Detached))
    }

    /// The `SignedInfo` canonicalization method, which every signing path requires.
    fn required_canonicalization_method(&self) -> Result<CanonicalizationMethod> {
        self.canonicalization_method
            .ok_or_else(|| err("sign requires a canonicalization method"))
    }

    /// The `SignedInfo` canonicalization and signature methods, which every signing path requires.
    pub(super) fn signed_info_methods(&self) -> Result<(CanonicalizationMethod, &SignatureMethod)> {
        let canonicalization = self.required_canonicalization_method()?;
        let signature = self
            .signature_method
            .as_ref()
            .ok_or_else(|| err("sign requires a signature method"))?;
        Ok((canonicalization, signature))
    }
}

/// Escape `s` into `out` as a canonical XML attribute value.
///
/// Use Canonical XML rules and the shared table, not general XML rules or a local table.
/// This function emits `SignedInfo` and signs it as written.
/// Any difference from its canonical form produces a signature that other implementations cannot verify.
/// In particular, `>` stays literal in an attribute value, and tab/LF/CR become hexadecimal character references.
/// Literal whitespace is legal, but a parser normalizes it to spaces in attribute values.
/// Leaving it raw makes the parsed signature contain algorithm URIs different from those signed.
fn escape_attr(s: &str, out: &mut String) {
    let _ = write_escaped(out, s, EscapeConfig::C14N_ATTR);
}

/// Escape `s` into `out` as canonical XML character data.
fn escape_text(s: &str, out: &mut String) {
    let _ = write_escaped(out, s, EscapeConfig::C14N_TEXT);
}

/// Compute the canonical bytes of a reference at signing time.
/// No signature exists to remove, so the enveloped transform does nothing here.
/// Record it in the emitted `Transforms` so verification excludes the inserted `Signature`.
fn signing_octets(
    doc: &(impl Navigator + ?Sized),
    ids: &crate::dsig::model::IdIndex,
    reference: &Reference,
) -> Result<Vec<u8>> {
    let (node, opts) = signing_input(doc, ids, reference)?;
    super::verify::canonical_octets(
        opts.signature_subtree(crate::dom::NodeRef::new(doc, node)),
        None,
    )
}

fn signing_input(
    doc: &(impl Navigator + ?Sized),
    ids: &crate::dsig::model::IdIndex,
    reference: &Reference,
) -> Result<(NodeHandle, crate::c14n::CanonicalizationEngine)> {
    let Some((node, form_keeps_comments)) =
        crate::dsig::model::same_document_reference(doc, ids, &reference.uri)?
    else {
        return Err(crate::Error::unsupported_feature(crate::Position::START)
            .with_context("external Reference URIs are not supported"));
    };
    // Comment retention is the *conjunction* of the reference form and the algorithm: a
    // `#WithComments` algorithm cannot reintroduce comments that a null or bare-name reference
    // already excluded from the node-set. Taking the algorithm alone digests comments the verifier
    // will not, producing a signature this crate rejects as its own.
    let opts =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "CanonicalizationMethod is a closed enum; c14n_options accepts every variant URI.")]
    c14n_options(reference.canonicalization.as_str())?;
    let keep = opts.comments() && form_keeps_comments;
    let opts = opts.with_comments(keep);
    Ok((node, opts))
}

/// Build the `ds:SignedInfo` XML with `xmlns:ds` declared on the element.
pub(super) fn build_signed_info(options: &SigningOptions, digests: &[Vec<u8>]) -> Result<String> {
    let (canonicalization, signature) = options.signed_info_methods()?;
    let mut s = String::new();
    s.push_str("<ds:SignedInfo xmlns:ds=\"");
    s.push_str(DSIG_NS);
    s.push_str("\"><ds:CanonicalizationMethod Algorithm=\"");
    escape_attr(canonicalization.as_str(), &mut s);
    s.push_str("\"></ds:CanonicalizationMethod><ds:SignatureMethod Algorithm=\"");
    escape_attr(signature.as_str(), &mut s);
    s.push_str("\"></ds:SignatureMethod>");
    for (reference, digest) in options.references.iter().zip(digests) {
        s.push_str("<ds:Reference URI=\"");
        escape_attr(&reference.uri, &mut s);
        s.push_str("\"><ds:Transforms>");
        if reference.enveloped {
            s.push_str("<ds:Transform Algorithm=\"");
            escape_attr(TRANSFORM_ENVELOPED, &mut s);
            s.push_str("\"></ds:Transform>");
        }
        s.push_str("<ds:Transform Algorithm=\"");
        escape_attr(reference.canonicalization_method().as_str(), &mut s);
        s.push_str("\"></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm=\"");
        escape_attr(reference.digest_method().as_str(), &mut s);
        s.push_str("\"></ds:DigestMethod><ds:DigestValue>");
        base64_encode_into(digest, &mut s);
        s.push_str("</ds:DigestValue></ds:Reference>");
    }
    s.push_str("</ds:SignedInfo>");
    Ok(s)
}

fn signed_info_octets<'a>(
    doc: &(impl Navigator + ?Sized),
    options: &SigningOptions,
    signed_info_xml: &'a str,
) -> Result<Cow<'a, [u8]>> {
    if matches!(
        options.canonicalization_method,
        Some(CanonicalizationMethod::Exclusive | CanonicalizationMethod::ExclusiveComments)
    ) {
        return Ok(Cow::Borrowed(signed_info_xml.as_bytes()));
    }

    match options.placement.expect(
        "signing entry points require a placement for inclusive SignedInfo canonicalization",
    ) {
        Placement::Detached => Ok(Cow::Borrowed(signed_info_xml.as_bytes())),
        Placement::Under(parent) => {
            let method = options.required_canonicalization_method()?;
            let opts =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "c14n_options accepts every closed CanonicalizationMethod enum variant.")]
            c14n_options(method.as_str())?;
            // The built content is already canonical, so only the start tag changes: as the apex,
            // it renders the namespaces and `xml:*` attributes that it inherits from the parent.
            let (_, content) = signed_info_xml
                .split_once('>')
                .expect("build_signed_info writes the SignedInfo start tag");
            let mut octets = String::with_capacity(signed_info_xml.len());
            opts.signature_new_child_start_tag(
                crate::dom::NodeRef::new(doc, parent),
                ("ds", "SignedInfo"),
                DSIG_NS,
                &mut octets,
            );
            octets.push_str(content);
            Ok(Cow::Owned(octets.into_bytes()))
        }
    }
}

fn build_key_info(key_info: &KeyInfo) -> Option<String> {
    if key_info.is_empty() {
        return None;
    }

    let mut s = String::new();
    s.push_str("<ds:KeyInfo xmlns:dsig11=\"");
    s.push_str(DSIG11_NS);
    s.push_str("\">");
    for item in key_info.items() {
        match item {
            KeyInfoItem::KeyName(name) => {
                s.push_str("<ds:KeyName>");
                escape_text(name, &mut s);
                s.push_str("</ds:KeyName>");
            }
            KeyInfoItem::KeyValue(value) => build_key_value(value, &mut s),
            KeyInfoItem::RetrievalMethod(value) => build_retrieval_method(value, &mut s),
            KeyInfoItem::X509Data(value) => build_x509_data(value, &mut s),
            KeyInfoItem::DerEncodedKeyValue(value) => {
                s.push_str("<dsig11:DEREncodedKeyValue>");
                s.push_str(&base64_encode(value.der()));
                s.push_str("</dsig11:DEREncodedKeyValue>");
            }
            KeyInfoItem::KeyInfoReference(value) => {
                s.push_str("<dsig11:KeyInfoReference URI=\"");
                escape_attr(value.uri(), &mut s);
                s.push_str("\"></dsig11:KeyInfoReference>");
            }
        }
    }
    s.push_str("</ds:KeyInfo>");
    Some(s)
}

/// Append a `ds:` element whose content is the base64 of `data`.
fn binary_element(local: &str, data: &[u8], s: &mut String) {
    s.push_str("<ds:");
    s.push_str(local);
    s.push('>');
    s.push_str(&base64_encode(data));
    s.push_str("</ds:");
    s.push_str(local);
    s.push('>');
}

/// Append a `ds:` element whose content is `data`, if present.
fn optional_binary_element(local: &str, data: Option<&[u8]>, s: &mut String) {
    if let Some(data) = data {
        binary_element(local, data, s);
    }
}

fn build_key_value(value: &KeyValue, s: &mut String) {
    s.push_str("<ds:KeyValue>");
    match value {
        KeyValue::Rsa(rsa) => {
            s.push_str("<ds:RSAKeyValue>");
            binary_element("Modulus", rsa.modulus(), s);
            binary_element("Exponent", rsa.exponent(), s);
            s.push_str("</ds:RSAKeyValue>");
        }
        KeyValue::Dsa(dsa) => {
            s.push_str("<ds:DSAKeyValue>");
            // The schema fixes this order, and P/Q/G, Seed/PgenCounter are each all-or-nothing.
            optional_binary_element("P", dsa.p(), s);
            optional_binary_element("Q", dsa.q(), s);
            optional_binary_element("G", dsa.g(), s);
            binary_element("Y", dsa.y(), s);
            optional_binary_element("J", dsa.j(), s);
            optional_binary_element("Seed", dsa.seed(), s);
            optional_binary_element("PgenCounter", dsa.pgen_counter(), s);
            s.push_str("</ds:DSAKeyValue>");
        }
    }
    s.push_str("</ds:KeyValue>");
}

fn build_retrieval_method(value: &RetrievalMethod, s: &mut String) {
    s.push_str("<ds:RetrievalMethod URI=\"");
    escape_attr(value.uri(), s);
    s.push('"');
    if let Some(type_uri) = value.type_uri() {
        s.push_str(" Type=\"");
        escape_attr(type_uri, s);
        s.push('"');
    }
    s.push('>');
    if !value.transforms().is_empty() {
        s.push_str("<ds:Transforms>");
        for algorithm in value.transforms() {
            s.push_str("<ds:Transform Algorithm=\"");
            escape_attr(algorithm, s);
            s.push_str("\"></ds:Transform>");
        }
        s.push_str("</ds:Transforms>");
    }
    s.push_str("</ds:RetrievalMethod>");
}

fn build_x509_data(value: &X509Data, s: &mut String) {
    s.push_str("<ds:X509Data>");
    for item in value.items() {
        match item {
            X509DataItem::IssuerSerial {
                issuer_name,
                serial_number,
            } => {
                s.push_str("<ds:X509IssuerSerial><ds:X509IssuerName>");
                escape_text(issuer_name, s);
                s.push_str("</ds:X509IssuerName><ds:X509SerialNumber>");
                escape_text(serial_number, s);
                s.push_str("</ds:X509SerialNumber></ds:X509IssuerSerial>");
            }
            X509DataItem::SubjectKeyIdentifier(ski) => binary_element("X509SKI", ski, s),
            X509DataItem::SubjectName(name) => {
                s.push_str("<ds:X509SubjectName>");
                escape_text(name, s);
                s.push_str("</ds:X509SubjectName>");
            }
            X509DataItem::Certificate(der) => binary_element("X509Certificate", der, s),
            X509DataItem::Crl(der) => binary_element("X509CRL", der, s),
            X509DataItem::Digest(digest) => {
                s.push_str("<dsig11:X509Digest Algorithm=\"");
                escape_attr(digest.algorithm().as_str(), s);
                s.push_str("\">");
                s.push_str(&base64_encode(digest.digest()));
                s.push_str("</dsig11:X509Digest>");
            }
        }
    }
    s.push_str("</ds:X509Data>");
}

/// Signs the references in `options` and returns a [`Signature`] that you can store or insert.
///
/// `sign` sends one [`DigestRequest`] for each reference, in order.
/// Then it sends one [`SignRequest`] for the canonical `SignedInfo`.
/// It does not change `doc`, and the returned [`Signature`] does not borrow it.
/// Store the signature separately, or insert its XML at the declared placement.
/// To sign and insert in one step, use [`sign_and_insert`].
///
/// With an inclusive `SignedInfo` canonicalization method, declare the placement with
/// [`SigningOptions::with_signature_parent`] or [`SigningOptions::with_detached_signature`].
/// Then the signed bytes match the context of the final element.
/// `doc` can be any navigator, including a `ReadOnlyDocument` with the `readonly-dom` feature.
///
/// # Examples
///
/// Two references produce two digest requests, then one sign request:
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
/// use exemel::dsig::{self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SignatureStep, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order><a Id='a'/><b Id='b'/></order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method).with_references(vec![
///     SignReference::new("#a", DigestMethod::from_uri(SHA1)),
///     SignReference::new("#b", DigestMethod::from_uri(SHA1)),
/// ]);
/// let (mut crypto, mut kinds) = (Crypto::default(), Vec::new());
/// let mut step = dsig::sign(&doc, options)?;
/// let signature = loop {
///     step = match step {
///         SignatureStep::Crypto(request) => {
///             kinds.push(if matches!(request, CryptoRequest::Sign(_)) { "sign" } else { "digest" });
///             crypto.answer(request)?
///         }
///         SignatureStep::Complete(signature) => break signature,
///     };
/// };
/// assert_eq!(kinds, ["digest", "digest", "sign"]);
/// assert!(signature.to_xml().starts_with("<ds:Signature"));
/// # Ok(())
/// # }
/// ```
///
/// An inclusive `SignedInfo` method without a placement is an error:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
/// let options = SigningOptions::new(CanonicalizationMethod::C14n10, SignatureMethod::RsaSha256)
///     .with_references(vec![SignReference::new("", DigestMethod::Sha256).with_enveloped(true)]);
/// assert!(dsig::sign(&doc, options.clone()).is_err());
/// assert!(dsig::sign(&doc, options.with_detached_signature()).is_ok());
/// # Ok(())
/// # }
/// ```
///
/// The source stays borrowed while a request is pending. This code does not compile:
///
/// ```compile_fail
/// use exemel::dom::Document;
/// use exemel::dsig::{sign, SigningOptions};
/// let mut doc = Document::new().unwrap();
/// let step = sign(&doc, SigningOptions::default());
/// doc.create_element("changed");
/// drop(step);
/// ```
///
/// # Errors
///
/// Returns an error before the first request in these cases:
///
/// - The options have no reference, no canonicalization method, or no signature method.
/// - The `SignedInfo` method is inclusive, and the options declare no placement.
/// - The declared parent is not a connected element in `doc`.
/// - The `KeyInfo` breaks one of the structure rules of [`SigningOptions::with_key_info`].
///
/// It also returns an error if a reference URI is external, unsupported, unknown, or ambiguous.
/// If your code answers a request with an error, `sign` returns that error.
pub fn sign(
    doc: &(impl Navigator + ?Sized),
    options: SigningOptions,
) -> Result<SignatureStep<'_, Signature>> {
    validate_options(doc, &options)?;
    let digests = Vec::with_capacity(options.references.len());
    advance_signing(Box::new(Signing {
        doc,
        options,
        ids: crate::dsig::model::IdIndex::new(),
        digests,
        finish: |_, signature| Ok(signature),
    }))
}

/// Signs like [`sign`], but hashes each reference in chunks with buffer memory that you supply.
///
/// For each reference, the operation sends these requests:
///
/// - One [`DigestStartRequest`](crate::dsig::DigestStartRequest).
/// - One [`DigestUpdateRequest`](crate::dsig::DigestUpdateRequest) for each chunk.
/// - One [`DigestFinishRequest`](crate::dsig::DigestFinishRequest).
///
/// Each chunk has at most [`SigningOptions::output_chunk_size`] bytes, 65,536 by default.
/// Then the operation sends one [`SignRequest`] for `SignedInfo`.
/// The digest ID of each reference is its position in the reference list.
/// [`sign`] asks for complete digests instead.
///
/// Your code owns the digest contexts.
/// It must release them if the operation fails or if you drop it before the end.
/// The operation takes `options` and borrows `doc` and `memory` until it completes or you drop it.
/// `memory` supplies the buffers for the canonical output.
///
/// # Examples
///
/// Both signing functions produce the same digest:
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
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order Id='o1'>12</order>"))?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
/// let mut crypto = Crypto::default();
/// let memory = GlobalPool::new();
/// let chunked = crypto.drive(dsig::sign_incremental(&doc, options.clone(), &memory)?)?;
/// let complete = crypto.drive(dsig::sign(&doc, options)?)?;
/// assert_eq!(chunked.references()[0].digest_value(), complete.references()[0].digest_value());
/// assert_eq!(chunked.to_xml(), complete.to_xml());
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the same errors as [`sign`].
/// Canonicalization can also fail after a digest context starts.
pub fn sign_incremental<'a>(
    doc: &'a (impl Navigator + ?Sized),
    options: SigningOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Signature>> {
    validate_options(doc, &options)?;
    super::navigator_crypto::start(move |exchange| async move {
        let (_, signature) = incremental_signing(
            doc,
            options,
            crate::dsig::model::IdIndex::new(),
            memory,
            &exchange,
        )
        .await?;
        Ok(signature)
    })
}

async fn incremental_signing<D>(
    doc: D,
    options: SigningOptions,
    ids: crate::dsig::model::IdIndex,
    memory: &(dyn Memory + Sync),
    exchange: &super::navigator_crypto::Exchange,
) -> Result<(D, Signature)>
where
    D: Deref,
    D::Target: Navigator,
{
    let mut digests = Vec::with_capacity(options.references.len());
    for (id, reference) in options.references.iter().enumerate() {
        let (node, engine) = signing_input(&*doc, &ids, reference)?;
        let digest =
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="This canonical_digest has no meter and its chunks use the Unobserved subtree walker: observer open/leaf always return Ok and ChunkOutput writes are infallible. CryptoRequest::fail aborts the Driver without resuming this future, so it cannot produce Err here.")]
        exchange
            .canonical_digest(
                String::from(reference.digest_method().as_str()),
                id,
                engine
                    .with_output_chunk_size(options.output_chunk_size())
                    .canonicalize_subtree(crate::dom::NodeRef::new(&*doc, node), memory),
                None,
            )
            .await?;
        if digest.is_empty() {
            return Err(err("digest provider returned empty digest"));
        }
        digests.push(digest);
    }
    let signed_info_xml =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both production entry points validate the same owned methods before starting this operation; references and methods remain immutable while digest requests run.")]
    build_signed_info(&options, &digests)?;
    let octets =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The same owned options have validated methods and placement; signed_info_octets now only borrows bytes or renders an inherited start tag without fallible document construction.")]
    signed_info_octets(&*doc, &options, &signed_info_xml)?.into_owned();
    let algorithm = String::from(
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "build_signed_info has just checked the required methods of these unchanged owned options.")]
        options.signed_info_methods()?.1.as_str(),
    );
    let value = exchange.sign(algorithm, octets).await;
    Ok((
        doc,
        signature_from_parts(options, digests, signed_info_xml, value)?,
    ))
}

pub(super) fn validate_xml_chars(value: &str) -> Result<()> {
    if !value.chars().all(crate::chars::is_xml_char_10) {
        return Err(err(
            "signing metadata contains characters forbidden in XML 1.0",
        ));
    }
    Ok(())
}

fn validate_options(doc: &(impl Navigator + ?Sized), options: &SigningOptions) -> Result<()> {
    if options.references.is_empty() {
        return Err(err("sign requires at least one reference"));
    }
    super::model::check_reference_count(options.references.len() - 1)?;
    let (canonicalization, signature_method) = options.signed_info_methods()?;
    validate_xml_chars(signature_method.as_str())?;
    for reference in &options.references {
        validate_xml_chars(reference.uri())?;
        validate_xml_chars(reference.digest_method().as_str())?;
    }
    if !matches!(
        canonicalization,
        CanonicalizationMethod::Exclusive | CanonicalizationMethod::ExclusiveComments
    ) && options.placement.is_none()
    {
        return Err(err(
            "inclusive SignedInfo canonicalization requires setting the signature parent or using exclusive canonicalization",
        ));
    }
    if let Some(Placement::Under(parent)) = options.placement {
        validate_parent(
            NavigatorExt::node(doc, parent)
                .map_err(|_invalid_parent| invalid_signature_parent())?,
        )?;
    }
    if let Some(key_info) = &options.key_info {
        validate_key_info(key_info)?;
    }
    Ok(())
}

fn validate_key_info(key_info: &KeyInfo) -> Result<()> {
    for item in key_info {
        match item {
            KeyInfoItem::KeyName(name) => validate_xml_chars(name)?,
            KeyInfoItem::KeyValue(KeyValue::Dsa(key)) => {
                if key.p().is_some() != key.q().is_some() {
                    return Err(err("DSAKeyValue requires P and Q together"));
                }
                if key.seed().is_some() != key.pgen_counter().is_some() {
                    return Err(err("DSAKeyValue requires Seed and PgenCounter together"));
                }
            }
            KeyInfoItem::RetrievalMethod(rm) => {
                validate_xml_chars(rm.uri())?;
                if let Some(type_uri) = rm.type_uri() {
                    validate_xml_chars(type_uri)?;
                }
                for algorithm in rm.transforms() {
                    validate_xml_chars(algorithm)?;
                }
            }
            KeyInfoItem::X509Data(data) => {
                if data.items().is_empty() {
                    return Err(err("X509Data requires at least one entry"));
                }
                for entry in data {
                    match entry {
                        X509DataItem::IssuerSerial {
                            issuer_name,
                            serial_number,
                        } => {
                            validate_xml_chars(issuer_name)?;
                            let value = serial_number.trim_matches(
                                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "trim_matches treats this character array as a membership predicate, not an ordered sequence")]
                                [' ', '\t', '\r', '\n'],
                            );
                            let digits = value
                                .strip_prefix(
                                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "strip_prefix matches one character belonging to the array; reversing it preserves membership")]
                                    ['+', '-'],
                                )
                                .unwrap_or(value);
                            if digits.is_empty()
                                || !digits.bytes().all(|byte| byte.is_ascii_digit())
                            {
                                return Err(err("X509SerialNumber must be an integer"));
                            }
                        }
                        X509DataItem::SubjectName(name) => validate_xml_chars(name)?,
                        X509DataItem::Digest(digest) => {
                            validate_xml_chars(digest.algorithm().as_str())?;
                        }
                        X509DataItem::SubjectKeyIdentifier(_)
                        | X509DataItem::Certificate(_)
                        | X509DataItem::Crl(_) => {}
                    }
                }
            }
            KeyInfoItem::KeyInfoReference(reference) => validate_xml_chars(reference.uri())?,
            KeyInfoItem::KeyValue(KeyValue::Rsa(_)) | KeyInfoItem::DerEncodedKeyValue(_) => {}
        }
    }
    Ok(())
}

fn validate_parent(parent: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> Result<()> {
    let doc = parent.document();
    let root = crate::dom::NodeRef::from_position(doc, doc.storage_root());
    if parent.root_of() != root || parent.kind() != NodeKind::Element {
        return Err(invalid_signature_parent());
    }
    Ok(())
}

fn invalid_signature_parent() -> crate::Error {
    err("signature parent must be a connected element in the source navigator")
}

/// A signing operation that has the digests of the first `digests.len()` references.
struct Signing<D, F> {
    doc: D,
    options: SigningOptions,
    ids: crate::dsig::model::IdIndex,
    digests: Vec<Vec<u8>>,
    finish: F,
}

impl<'a, D, F, T: 'a> Resume<'a, Vec<u8>, T> for Signing<D, F>
where
    D: Deref + Send + 'a,
    D::Target: Navigator,
    F: FnOnce(D, Signature) -> Result<T> + Send + 'a,
{
    fn resume(mut self: Box<Self>, response: Vec<u8>) -> Result<SignatureStep<'a, T>> {
        if response.is_empty() {
            return Err(err("digest provider returned empty digest"));
        }
        // #[gamma::skip(stmt.delete_call, tag="timeout", reason="Dec10 5e30fbb26798 never records a digest and requests it repeatedly.")]
        self.digests.push(response);
        advance_signing(self)
    }
}

fn advance_signing<'a, D, F, T: 'a>(state: Box<Signing<D, F>>) -> Result<SignatureStep<'a, T>>
where
    D: Deref + Send + 'a,
    D::Target: Navigator,
    F: FnOnce(D, Signature) -> Result<T> + Send + 'a,
{
    if let Some(reference) = state.options.references.get(state.digests.len()) {
        let octets = signing_octets(&*state.doc, &state.ids, reference)?;
        let algorithm = digest_name(reference.digest_method().as_str());
        return Ok(SignatureStep::Crypto(CryptoRequest::Digest(
            DigestRequest::resuming(algorithm, octets, state),
        )));
    }
    let Signing {
        doc,
        options,
        digests,
        finish,
        ..
    } = *state;
    let signed_info_xml =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "advance_signing owns validated methods and complete digests; its continuation only appends digest bytes.")]
    build_signed_info(&options, &digests)?;
    let octets =
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "SignedInfo construction checked the same methods; validated placement remains unchanged in this exclusively borrowed document.")]
    signed_info_octets(&*doc, &options, &signed_info_xml)?.into_owned();
    let algorithm = String::from(
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "build_signed_info just checked the same immutable options' required methods.")]
        options.signed_info_methods()?.1.as_str(),
    );
    Ok(SignatureStep::Crypto(CryptoRequest::Sign(
        SignRequest::new(
            algorithm,
            octets,
            Box::new(move |value| {
                let signature = signature_from_parts(options, digests, signed_info_xml, value)?;
                Ok(SignatureStep::Complete(finish(doc, signature)?))
            }),
        ),
    )))
}

pub(super) fn signature_from_parts(
    options: SigningOptions,
    digests: Vec<Vec<u8>>,
    signed_info_xml: String,
    signature: Vec<u8>,
) -> Result<Signature> {
    if signature.is_empty() {
        return Err(err("signature provider returned empty signature"));
    }
    if digests.iter().any(Vec::is_empty) {
        return Err(err("digest provider returned empty digest"));
    }
    let mut prefix = String::new();
    let _ = write!(prefix, "<ds:Signature xmlns:ds=\"{DSIG_NS}\">");
    let mut out = signed_info_xml;
    out.insert_str(0, &prefix);
    out.push_str("<ds:SignatureValue>");
    out.push_str(&base64_encode(&signature));
    out.push_str("</ds:SignatureValue>");
    if let Some(key_info_xml) = options.key_info.as_ref().and_then(build_key_info) {
        out.push_str(&key_info_xml);
    }
    out.push_str("</ds:Signature>");
    let (canonicalization, method) = options.signed_info_methods()?;
    let method = method.clone();
    if options.references.len() != digests.len() {
        return Err(err("signature reference and digest counts differ"));
    }
    let references = options
        .references
        .into_iter()
        .zip(digests)
        .map(|(reference, digest)| SignatureReference::new(reference, digest))
        .collect();
    Ok(Signature::new(
        canonicalization,
        method,
        references,
        signature,
        options.key_info,
        out,
    ))
}

/// Signs the references and appends the signature as the last child of `parent`.
///
/// The function returns the handle of the new `ds:Signature` element.
/// It borrows the document exclusively until it completes or you drop it.
/// It changes the document only after your final answer succeeds.
/// An error or a dropped request leaves the document unchanged.
///
/// The real parent decides the inherited namespaces and `xml:*` context.
/// Thus the function sets the placement for you, and a different declared placement is an error.
/// A reference whose content contains `parent` must apply the enveloped-signature transform.
/// `parent` must be a connected element in this document.
/// Node handles follow the ownership rules of [`NodeHandle`] in every build.
///
/// # Examples
///
/// Sign the whole document and put the signature inside the root element:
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
/// use exemel::dom::{Document, ElementHandle};
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let whole = SignReference::new("", DigestMethod::from_uri(SHA1));
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![whole.clone()]);
/// assert!(dsig::sign_and_insert(&mut doc, root, options.clone()).is_err());
///
/// let options = options.with_references(vec![whole.with_enveloped(true)]);
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
/// let node = doc.resolve(signature)?;
/// assert_eq!(node.local_name(), Some("Signature"));
/// assert_eq!(node.parent().map(|parent| parent.handle()), Some(root));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the errors of [`sign`], and an error in these cases:
///
/// - `parent` is not a connected element in `doc`.
/// - The options declare a different placement.
/// - A reference contains `parent` and does not apply the enveloped-signature transform.
/// - The signature XML does not parse, or the document has no space for its nodes.
pub fn sign_and_insert<'a>(
    doc: &'a mut Document,
    parent: NodeHandle,
    options: SigningOptions,
) -> Result<SignatureStep<'a, NodeHandle>> {
    let (options, ids) = insertion_options(
        NavigatorExt::node(doc, parent).map_err(|_invalid_parent| invalid_signature_parent())?,
        options,
    )?;
    let digests = Vec::with_capacity(options.references.len());
    advance_signing(Box::new(Signing {
        doc,
        options,
        ids,
        digests,
        finish: move |doc: &'a mut Document, signature| insert_signature(doc, parent, &signature),
    }))
}

/// Signs with chunked digests like [`sign_incremental`] and inserts like [`sign_and_insert`].
///
/// An error or a dropped request leaves the document unchanged.
/// The insertion happens only after the final answer.
/// The exclusive borrow prevents changes to the document while a request is pending.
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
/// use exemel::dom::{Document, ElementHandle};
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference]);
/// let (mut crypto, memory) = (Crypto::default(), GlobalPool::new());
/// crypto.drive(dsig::sign_and_insert_incremental(&mut doc, root, options, &memory)?)?;
/// let verdict = crypto.drive(dsig::verify_first_incremental(&doc, &memory)?)?;
/// assert!(verdict.is_valid() && verdict.covers(root));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the same errors as [`sign_and_insert`].
/// Canonicalization can also fail after a digest context starts.
pub fn sign_and_insert_incremental<'a>(
    doc: &'a mut Document,
    parent: NodeHandle,
    options: SigningOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, NodeHandle>> {
    let (options, ids) = insertion_options(
        NavigatorExt::node(doc, parent).map_err(|_invalid_parent| invalid_signature_parent())?,
        options,
    )?;
    super::navigator_crypto::start(move |exchange| async move {
        let (doc, signature) = incremental_signing(doc, options, ids, memory, &exchange).await?;
        insert_signature(doc, parent, &signature)
    })
}

fn insertion_options(
    parent_ref: crate::dom::NodeRef<'_, Document>,
    options: SigningOptions,
) -> Result<(SigningOptions, crate::dsig::model::IdIndex)> {
    let doc = parent_ref.document();
    let parent = parent_ref.handle();
    validate_parent(parent_ref)?;
    if options
        .placement
        .is_some_and(|placement| placement != Placement::Under(parent))
    {
        return Err(err(
            "declared signature placement conflicts with the insertion parent",
        ));
    }
    let options = options.with_signature_parent(parent);
    validate_options(doc, &options)?;
    let ids = crate::dsig::model::IdIndex::new();
    for reference in &options.references {
        let Some((anchor, _)) =
            crate::dsig::model::same_document_reference(doc, &ids, reference.uri())?
        else {
            return Err(crate::Error::unsupported_feature(crate::Position::START)
                .with_context("external Reference URIs are not supported"));
        };
        if !reference.enveloped()
            && (anchor == parent || parent_ref.ancestors().any(|node| node.handle() == anchor))
        {
            return Err(err(
                "a reference containing the insertion parent requires the enveloped transform",
            ));
        }
    }
    Ok((options, ids))
}

fn insert_signature(
    doc: &mut Document,
    parent: NodeHandle,
    signature: &Signature,
) -> Result<NodeHandle> {
    // append_parsed can fail after mutation; parse in a separate small arena before committing.
    let staged = Document::parse_str_internal(signature.to_xml())?;
    let staged_element = staged
        .document_element()
        .expect("Signature::to_xml writes one ds:Signature root element");
    let base = doc.nodes.len();
    doc.append_document(&staged)?;
    // The copy keeps the staged arena order after `base`, and its capacity check keeps every
    // copied index below `u32::MAX`.
    let child = doc.node_handle(
        u32::try_from(base + staged_element.as_node().position())
            .expect("append_document keeps the node arena within u32 indices"),
    );
    doc.append_child(parent, child);
    Ok(child)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::assertions_on_result_states, reason = "test code")]
    #![expect(clippy::unwrap_used, reason = "test code")]
    use crate::c14n::test_support::CollectCanonicalization as _;

    use super::*;
    use crate::dsig::{
        C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
        C14N_EXCLUSIVE_COMMENTS,
    };
    use crate::stream::adapters::StringEventReader;
    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn signature_helpers_return_missing_method_and_reference_errors_without_unwinding() {
        let document = Document::parse_str_internal("<r/>").unwrap();
        let root = document.document_element().unwrap().as_node();
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("#missing", DigestMethod::Sha256)]);
        assert_eq!(
            insertion_options(root, options).err().unwrap().context(),
            Some("Reference URI fragment does not match any element id"),
        );
        for options in [
            SigningOptions::default(),
            SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::Exclusive),
        ] {
            let error =
                signature_from_parts(options.clone(), Vec::new(), "<SignedInfo/>".into(), vec![1])
                    .err()
                    .unwrap();
            assert_eq!(
                error.context(),
                Some(if options.canonicalization_method.is_none() {
                    "sign requires a canonicalization method"
                } else {
                    "sign requires a signature method"
                })
            );
        }
        let options = SigningOptions::default().with_signature_parent(root.handle());
        assert_eq!(
            signed_info_octets(&document, &options, "<ds:SignedInfo></ds:SignedInfo>")
                .unwrap_err()
                .context(),
            Some("sign requires a canonicalization method"),
        );
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected crypto requests fail this regression"
    )]
    fn incremental_signing_returns_crypto_failures_without_panicking_or_inserting_a_signature() {
        fn reject<T>(step: SignatureStep<'_, T>) -> crate::Error {
            let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = step else {
                panic!("streamed canonical digest must start before signing");
            };
            request
                .fail(
                    crate::Error::cancelled(crate::Position::START)
                        .with_context("remote digest refused"),
                )
                .err()
                .expect("crypto failure must propagate through the operation")
        }
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut document =
            Document::parse_str_internal("<r><payload xml:id='payload'>text</payload></r>")
                .unwrap();
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("#payload", DigestMethod::Sha256)]);
        assert_eq!(
            reject(sign_incremental(&document, options.clone(), &memory).unwrap()).context(),
            Some("remote digest refused")
        );
        let root = document.document_element_handle().unwrap().as_node();
        assert_eq!(
            reject(sign_and_insert_incremental(&mut document, root, options, &memory).unwrap())
                .context(),
            Some("remote digest refused")
        );
        assert_eq!(
            document.to_xml_string().unwrap(),
            "<r><payload xml:id=\"payload\">text</payload></r>"
        );
    }

    #[test]
    fn incremental_signing_reports_an_unresolvable_reference_before_requesting_crypto() {
        let document = Document::parse_str_internal("<r/>").unwrap();
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("#missing", DigestMethod::Sha256)]);
        let memory = bytesbuf::mem::GlobalPool::new();
        let document_ref = &document;
        let memory_ref = &memory;
        let result = super::super::navigator_crypto::start(move |exchange| async move {
            incremental_signing(
                document_ref,
                options,
                crate::dsig::model::IdIndex::new(),
                memory_ref,
                &exchange,
            )
            .await
            .map(|(_, signature)| signature)
        });
        assert_eq!(
            result.err().unwrap().context(),
            Some("Reference URI fragment does not match any element id")
        );
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("#missing", DigestMethod::Sha256)]);
        let Err(error) = sign_incremental(&document, options.clone(), &memory) else {
            unreachable!("public incremental signing must return the reference error")
        };
        assert_eq!(
            error.context(),
            Some("Reference URI fragment does not match any element id")
        );
        let mut document = document;
        let root = document.document_element_handle().unwrap().as_node();
        let Err(error) = sign_and_insert_incremental(&mut document, root, options, &memory) else {
            unreachable!("insertion must return the reference error")
        };
        assert_eq!(
            error.context(),
            Some("Reference URI fragment does not match any element id")
        );
        assert_eq!(document.to_xml_string().unwrap(), "<r></r>");
    }

    #[test]
    fn signed_info_builder_returns_missing_method_errors() {
        for (options, expected) in [
            (
                SigningOptions::default(),
                "sign requires a canonicalization method",
            ),
            (
                SigningOptions::default()
                    .with_canonicalization_method(CanonicalizationMethod::Exclusive),
                "sign requires a signature method",
            ),
        ] {
            assert_eq!(
                build_signed_info(&options, &[]).unwrap_err().context(),
                Some(expected)
            );
        }
    }

    #[test]
    fn signature_assembly_rejects_missing_and_surplus_reference_digests() {
        let options = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::Exclusive)
            .with_signature_method(SignatureMethod::from_uri("urn:signature"))
            .with_references(vec![Reference::new(
                "#target",
                DigestMethod::from_uri("urn:digest"),
            )]);
        let signed_info =
            build_signed_info(&options, &[vec![1]]).expect("one reference and one digest");
        for digests in [Vec::new(), vec![vec![1], vec![2]]] {
            let error =
                signature_from_parts(options.clone(), digests, signed_info.clone(), vec![3])
                    .expect_err("reference and digest counts must agree");
            assert!(
                error
                    .to_string()
                    .contains("signature reference and digest counts differ")
            );
        }
        let signature = signature_from_parts(options, vec![vec![1]], signed_info, vec![3])
            .expect("matching digests");
        assert_eq!(signature.references().len(), 1);
        assert_eq!(signature.references()[0].uri(), "#target");
        assert_eq!(signature.references()[0].digest_value(), &[1]);
        assert_eq!(signature.signature_value(), &[3]);
        assert!(
            signature
                .to_xml()
                .contains("<ds:DigestValue>AQ==</ds:DigestValue>")
        );
    }

    #[test]
    fn empty_key_info_is_omitted_from_signed_xml() {
        assert_eq!(build_key_info(&KeyInfo::default()), None);
        assert!(
            build_key_info(&KeyInfo::default()).is_none(),
            "an empty KeyInfo must not create an empty ds:KeyInfo element"
        );
    }

    #[test]
    fn unsupported_canonicalization_method_cannot_be_configured() {
        assert!(CanonicalizationMethod::try_from("urn:unsupported-c14n").is_err());
    }

    /// `sign` signs its existing `SignedInfo` string to avoid allocations in exclusive and detached paths.
    /// This test compares that shortcut with canonicalization.
    /// For inclusive in-document signing, it only makes sure that the helper uses the same canonicalization path with ancestor context.
    /// The round-trip test covers the result visible to callers.
    #[test]
    fn the_built_signed_info_is_already_canonical_under_every_method() {
        for method in [
            C14N_1_0,
            C14N_1_0_COMMENTS,
            C14N_1_1,
            C14N_1_1_COMMENTS,
            C14N_EXCLUSIVE,
            C14N_EXCLUSIVE_COMMENTS,
        ] {
            for references in [
                vec![Reference::new("", DigestMethod::from_uri("urn:d"))],
                vec![Reference::new("#a", DigestMethod::from_uri("urn:d")).with_enveloped(true)],
                vec![
                    Reference::new("#a&b<c>d", DigestMethod::from_uri("urn:d\"quoted\"\t\n\r"))
                        .with_enveloped(true),
                    Reference::new("#b", DigestMethod::from_uri("urn:d"))
                        .with_canonicalization_method(CanonicalizationMethod::Exclusive),
                    Reference::new("#c", DigestMethod::from_uri("urn:d"))
                        .with_canonicalization_method(CanonicalizationMethod::C14n11Comments),
                ],
            ] {
                let digests: Vec<Vec<u8>> = references.iter().map(|_| b"digest".to_vec()).collect();
                let options = SigningOptions::default()
                    .with_canonicalization_method(CanonicalizationMethod::try_from(method).unwrap())
                    .with_signature_method(SignatureMethod::from_uri("urn:sig&<>\"'"))
                    .with_references(references);
                let built = build_signed_info(&options, &digests).unwrap();
                let detached_doc = Document::parse(StringEventReader::from_str(&built)).unwrap();
                let detached_root = detached_doc
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap();
                let canonical = c14n_options(method)
                    .unwrap()
                    .collect_subtree(crate::dom::NodeRef::new(&detached_doc, detached_root));
                assert_eq!(
                    canonical, built,
                    "built SignedInfo is not canonical when detached under {method}"
                );

                let context = Document::parse(StringEventReader::from_str(
                    r#"<doc xmlns:extra="urn:x" xml:lang="en"><data>payload</data></doc>"#,
                ))
                .unwrap();
                let parent = context
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap();
                let contextual_options = options.with_signature_parent(parent);
                let signed_octets =
                    signed_info_octets(&context, &contextual_options, &built).unwrap();
                let mut canonical_context = context.clone_deep().unwrap();
                let parent = canonical_context.remap_cloned_handle(&context, parent);
                canonical_context
                    .edit(parent)
                    .unwrap()
                    .append_events(crate::stream::adapters::StringEventReader::from_str(&built))
                    .unwrap();
                let node = canonical_context
                    .resolve(parent)
                    .unwrap()
                    .children()
                    .last()
                    .unwrap()
                    .handle();
                let contextual_canonical = c14n_options(method)
                    .unwrap()
                    .collect_subtree(crate::dom::NodeRef::new(&canonical_context, node));
                assert_eq!(
                    signed_octets.as_ref(),
                    contextual_canonical.as_bytes(),
                    "signer octets do not match contextual canonicalization under {method}"
                );
            }
        }
    }

    #[test]
    fn inclusive_signed_info_octets_match_full_document_placement() {
        let contexts = [
            (
                r#"<outer xmlns="urn:outer" xmlns:a="urn:a" xml:lang="en" xml:base="../base"><middle xmlns="" xmlns:a="urn:shadow" xml:space="preserve" xml:base="middle/"><target xmlns:b="urn:b" xml:base="../leaf"/></middle></outer>"#,
                "target",
            ),
            (
                r#"<outer xmlns="urn:outer" xmlns:ds="urn:not-dsig" xml:id="o" xml:lang="fr"><target xmlns:q="urn:q&amp;&lt;&quot;&#9;&#10;&#13;" xml:lang="en&amp;&lt;&quot;&#9;" xml:id="t"/></outer>"#,
                "target",
            ),
            (
                r#"<target xmlns:z="urn:z" xmlns:a="urn:a" xml:base="http://example.test/a/b" xml:space="default"/>"#,
                "target",
            ),
            (
                r#"<outer xml:base="http://example.test/root/"><middle xml:base="sub/"><target xmlns="urn:default"/></middle></outer>"#,
                "target",
            ),
        ];
        let signed_info = build_signed_info(
            &SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::C14n11)
                .with_signature_method(SignatureMethod::from_uri("urn:sig"))
                .with_references(vec![Reference::new(
                    "#payload",
                    DigestMethod::from_uri("urn:digest"),
                )]),
            &[b"digest".to_vec()],
        )
        .unwrap();

        for (xml, target) in contexts {
            let context = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let parent = context
                .cursor_descendants(context.root_handle().as_node())
                .find(|&node| context.local_name(node) == Some(target))
                .unwrap();
            for method in [C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS] {
                let options = SigningOptions::default()
                    .with_canonicalization_method(CanonicalizationMethod::try_from(method).unwrap())
                    .with_signature_parent(parent);
                let actual = signed_info_octets(&context, &options, &signed_info).unwrap();

                let mut full = context.clone_deep().unwrap();
                let parent = full.remap_cloned_handle(&context, parent);
                full.edit(parent)
                    .unwrap()
                    .append_events(crate::stream::adapters::StringEventReader::from_str(
                        &signed_info,
                    ))
                    .unwrap();
                let inserted = full
                    .resolve(parent)
                    .unwrap()
                    .children()
                    .last()
                    .unwrap()
                    .handle();
                let expected = c14n_options(method)
                    .unwrap()
                    .collect_subtree(crate::dom::NodeRef::new(&full, inserted));
                assert_eq!(
                    str::from_utf8(&actual).unwrap(),
                    expected,
                    "{method} under {xml}"
                );
            }
        }
    }

    #[test]
    fn signature_from_parts_rejects_empty_digests() {
        let options = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::C14n10)
            .with_signature_method(SignatureMethod::from_uri("urn:sig"))
            .with_references(vec![Reference::new(
                "#payload",
                DigestMethod::from_uri("urn:digest"),
            )]);
        let error = signature_from_parts(
            options,
            vec![Vec::new()],
            "<ds:SignedInfo/>".into(),
            vec![1, 2, 3],
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("digest provider returned empty digest")
        );
    }

    #[test]
    fn empty_digest_errors_report_exact_context_for_buffered_and_incremental_signing() {
        let doc = Document::parse_str_internal("<r/>").unwrap();
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("", DigestMethod::Sha256)])
        .with_detached_signature();

        let step = sign(&doc, options.clone()).unwrap();
        let SignatureStep::Crypto(CryptoRequest::Digest(request)) = step else {
            unreachable!("buffered signing starts with a digest request");
        };
        assert_eq!(
            request.provide(Vec::new()).err().unwrap().context(),
            Some("digest provider returned empty digest")
        );

        let memory = bytesbuf::mem::GlobalPool::new();
        let mut step = sign_incremental(&doc, options, &memory).unwrap();
        let error = loop {
            step = match step {
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    break request.provide(Vec::new()).err().unwrap();
                }
                SignatureStep::Crypto(
                    CryptoRequest::Sign(_) | CryptoRequest::Verify(_) | CryptoRequest::Digest(_),
                )
                | SignatureStep::Complete(_) => {
                    unreachable!("incremental signing finishes digest before signing");
                }
            };
        };
        assert_eq!(
            error.context(),
            Some("digest provider returned empty digest")
        );
    }

    #[test]
    fn validate_xml_chars_reference_count_and_insert_signature_propagate_errors() {
        assert_eq!(
            validate_xml_chars("bad\0char").unwrap_err().context(),
            Some("signing metadata contains characters forbidden in XML 1.0")
        );

        let mut doc = Document::parse_str_internal("<r/>").unwrap();
        let too_many = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("", DigestMethod::Sha256); 1025])
        .with_detached_signature();
        assert_eq!(
            validate_options(&doc, &too_many).unwrap_err().context(),
            Some("signature or manifest exceeds 1024 references")
        );

        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_references(vec![Reference::new("", DigestMethod::Sha256)])
        .with_detached_signature();
        let malformed =
            signature_from_parts(options, vec![vec![1]], "<ds:SignedInfo>".into(), vec![2])
                .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        assert!(insert_signature(&mut doc, root, &malformed).is_err());
        assert_eq!(doc.to_xml_string().unwrap(), "<r></r>");
    }
}
