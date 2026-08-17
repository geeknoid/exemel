//! Verifying an XML Signature 1.1 `ds:Signature`: each `ds:Reference` digest and the signature over
//! `ds:SignedInfo`.

use crate::c14n::{CanonicalizationEngine, CanonicalizationMode, CanonicalizerError, WalkObserver};
use core::iter;

#[cfg(feature = "dsig-xslt")]
use crate::dom::Events;
use crate::dom::LegacyNavigator;
use crate::dom::{
    ElementRef, NamespaceAxisView, Navigator, NavigatorExt, NodeHandle, NodeRef, NodeSource,
};
#[cfg(feature = "dsig-xslt")]
use crate::sink::forward_event;
use crate::xpath::{Arity, BoundXPath, FunctionRegistry, Value};
#[cfg(feature = "dsig-xslt")]
use crate::xslt::{DocTransformer, Stylesheet, TransformationItem, TransformationOptions};
use crate::{Atom, ExpandedName, Interner, NodeKind, QName, Result};
#[cfg(feature = "dsig-xslt")]
use crate::{stream::WriterOptions, writer::PushWriter};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::btree_map::Entry;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use compact_str::CompactString;
use core::borrow::Borrow;
use core::{cmp::Ordering, mem, str};
use smallvec::SmallVec;

use crate::dsig::crypto_request::Resume;
use crate::dsig::model::{self, err, is_dsig};
use crate::dsig::transform_budget::Meter;
use crate::dsig::transform_budget::TransformBudget;
use crate::dsig::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
    C14N_EXCLUSIVE_COMMENTS, CryptoRequest, DigestRequest, EXC_C14N_NS, SignatureStep,
    TRANSFORM_BASE64, TRANSFORM_ENVELOPED, TRANSFORM_XPATH, TRANSFORM_XSLT, VerificationOptions,
    VerifyRequest, base64,
};

use alloc::format;
use core::result;

/// Retain only a fixed number of document-controlled expressions during one verification.
const MAX_CACHED_XPATH_EXPRESSIONS: usize = 64;

struct XPathCache {
    registry: Option<Arc<FunctionRegistry<HereFn>>>,
    entries: Vec<(String, BoundXPath<HereFn>)>,
    #[cfg(test)]
    compilations: usize,
}

enum CompiledXPath<'a> {
    Cached(&'a BoundXPath<HereFn>),
    Owned(BoundXPath<HereFn>),
}

impl CompiledXPath<'_> {
    const fn as_xpath(&self) -> &BoundXPath<HereFn> {
        match self {
            Self::Cached(xpath) => xpath,
            Self::Owned(xpath) => xpath,
        }
    }
}

impl XPathCache {
    pub(super) fn new() -> Self {
        Self {
            registry: None,
            entries: Vec::new(),
            #[cfg(test)]
            compilations: 0,
        }
    }

    #[cfg(test)]
    fn record_compilation(&mut self) {
        self.compilations += 1;
    }

    #[cfg(not(test))]
    #[expect(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "the test build records compilation without production overhead"
    )]
    fn record_compilation(&mut self) {}

    fn compile(&mut self, expr: &str) -> Result<CompiledXPath<'_>> {
        if let Some(index) = self.entries.iter().position(|(cached, _)| cached == expr) {
            return Ok(CompiledXPath::Cached(&self.entries[index].1));
        }
        let xpath = crate::xpath::XPath::compile(expr)?;
        let registry = self.registry.get_or_insert_with(|| {
            Arc::new(
                FunctionRegistry::<HereFn>::new()
                    .register("here", Arity::Exactly(0), |here, _, _| {
                        Ok(Value::Nodes(vec![here.node]))
                    })
                    .expect("fixed here() declaration"),
            )
        });
        let compiled = xpath.bind(registry)?;
        self.record_compilation();
        if self.entries.len() < MAX_CACHED_XPATH_EXPRESSIONS {
            self.entries.push((expr.to_string(), compiled));
            Ok(CompiledXPath::Cached(
                &self.entries.last().expect("entry was just pushed").1,
            ))
        } else {
            Ok(CompiledXPath::Owned(compiled))
        }
    }
}

/// The value that passes through a `Reference`'s transform chain.
/// It is either selected nodes in the working document or an octet stream, a sequence of bytes.
/// Node selections retain their source identity until a transform produces unrelated octets.
enum NodeSelection {
    Subtree {
        anchor: NodeHandle,
        include_comments: bool,
        excluded: Option<NodeHandle>,
    },
    Subset(BTreeSet<NodeHandle>),
}

enum State {
    Nodes {
        selection: NodeSelection,
        anchor: NodeHandle,
    },
    Octets {
        bytes: Vec<u8>,
        /// The source content represented in these canonical bytes, when there is any.
        /// Base64 and XSLT do not preserve node identity and clear this value.
        from_nodes: Option<CanonicalCoverage>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
struct CanonicalCoverage {
    nodes: Box<[NodeHandle]>,
    nodes_by_id: Option<Box<[NodeHandle]>>,
    complete_namespaces: Box<[NodeHandle]>,
}

impl State {
    /// Octets with no in-document node identity.
    fn octets(bytes: Vec<u8>) -> Self {
        Self::Octets {
            bytes,
            from_nodes: None,
        }
    }

    /// The selected nodes, when the chain still holds a node-set.
    fn into_selection(self) -> Option<NodeSelection> {
        match self {
            Self::Nodes { selection, .. } => Some(selection),
            Self::Octets { .. } => None,
        }
    }
}

/// What one verified `ds:Reference` covered: its URI, its starting node, and the exact covered nodes.
///
/// Use [`covers`](Self::covers) to bind the verification result to the exact nodes that your
/// application reads.
/// The anchor alone does not prove coverage, because transforms can leave out parts of the
/// referenced tree.
/// The nodes must come from the verified navigator, and that navigator must not change while you
/// rely on the result.
/// This value does not own the document.
/// If the verified navigator is a [`Document`](crate::dom::Document), an edit or a drop of the
/// document makes the coverage checks return `false`.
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
/// use exemel::dom::{Document, ElementHandle};
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<doc><a Id='a'>1</a><b>2</b></doc>"))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![SignReference::new("#a", DigestMethod::from_uri(SHA1))]);
/// let mut crypto = Crypto::default();
/// crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
///
/// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
/// let reference = verdict.references().first().ok_or("no reference")?;
/// let a = doc.resolve(root)?.first_child().ok_or("no a")?;
/// let b = a.next_sibling().ok_or("no b")?;
/// assert_eq!(reference.uri(), "#a");
/// assert_eq!(reference.anchor(), Some(a.handle()));
/// assert!(reference.covers(a.handle()));
/// assert!(!reference.covers(b.handle()));
/// assert!(reference.nodes().is_some_and(|nodes| nodes.contains(&a.handle())));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SignedReference {
    uri: CompactString,
    anchor: Option<NodeHandle>,
    nodes: Option<Box<[NodeHandle]>>,
    nodes_by_id: Option<Box<[NodeHandle]>>,
    complete_namespaces: Box<[NodeHandle]>,
    edits: crate::dom::EditObserver,
}

impl SignedReference {
    /// Returns the `URI` attribute of the reference, exactly as written.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Returns the node that the URI selected, or `None` if there is no such node.
    ///
    /// For `#id` and `#xpointer(id('id'))`, the anchor is the element with that ID.
    /// For `""`, it is the document node.
    /// The anchor is the starting point, not everything that the reference authenticates.
    /// A covered node does not have to be the anchor.
    /// Use [`covers`](Self::covers) for the exact coverage after the transforms.
    #[must_use]
    pub fn anchor(&self) -> Option<NodeHandle> {
        self.anchor
    }

    /// Returns the exact nodes that this reference covered, in document order.
    ///
    /// Returns `None` if a base64 or XSLT transform produced bytes that are not related to the
    /// document.
    /// Exemel cannot tie those bytes to source nodes, so treat such a reference as one that covers
    /// nothing.
    ///
    /// The list does not contain namespace nodes.
    /// The handles belong to the verified navigator.
    /// Do not use them with another document or after a change to the verified content.
    #[must_use]
    pub fn nodes(&self) -> Option<&[NodeHandle]> {
        self.nodes.as_deref()
    }

    /// Returns `true` if this reference covered `node`.
    ///
    /// The coverage of an element does not include its attributes, descendants, or namespace
    /// context.
    /// For values that depend on namespaces, also use
    /// [`authenticates_namespace_context`](Self::authenticates_namespace_context).
    /// Returns `false` after an edit to the verified [`Document`](crate::dom::Document).
    #[must_use]
    pub fn covers(&self, node: NodeHandle) -> bool {
        self.edits.unchanged()
            && self
                .nodes_by_id
                .as_deref()
                .or(self.nodes.as_deref())
                .is_some_and(|nodes| nodes.binary_search(&node).is_ok())
    }

    /// Returns `true` if this reference authenticated every namespace binding in scope on `node`.
    ///
    /// A namespace binding connects a prefix to a namespace URI.
    /// The bindings give prefixes their meaning, also in text values that contain qualified names.
    /// Returns `false` for a node that is not an element.
    /// Also returns `false` if a transform or the canonicalization left out a binding.
    /// Check the coverage of each value that your application reads with
    /// [`covers`](Self::covers).
    /// Returns `false` after an edit to the verified [`Document`](crate::dom::Document).
    #[must_use]
    pub fn authenticates_namespace_context(&self, node: NodeHandle) -> bool {
        self.edits.unchanged() && self.complete_namespaces.binary_search(&node).is_ok()
    }
}

/// The result of a signature verification: the verdict and the exact content that the signature covered.
///
/// A valid verdict alone is not enough to use a signature safely.
/// In an XML Signature Wrapping attack, an attacker moves the signed content away from the place
/// where your application reads.
/// The verdict stays valid, but your application reads content that nobody signed.
/// After you look at [`is_valid`](Self::is_valid), use [`covers`](Self::covers) or
/// [`references`](Self::references) to bind the verdict to the nodes that you read.
/// Use only nodes that the signature covered.
///
/// The result is a snapshot, and a change to the document makes the evidence out of date.
/// If the verified navigator is a [`Document`](crate::dom::Document), an edit or a drop of the
/// document makes [`covers`](Self::covers) return `false`.
/// All handles in the result belong to the original navigator.
/// The coverage of an element does not include all of its attributes or descendants.
/// If the transforms select only part of a tree, check each node that you use.
///
/// # Examples
///
/// Check the verdict and the coverage together:
///
/// ```
/// use exemel::dom::NodeHandle;
/// use exemel::dsig::Verification;
///
/// fn authenticates(verdict: &Verification, claim: NodeHandle) -> bool {
///     verdict.is_valid() && verdict.covers(claim)
/// }
/// ```
///
/// An edit to the document ends the coverage:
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
/// let order = doc.document_element_handle().ok_or("no root")?;
/// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference]);
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, order.as_node(), options)?)?;
///
/// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
/// assert!(verdict.is_valid() && verdict.covers(order.as_node()));
/// assert_eq!(verdict.signature(), signature);
/// assert!(!verdict.external_references_unresolved() && !verdict.suspicious_wrapping());
/// doc.edit_element(order)?.set_attribute("seen", "yes")?;
/// assert!(!verdict.covers(order.as_node()));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent, separately meaningful part of the verdict"
)]
pub struct Verification {
    signature: NodeHandle,
    signature_valid: bool,
    references_valid: bool,
    external_references_unresolved: bool,
    suspicious_wrapping: bool,
    references: Vec<SignedReference>,
}

impl Verification {
    /// Returns `true` if one verified reference authenticated every namespace binding in scope on
    /// `node`.
    ///
    /// Returns `false` if the verification failed or if `node` is not a covered element.
    /// Use this check before you interpret signed values that depend on namespaces.
    /// Also check [`covers`](Self::covers) for each attribute or text node that you read.
    #[must_use]
    pub fn authenticates_namespace_context(&self, node: NodeHandle) -> bool {
        self.references
            .iter()
            .any(|reference| reference.authenticates_namespace_context(node))
    }

    /// A verdict for a signature whose `SignedInfo` did not verify against the key.
    ///
    /// Nothing is authenticated, so verification does not resolve references or run transforms.
    /// It reports the reference digests as not valid and does not check them.
    const fn unauthenticated(signature: NodeHandle) -> Self {
        Self {
            signature,
            signature_valid: false,
            references_valid: false,
            external_references_unresolved: false,
            suspicious_wrapping: false,
            references: Vec::new(),
        }
    }

    /// Returns `true` if the signature is valid as a whole.
    ///
    /// The verdict is valid only if all of these conditions are true:
    ///
    /// - The signature over `SignedInfo` verified.
    /// - The digest of every reference in the document matched.
    /// - The signature has no unresolved external reference.
    ///
    /// A reference that exemel does not resolve cannot count as verified.
    /// This method does not tell you where the signed content is.
    /// Always use it together with [`covers`](Self::covers).
    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.signature_valid && self.references_valid && !self.external_references_unresolved
    }

    /// Returns the `ds:Signature` element of this verdict.
    #[must_use]
    pub const fn signature(&self) -> NodeHandle {
        self.signature
    }

    /// Returns `true` if the signature over the canonical `SignedInfo` verified against the key.
    #[must_use]
    pub const fn signature_valid(&self) -> bool {
        self.signature_valid
    }

    /// Returns `true` if the new digest of every resolved `Reference` matched its `DigestValue`.
    ///
    /// Returns `false` if the `SignedInfo` signature did not verify.
    /// An attacker controls the reference resolution and the transform work.
    /// Thus verification does this work only after the signature authenticates it.
    #[must_use]
    pub const fn references_valid(&self) -> bool {
        self.references_valid
    }

    /// Reports whether the signature contains an unresolved external `Reference` URI.
    ///
    /// Returns `true` if any `Reference` has an external URI that exemel did not resolve.
    /// Exemel never fetches external resources.
    /// Thus these references cannot cause an XML external entity (XXE) attack.
    /// Exemel cannot verify such a reference.
    /// A signature with one is not fully valid, even when every reference in the document matches.
    /// See [`is_valid`](Self::is_valid).
    #[must_use]
    pub const fn external_references_unresolved(&self) -> bool {
        self.external_references_unresolved
    }

    /// Reports whether signed content positioning resembles XML Signature Wrapping.
    ///
    /// Returns `true` if the position of the signed content looks like an XML Signature Wrapping
    /// attack. This is a hint, not a verdict, and it does not change [`is_valid`](Self::is_valid).
    /// The reliable defense is [`covers`](Self::covers).
    ///
    /// The hint is `true` for signed content inside a `ds:Signature`, usually moved into a
    /// `ds:Object`.
    /// In that attack, the copy at the position that the application reads has no signature.
    /// Correctly signed `ds:Object` content, such as `XAdES` qualifying properties, also matches
    /// this pattern.
    ///
    /// The hint is also `true` for an unsigned sibling with the same expanded name as the signed
    /// element.
    /// Then a lookup of the first matching child can read the wrong element.
    #[must_use]
    pub const fn suspicious_wrapping(&self) -> bool {
        self.suspicious_wrapping
    }

    /// Returns what each `Reference` covered, in the order of the `Reference` elements in
    /// `SignedInfo`.
    ///
    /// The list is empty unless [`is_valid`](Self::is_valid) returns `true`.
    /// A signature that did not verify signs nothing.
    #[must_use]
    pub fn references(&self) -> &[SignedReference] {
        &self.references
    }

    /// Returns `true` if a reference of this signature covered `node`.
    ///
    /// Always returns `false` if the verification failed.
    /// `node` must come from the [`Navigator`] that you verified.
    #[must_use]
    pub fn covers(&self, node: NodeHandle) -> bool {
        self.references.iter().any(|r| r.covers(node))
    }
}

pub(super) fn canonical_text(
    chunks: impl Iterator<Item = result::Result<Vec<u8>, crate::c14n::CanonicalizerError>>,
) -> Result<String> {
    utf8_text(canonical_octets(chunks, None)?)
}

fn utf8_text(octets: Vec<u8>) -> Result<String> {
    String::from_utf8(octets).map_err(|error| {
        crate::Error::invalid_encoding(crate::Position::START)
            .with_context(error.to_string())
            .with_source(error)
    })
}

/// Compare a digest answer with the decoded `DigestValue`.
///
/// An empty answer is an invalid response, as in streaming verification, so it never matches an
/// empty `DigestValue`.
fn digest_matches(digest: &[u8], expected: &[u8]) -> Result<bool> {
    if digest.is_empty() {
        return Err(err("invalid or oversized incremental digest response"));
    }
    Ok(digest == expected)
}

/// Collect canonical chunks, charging each chunk's length to `meter` before retaining it.
pub(super) fn canonical_octets(
    chunks: impl Iterator<Item = result::Result<Vec<u8>, crate::c14n::CanonicalizerError>>,
    meter: Option<&Meter>,
) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    for chunk in chunks {
        let chunk = chunk.map_err(crate::Error::from)?;
        if let Some(meter) = meter {
            meter.charge(chunk.len() as u64)?;
        }
        if output.is_empty() {
            output = chunk;
        } else {
            output.extend_from_slice(&chunk);
        }
    }
    Ok(output)
}

fn signed_info_octets(
    doc: &(impl Navigator + ?Sized),
    sig: &model::Signature,
    aggregate: Option<&Meter>,
) -> Result<Vec<u8>> {
    let engine = c14n_options_at(NodeRef::new(doc, sig.canon_node), &sig.canon_method)?;
    let signed_info = NodeRef::new(doc, sig.signed_info);
    if engine.mode() == crate::c14n::CanonicalizationMode::InclusiveXml11 {
        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        let mut base_bytes = 0usize;
        for ancestor in iter::once(signed_info).chain(signed_info.ancestors()) {
            if let Some(base) = ancestor
                .as_element()
                .and_then(|element| element.attribute_ns(Some(crate::XML_NS_URI), "base"))
            {
                let len = base.len();
                if len > (1 << 20) - base_bytes {
                    return Err(crate::Error::resource_limit(crate::Position::START)
                        .with_context("SignedInfo xml:base context exceeds 1 MiB"));
                }
                base_bytes += len;
                if let Some(meter) = aggregate
                    &&
                    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Meter::charge(0) is a no-op returning Ok(()) even when remaining budget is zero, so charging on len == 0 is behaviorally equivalent.")]
                    (len > 0)
                {
                    meter.charge(len as u64)?;
                }
                if crate::c14n::has_scheme_uri(base.as_ref()) {
                    break;
                }
            }
        }
    }
    let mut output = Vec::new();
    for chunk in engine.signature_subtree(signed_info) {
        let chunk =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "signature_subtree directly walks admitted DOM names with NoopObserver, without fallible event admission or work observers.")]
        chunk.map_err(crate::Error::from)?;
        if chunk.len() > (1 << 20) - output.len() {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("canonical SignedInfo exceeds 1 MiB"));
        }
        if let Some(meter) = aggregate {
            meter.charge(chunk.len() as u64)?;
        }
        output.extend_from_slice(&chunk);
    }
    Ok(output)
}

fn all_signatures(doc: &(impl Navigator + ?Sized), limit: usize) -> Result<Vec<NodeHandle>> {
    let mut signatures = Vec::new();
    for signature in NodeRef::from_position(doc, doc.storage_root())
        .descendants()
        .filter(|&node| is_dsig(node, "Signature"))
    {
        if signatures.len() == limit {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context(format!("signature count exceeds {limit}")));
        }
        signatures.push(signature.handle());
    }
    if signatures.is_empty() {
        return Err(err("no ds:Signature element found in the document"));
    }
    Ok(signatures)
}

/// Map a canonicalization/transform `Algorithm` URI to c14n options (mode + comment handling).
pub(super) fn c14n_options(alg: &str) -> Result<CanonicalizationEngine> {
    let algorithm = super::CanonicalizationMethod::try_from(alg)?;
    Ok(crate::c14n::CanonicalizationEngine::builder()
        .mode(algorithm.mode())
        .comments(algorithm.comments())
        .build())
}

/// As [`c14n_options`], plus the `ec:InclusiveNamespaces/@PrefixList` parameter carried by the
/// `ds:CanonicalizationMethod`/`ds:Transform` element `node`, when it names an exclusive algorithm.
///
/// Exclusive C14N §4 lets a signature list prefixes to treat inclusively.
/// WS-Security and SAML signatures often rely on this list.
/// Ignoring it changes the canonical bytes and makes those signatures fail verification.
fn c14n_options_at(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    alg: &str,
) -> Result<CanonicalizationEngine> {
    let opts = c14n_options(alg)?;
    model::validate_c14n_children(node, alg)?;
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "model::validate_c14n_children on the previous line already rejected any child element for non-exclusive algorithms, so falling through to child_in_namespace yields None and returns Ok(opts) identically.")]
    if !matches!(alg, C14N_EXCLUSIVE | C14N_EXCLUSIVE_COMMENTS) {
        return Ok(opts);
    }
    let list =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "model::validate_c14n_children already executed the identical child_in_namespace check on this immutable node, so this lookup cannot return Err.")]
        model::child_in_namespace(node, EXC_C14N_NS, "InclusiveNamespaces")?
            .and_then(|c| model::attribute(c, "PrefixList"));
    let opts = if let Some(list) = list {
        if list.len() > 65_536
            || list
                .split_ascii_whitespace()
                .take(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "taking 257 or 258 tokens yields count>256 exactly when at least 257 tokens exist")]
                    257,
                )
                .count()
                > 256
        {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("InclusiveNamespaces PrefixList limit exceeded"));
        }
        crate::c14n::CanonicalizationEngine::builder()
            .mode(opts.mode())
            .comments(opts.comments())
            .inclusive_prefixes(list.split_ascii_whitespace())
            .build()
    } else {
        opts
    };
    Ok(opts)
}

/// Whether `alg` is one of the six Canonical XML algorithm URIs (inclusive/1.1/exclusive, each with
/// or without comments).
fn is_c14n_alg(alg: &str) -> bool {
    matches!(
        alg,
        C14N_1_0
            | C14N_1_0_COMMENTS
            | C14N_1_1
            | C14N_1_1_COMMENTS
            | C14N_EXCLUSIVE
            | C14N_EXCLUSIVE_COMMENTS
    )
}

/// The XML-DSig `here()` extension function: returns the node bearing the `XPath` expression (the
/// `ds:XPath` element), used by self-referential XPath-filter transforms (§6.6.3).
struct HereFn {
    node: NodeHandle,
}

/// Whether a stored namespace declaration is not an empty-URI undeclaration (`xmlns=""`).
/// An empty URI undeclares the default namespace rather than creating an `XPath` 1.0 namespace node;
/// a custom navigator returning `None` still flows through to `namespace_rendered` so irregular
/// namespace nodes are reported unauthenticated.
fn is_active_namespace_declaration<N: Navigator + ?Sized>(doc: &N, position: usize) -> bool {
    !doc.storage_namespace_binding(position)
        .is_some_and(|(_, uri)| doc.interner().resolve(uri).is_empty())
}

/// Admit namespace traversal before retaining prefixes or visiting bindings.
fn admitted_namespaces<'a, N: Navigator + ?Sized>(
    node: NodeRef<'a, N>,
    meter: &Meter,
    mut visit: impl FnMut(NodeRef<'a, N>) -> Result<()>,
) -> Result<()> {
    let doc = node.document();
    if let Some(nodes) = doc.storage_namespace_axis_nodes(node.position()) {
        for namespace in nodes {
            meter.charge(1)?;
            if is_active_namespace_declaration(doc, namespace) {
                visit(NodeRef::from_position(doc, namespace))?;
            }
        }
        return Ok(());
    }
    let mut seen = BTreeSet::new();
    let mut current = Some(node.position());
    while let Some(position) = current {
        meter.charge(1)?;
        let mut namespace = doc.storage_first_namespace(position);
        while let Some(position) = namespace {
            meter.charge(1)?;
            let prefix = doc.storage_namespace_node_name(position).unwrap_or("");
            if seen.insert(prefix) && is_active_namespace_declaration(doc, position) {
                visit(NodeRef::from_position(doc, position))?;
            }
            namespace = doc.storage_next_namespace(position);
        }
        current = doc.storage_parent(position);
    }
    if !seen.contains("xml")
        && let Some(namespace) = doc.storage_implicit_xml_namespace_node()
    {
        meter.charge(1)?;
        visit(NodeRef::from_position(doc, namespace))?;
    }
    Ok(())
}

/// Admit subtree nodes before growing either the selection or the pending-node stack.
/// Bare-name and null references omit comments. The `xpointer()` scheme includes them (§4.4.3.2).
fn admitted_subtree_into_set(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    include_comments: bool,
    set: &mut BTreeSet<NodeHandle>,
    excluded: Option<NodeHandle>,
    meter: &Meter,
) -> Result<()> {
    if Some(node.handle()) == excluded {
        return Ok(());
    }
    meter.charge(1)?;
    let mut stack = Vec::with_capacity(
        // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "the pending-node stack grows on push; reservation does not change admitted nodes or work charges")]
        16,
    );
    stack.push((node, false));
    while let Some((n, siblings)) = stack.pop() {
        if siblings {
            let mut previous = n.prev_sibling();
            while
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "negation keeps the sibling loop running after previous becomes None")]
            previous.is_some_and(|node| Some(node.handle()) == excluded) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "without advancing previous an excluded sibling is visited forever")]
                previous = previous.and_then(NodeRef::prev_sibling);
            }
            if let Some(previous) = previous {
                stack.push((previous, true));
            }
        }
        match n.kind() {
            NodeKind::Element => {
                set.insert(n.handle());
                let element = n.as_element().expect("element kind");
                for a in element.attributes() {
                    meter.charge(1)?;
                    set.insert(a.as_node().handle());
                }
                admitted_namespaces(n, meter, |ns| {
                    set.insert(ns.handle());
                    Ok(())
                })?;
            }
            NodeKind::Text | NodeKind::CData | NodeKind::ProcessingInstruction => {
                set.insert(n.handle());
            }
            NodeKind::Comment if include_comments => {
                set.insert(n.handle());
            }
            _ => {}
        }
        let mut last = None;
        for child in n.children() {
            if Some(child.handle()) != excluded {
                meter.charge(1)?;
                last = Some(child);
            }
        }
        if let Some(last) = last {
            stack.push((last, true));
        }
    }
    Ok(())
}

#[cfg(test)]
fn subtree_into_set(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    include_comments: bool,
    set: &mut BTreeSet<NodeHandle>,
) {
    admitted_subtree_into_set(
        node,
        include_comments,
        set,
        None,
        &Meter::new(TransformBudget::unlimited()),
    )
    .expect("an unlimited traversal cannot exhaust its budget");
}

/// Remove the subtree rooted at `node` from `set`, including elements, attributes, namespaces, text, and comments.
/// The enveloped-signature transform (§6.6.4) excludes the `ds:Signature` element from the node-set.
///
/// Admit pending nodes before growing the traversal stack.
fn admitted_remove_subtree(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    set: &mut BTreeSet<NodeHandle>,
    namespaces_are_per_element: bool,
    meter: &Meter,
) -> Result<()> {
    meter.charge(1)?;
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        set.remove(&n.handle());
        if let Some(element) = n.as_element() {
            for a in element.attributes() {
                meter.charge(1)?;
                set.remove(&a.as_node().handle());
            }
            if namespaces_are_per_element {
                admitted_namespaces(n, meter, |ns| {
                    set.remove(&ns.handle());
                    Ok(())
                })?;
            } else {
                for namespace in element.namespaces() {
                    meter.charge(1)?;
                    set.remove(&namespace.as_node().handle());
                }
            }
            for child in n.children() {
                meter.charge(1)?;
                stack.push(child);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn remove_subtree_from_set_with_namespaces(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    set: &mut BTreeSet<NodeHandle>,
    namespaces_are_per_element: bool,
) {
    admitted_remove_subtree(
        node,
        set,
        namespaces_are_per_element,
        &Meter::new(TransformBudget::unlimited()),
    )
    .expect("an unlimited traversal cannot exhaust its budget");
}

/// Filter a node-set with an XPath-filtering transform (§6.6.3).
/// Retain a node if and only if the transform's `ds:XPath` expression is true with that node as context.
/// The `here()` function resolves to the `ds:XPath` element.
///
/// Attackers supply the expression, which runs once per node.
/// Work therefore grows faster than document size.
/// Evaluation runs only after successful `SignedInfo` signature verification (see [`verify`]).
/// Unauthenticated attackers therefore cannot start it.
/// Each evaluated node costs steps from the caller's [`TransformBudget`], which bounds the work that an authenticated attacker can demand.
fn xpath_filter(
    doc: &(impl Navigator + ?Sized),
    set: &BTreeSet<NodeHandle>,
    tnode: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    meter: &Meter,
    xpath_cache: &mut XPathCache,
) -> Result<BTreeSet<NodeHandle>> {
    let xpath_elem = model::child(tnode, "XPath")?
        .ok_or_else(|| err("XPath transform missing <XPath> element"))?;
    for node in xpath_elem.descendants() {
        meter.charge(1)?;
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData) {
            meter.charge(node.string_value().len() as u64)?;
        }
    }
    let expr = xpath_elem.string_value();
    let expr = expr.trim_matches(crate::chars::is_whitespace);
    meter.charge((expr.len() as u64).max(1))?;
    let compiled = xpath_cache.compile(expr)?;
    let mut ctx = meter.xpath_context();
    let names = tnode.document().interner();
    for _ in xpath_elem.ancestors() {
        meter.charge(1)?;
    }
    for ns in xpath_elem
        .as_element()
        .expect("XPath is an element")
        .namespaces_in_scope()
    {
        meter.charge(1)?;
        if let Some((Some(prefix), uri)) = ns.as_node().raw_namespace_binding() {
            let prefix = names.resolve(prefix);
            let uri = names.resolve(uri);
            meter.charge(prefix.len().saturating_add(uri.len()) as u64)?;
            ctx = ctx.with_namespace(prefix, uri);
        }
    }
    let here = HereFn {
        node: xpath_elem.handle(),
    };
    doc.node(here.node)?;
    let mut out = BTreeSet::new();
    for &n in set {
        meter.charge(1)?;
        if compiled.as_xpath().evaluate_boolean_at(
            crate::dom::NodeRef::new(doc, n),
            &ctx,
            &here,
            1,
            1,
        )? {
            out.insert(n);
        }
    }
    Ok(out)
}

/// Serialize a transform-chain state to the source octets an XSLT transform (§6.6.5) consumes.
#[cfg(feature = "dsig-xslt")]
fn state_source_xml(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    state: &State,
    meter: &Meter,
) -> Result<String> {
    match state {
        State::Nodes { selection, .. } => utf8_text(canonicalize_selection(
            doc,
            config_doc,
            selection,
            &crate::c14n::CanonicalizationEngine::builder().build(),
            meter,
        )?),
        State::Octets { bytes, .. } => {
            meter.charge(bytes.len() as u64)?;
            String::from_utf8(bytes.clone()).map_err(|_e| err("XSLT transform input is not UTF-8"))
        }
    }
}

/// Apply the XSLT transform (§6.6.5) by running the embedded stylesheet over the reference input.
/// Return the transformed bytes.
///
/// This optional transform is off by default (the `dsig-xslt` feature).
/// The stylesheet comes from the signature, so an attacker supplies a program to a Turing-complete engine.
/// If the host does not need §6.6.5, omit this feature.
/// Without the feature, verification rejects signatures that use this unsupported transform.
fn xslt_transform(
    doc: &(impl Navigator + ?Sized),
    tnode: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    state: &State,
    meter: &Meter,
) -> Result<Vec<u8>> {
    let config_doc = tnode.document();
    #[cfg(not(feature = "dsig-xslt"))]
    {
        let _ = (doc, config_doc, state, tnode, meter);
        Err(err(
            "XSLT signature transform requires the `dsig-xslt` feature",
        ))
    }
    #[cfg(feature = "dsig-xslt")]
    {
        // The XSLT engine takes a parsed stylesheet and source document; serializing the
        // transformed node selection preserves its current input-document and budget semantics.
        // Its stylesheet and arbitrary octet input cannot be borrowed as nodes of `doc`.
        let source_xml = state_source_xml(doc, config_doc, state, meter)?;
        let sheet_elem = tnode
            .child_elements()
            .find(|&c| {
                c.namespace_uri() == Some(model::XSLT_NS)
                    && matches!(c.local_name(), "stylesheet" | "transform")
            })
            .ok_or_else(|| err("XSLT transform missing an xsl:stylesheet"))?;
        let sheet_xml = subtree_xml(sheet_elem.as_node(), meter)?;
        // Compilation builds indexes and performs cross-declaration validation. Reserve a
        // quadratic allowance before setup, rather than borrowing an independent compiler limit.
        let compilation_work = (sheet_xml.len() as u64).saturating_mul(sheet_xml.len() as u64);
        meter.charge(compilation_work)?;
        let defaults = crate::xslt::StylesheetOptions::new();
        let compile_options = defaults
            .clone()
            .with_max_stylesheet_requests(0)
            .with_max_stylesheet_tree_bytes(defaults.max_stylesheet_tree_bytes().min(
                usize::try_from(compilation_work).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "defaults.max_stylesheet_tree_bytes() is 32 MiB, far below usize::MAX - 1, so .min(usize::MAX) and .min(usize::MAX - 1) always evaluate to 32 MiB.")]
                    usize::MAX,
                ),
            ));
        let charge = |steps| meter.charge(steps);
        let options = TransformationOptions::new().with_work_meter(&charge);
        let sheet = Stylesheet::compile_with_options(
            super::transform_reader::parse(&sheet_xml, meter)?,
            compile_options,
        )
        .and_then(crate::CompilationStep::<_, crate::xslt::CompilationError>::into_result)
        .map_err(crate::xslt::CompilationError::into_error)?;
        let source = super::transform_reader::parse(&source_xml, meter)?;
        let mut output = Vec::new();
        for item in DocTransformer::for_signature(&sheet, &source, &options) {
            match item? {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
                TransformationItem::Message(_) => {}
                TransformationItem::Document(request) => {
                    return Err(err(&format!(
                        "XSLT secondary document needs an answer: {}",
                        request.location()
                    )));
                }
            }
        }
        Ok(output)
    }
}

#[cfg(feature = "dsig-xslt")]
fn subtree_xml(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    meter: &Meter,
) -> Result<String> {
    for current in iter::once(node).chain(node.descendants()) {
        charge_serialized_node(current, meter)?;
        if let Some(element) = current.as_element() {
            for attribute in element.attributes() {
                charge_serialized_node(attribute.as_node(), meter)?;
            }
            for binding in element.namespaces() {
                let (prefix, uri) = binding.binding();
                charge_serialized_namespace(prefix, uri, meter)?;
            }
        }
    }
    for ancestor in node.ancestors() {
        meter.charge(1)?;
        if let Some(element) = ancestor.as_element() {
            for binding in element.namespaces() {
                let (prefix, uri) = binding.binding();
                charge_serialized_namespace(prefix, uri, meter)?;
            }
        }
    }
    let mut reader = Events::new(node);
    let mut writer =
        PushWriter::with_options(&WriterOptions::default().with_write_declaration(false));
    while let Some(event) = reader.next_raw_event() {
        forward_event(&event?, reader.interner(), &mut writer)?;
    }
    utf8_text(
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 4b31cfa3da2a: Events schedules every element close and each forwarded event already succeeded, so finishing this in-memory balanced subtree cannot fail.")]
        writer.finish()?,
    )
}

#[cfg(feature = "dsig-xslt")]
fn charge_serialized_node(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    meter: &Meter,
) -> Result<()> {
    meter.charge(32)?;
    let text = node.node_text();
    for value in
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The loop only charges len * 12 to meter; addition is commutative and budget exhaustion always zeros remaining, so array order does not affect outcome or remaining budget.")]
        [node.local_name(), node.namespace_uri(), text.as_deref()]
            .into_iter()
            .flatten()
    {
        // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        meter.charge((value.len() as u64).saturating_mul(12))?;
    }
    Ok(())
}

#[cfg(feature = "dsig-xslt")]
fn charge_serialized_namespace(prefix: Option<&str>, uri: &str, meter: &Meter) -> Result<()> {
    // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    meter.charge(32)?;
    meter.charge((prefix.map_or(0, str::len) as u64).saturating_mul(12))?;
    meter.charge((uri.len() as u64).saturating_mul(12))
}

/// A read-only tree view that omits exactly one element and all its descendants. Canonicalization
/// still reads names, ancestor namespaces, and inherited xml:* attributes from the original tree.
struct WithoutSubtree<'a, N: Navigator + ?Sized> {
    source: &'a N,
    excluded: usize,
}

impl<N: Navigator + ?Sized> WithoutSubtree<'_, N> {
    fn visible(&self, node: Option<usize>) -> Option<usize> {
        match node {
            Some(node) if node == self.excluded => self.source.storage_next_sibling(node),
            other => other,
        }
    }
}

impl<N: Navigator + ?Sized> crate::dom::NodeStorage for WithoutSubtree<'_, N> {
    fn local_len(&self) -> usize {
        self.source.storage_len()
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        self.source.storage_resolve(handle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        self.source.storage_handle(position)
    }

    fn local_root(&self) -> usize {
        self.source.storage_root()
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.source.base_uri()
    }
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        self.source.storage_edit_observer()
    }
    fn local_declaration(&self) -> Option<&crate::model::Declaration> {
        self.source.declaration()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        self.source.storage_doctype_info(c)
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        self.source.storage_kind(c)
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.source.storage_parent(c)
    }
    // #[gamma::skip(parameter.default_shadow, tag="outofmem", reason="Dec10 a2fc7af8238f repeatedly traverses the root child rather than advancing.")]
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.visible(self.source.storage_first_child(c))
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.visible(self.source.storage_next_sibling(c))
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        let previous = self.source.storage_prev_sibling(c);
        if previous == Some(self.excluded) {
            self.source.storage_prev_sibling(self.excluded)
        } else {
            previous
        }
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.source.storage_first_attribute(c)
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        self.source.storage_next_attribute(c)
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.source.storage_first_namespace(c)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        self.source.storage_next_namespace(c)
    }
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        self.source.storage_namespace_axis_nodes(c)
    }
    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        self.source.storage_same_node(a, b)
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        self.source.storage_document_order(a, b)
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        self.source.storage_sort_document_order(handles)
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        self.source.storage_expanded_name(c)
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        self.source.storage_qname(c)
    }
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        self.source.storage_string_value(c)
    }
    fn local_interner(&self) -> &Interner {
        self.source.interner()
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        self.source.storage_pi_target(c)
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.source.storage_namespace_node_name(c)
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        self.source.storage_namespace_binding(c)
    }
}

fn canonicalize_subtree_octets_without(
    anchor: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    excluded: NodeHandle,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<Vec<u8>> {
    let doc = anchor.document();
    let excluded_node = doc.node(excluded)?;
    if anchor != excluded_node && !excluded_node.ancestors().any(|node| node == anchor) {
        return Err(err("enveloped Signature is outside the referenced subtree"));
    }
    if anchor == excluded_node {
        return Ok(Vec::new());
    }
    let view = WithoutSubtree {
        source: doc,
        excluded:
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "doc.node already resolved excluded successfully on this same immutable navigator; ancestry checks perform no edits.")]
        doc.storage_resolve(excluded)?,
    };
    canonical_octets(
        opts.signature_subtree(crate::dom::NodeRef::new(&view, anchor.handle())),
        Some(meter),
    )
}

#[cfg(test)]
fn canonicalize_subtree_without(
    anchor: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    excluded: NodeHandle,
    opts: &CanonicalizationEngine,
) -> Result<String> {
    let meter = Meter::new(TransformBudget::unlimited());
    String::from_utf8(canonicalize_subtree_octets_without(
        anchor, excluded, opts, &meter,
    )?)
    .map_err(|error| {
        crate::Error::invalid_encoding(crate::Position::START)
            .with_context(error.to_string())
            .with_source(error)
    })
}

fn canonicalize_selection(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    selection: &NodeSelection,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<Vec<u8>> {
    match selection {
        NodeSelection::Subtree {
            anchor,
            include_comments,
            excluded,
        } => {
            let opts = opts
                .clone()
                .with_comments(opts.comments() && *include_comments);
            if let Some(excluded) = excluded {
                canonicalize_subtree_octets_without(
                    crate::dom::NodeRef::new(config_doc, *anchor),
                    *excluded,
                    &opts,
                    meter,
                )
            } else {
                canonical_octets(
                    opts.signature_subtree(crate::dom::NodeRef::new(config_doc, *anchor)),
                    Some(meter),
                )
            }
        }
        NodeSelection::Subset(set) => canonical_octets(
            opts.signature_subset_metered(doc, set, |steps| meter.charge(steps)),
            Some(meter),
        ),
    }
}

fn caller_visible_selection(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    selection: &NodeSelection,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<CanonicalCoverage> {
    match selection {
        NodeSelection::Subtree {
            anchor,
            include_comments,
            excluded,
        } => caller_visible_subtree(
            NodeRef::new(config_doc, *anchor),
            *include_comments,
            *excluded,
            opts,
            meter,
        ),
        NodeSelection::Subset(set) => caller_visible_nodes(doc, set, opts, meter),
    }
}

#[cfg(test)]
fn selection_len(config_doc: &(impl Navigator + ?Sized), selection: &NodeSelection) -> usize {
    match selection {
        NodeSelection::Subtree {
            anchor,
            include_comments,
            excluded,
        } => {
            let mut set = BTreeSet::new();
            subtree_into_set(
                crate::dom::NodeRef::new(config_doc, *anchor),
                *include_comments,
                &mut set,
            );
            if let Some(excluded) = excluded {
                remove_subtree_from_set_with_namespaces(
                    crate::dom::NodeRef::new(config_doc, *excluded),
                    &mut set,
                    false,
                );
            }
            set.len()
        }
        NodeSelection::Subset(set) => set.len(),
    }
}

/// Canonicalize a transform-chain state to bytes with the given options.
/// Use [`CanonicalizationEngine::canonicalize_subset`] for a node-set.
/// For an octet stream, first parse it into a document (§4.3.3.2).
fn c14n_of_state(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    state: State,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<State> {
    match state {
        State::Nodes { selection, .. } => {
            let (bytes, covered) = canonicalize_covered(doc, config_doc, &selection, opts, meter)?;
            Ok(State::Octets {
                bytes,
                from_nodes: Some(covered),
            })
        }
        State::Octets { bytes, .. } => {
            // Base64/XSLT output is a new XML octet stream, not a selection in the caller's
            // navigator; parsing it is required before applying a subsequent C14N transform.
            let text = String::from_utf8(bytes)
                .map_err(|_e| err("canonicalization input octets are not UTF-8"))?;
            let parsed = super::transform_reader::parse(&text, meter)?;
            let parsed = NamespaceAxisView::from_document_with_admission(&parsed, |count| {
                meter.charge(count as u64)
            })?;
            let mut set = BTreeSet::new();
            admitted_subtree_into_set(
                crate::dom::NodeRef::new(&parsed, parsed.root_handle()),
                opts.comments(),
                &mut set,
                None,
                meter,
            )?;
            // These octets come from a *different* document, so they carry no node identity here.
            Ok(State::octets(canonical_octets(
                opts.signature_subset_metered(&parsed, &set, |steps| meter.charge(steps)),
                Some(meter),
            )?))
        }
    }
}

/// Apply one transform to the chain state.
fn apply_transform(
    signature: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    state: State,
    alg: &str,
    tnode: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    meter: &Meter,
    xpath_cache: &mut XPathCache,
) -> Result<State> {
    let doc = signature.document();
    let config_doc = tnode.document();
    match alg {
        TRANSFORM_ENVELOPED => {
            let State::Nodes { selection, anchor } = state else {
                return Err(err(
                    "enveloped-signature transform requires a node-set input",
                ));
            };
            let selection = match selection {
                NodeSelection::Subtree {
                    anchor,
                    include_comments,
                    excluded,
                } => NodeSelection::Subtree {
                    anchor,
                    include_comments,
                    excluded: if signature.handle() == anchor
                        || signature
                            .ancestors()
                            .any(|ancestor| ancestor.handle() == anchor)
                    {
                        Some(signature.handle())
                    } else {
                        excluded
                    },
                },
                NodeSelection::Subset(mut set) => {
                    admitted_remove_subtree(signature, &mut set, true, meter)?;
                    NodeSelection::Subset(set)
                }
            };
            Ok(State::Nodes { selection, anchor })
        }
        TRANSFORM_BASE64 => {
            let text = match &state {
                State::Nodes { selection, .. } => {
                    let mut text = String::new();
                    let nodes = caller_visible_selection(
                        doc,
                        config_doc,
                        selection,
                        &crate::c14n::CanonicalizationEngine::builder().build(),
                        meter,
                    )?;
                    for node in nodes.nodes {
                        let node = crate::dom::NodeRef::new(doc, node);
                        if matches!(node.kind(), NodeKind::Text | NodeKind::CData) {
                            let value = node.string_value();
                            meter.charge(value.len() as u64)?;
                            text.push_str(&value);
                        }
                    }
                    text
                }
                State::Octets { bytes, .. } => str::from_utf8(bytes)
                    .map_err(|_e| err("base64 Transform input is not UTF-8"))?
                    .to_string(),
            };
            if matches!(state, State::Octets { .. }) {
                meter.charge(text.len() as u64)?;
            }
            let decoded = base64::decode(&text)
                .ok_or_else(|| err("base64 Transform input is not valid base64"))?;
            Ok(State::octets(decoded))
        }
        TRANSFORM_XPATH => {
            let State::Nodes { selection, anchor } = state else {
                return Err(err("XPath transform requires a node-set input"));
            };
            let NodeSelection::Subset(set) = selection else {
                return Err(err(
                    "XPath transform requires a per-element namespace-axis source",
                ));
            };
            Ok(State::Nodes {
                selection: NodeSelection::Subset(xpath_filter(
                    doc,
                    &set,
                    tnode,
                    meter,
                    xpath_cache,
                )?),
                anchor,
            })
        }
        TRANSFORM_XSLT => {
            if !meter.xslt_transforms() {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("XSLT signature transforms require runtime opt-in"));
            }
            Ok(State::octets(xslt_transform(doc, tnode, &state, meter)?))
        }
        a if is_c14n_alg(a) => {
            c14n_of_state(doc, config_doc, state, &c14n_options_at(tnode, a)?, meter)
        }
        _ => Err(crate::Error::unsupported_feature(crate::Position::START)
            .with_context("unsupported Reference transform")),
    }
}

/// The nodes of `set` that exist in the caller's document, in document order.
///
/// Namespace nodes are dropped: they are synthetic nodes supplied only for `XPath` and
/// canonicalization (see [`verify`]) and have no counterpart in the caller's document.
fn caller_visible_nodes(
    doc: &(impl Navigator + ?Sized),
    set: &BTreeSet<NodeHandle>,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<CanonicalCoverage> {
    let mut nodes = Vec::new();
    for &handle in set {
        meter.charge(1)?;
        let node = NodeRef::new(doc, handle);
        let covered = match node.kind() {
            NodeKind::Element
            | NodeKind::Text
            | NodeKind::CData
            | NodeKind::ProcessingInstruction => true,
            NodeKind::Comment => opts.comments(),
            NodeKind::Attribute => {
                let Some(owner) = node.parent().filter(|owner| set.contains(&owner.handle()))
                else {
                    continue;
                };
                literal_attribute_covered(node, owner, opts, meter, |handle| set.contains(&handle))?
            }
            _ => false,
        };
        if covered {
            nodes.push(handle);
        }
    }
    meter.charge(nodes.len() as u64)?;
    let nodes_by_id = if nodes.is_sorted_by(|&left, &right| doc.document_order(left, right).is_le())
    {
        None
    } else {
        let by_id = nodes.clone().into_boxed_slice();
        nodes.sort_unstable_by(|&left, &right| doc.document_order(left, right));
        Some(by_id)
    };
    let mut complete_namespaces = Vec::new();
    for &handle in &nodes {
        let node = crate::dom::NodeRef::new(doc, handle);
        let Some(element) = node.as_element() else {
            continue;
        };
        if namespace_context_complete(element, opts, meter, |handle| set.contains(&handle))? {
            meter.charge(1)?;
            complete_namespaces.push(handle);
        }
    }
    complete_namespaces.sort_unstable();
    Ok(CanonicalCoverage {
        nodes: nodes.into_boxed_slice(),
        nodes_by_id,
        complete_namespaces: complete_namespaces.into_boxed_slice(),
    })
}

fn literal_attribute_covered<N: Navigator + ?Sized>(
    node: NodeRef<'_, N>,
    owner: NodeRef<'_, N>,
    opts: &CanonicalizationEngine,
    meter: &Meter,
    selected: impl Fn(NodeHandle) -> bool,
) -> Result<bool> {
    if opts.mode() != CanonicalizationMode::InclusiveXml11
        || node.namespace_uri() != Some(crate::XML_NS_URI)
        || node.local_name() != Some("base")
    {
        return Ok(true);
    }
    for ancestor in owner.ancestors() {
        meter.charge(1)?;
        if selected(ancestor.handle()) {
            break;
        }
        for attribute in ancestor
            .as_element()
            .into_iter()
            .flat_map(ElementRef::attributes)
        {
            meter.charge(1)?;
            if attribute.namespace_uri() == Some(crate::XML_NS_URI)
                && attribute.local_name() == "base"
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn namespace_context_complete<N: Navigator + ?Sized>(
    element: ElementRef<'_, N>,
    opts: &CanonicalizationEngine,
    meter: &Meter,
    selected: impl Fn(NodeHandle) -> bool,
) -> Result<bool> {
    let mut complete = true;
    admitted_namespaces(element.as_node(), meter, |namespace| {
        complete &= namespace_rendered(element, namespace, opts, meter, &selected)?;
        Ok(())
    })?;
    Ok(complete)
}

/// Whether canonicalizing `element` authenticates the in-scope binding `namespace`.
fn namespace_rendered<N: Navigator + ?Sized>(
    element: ElementRef<'_, N>,
    namespace: NodeRef<'_, N>,
    opts: &CanonicalizationEngine,
    meter: &Meter,
    selected: &impl Fn(NodeHandle) -> bool,
) -> Result<bool> {
    let Some((prefix, _)) = namespace.raw_namespace_binding() else {
        return Ok(false);
    };
    if prefix == Some(Atom::XML) {
        return Ok(true);
    }
    let node = element.as_node();
    let doc = node.document();
    let mut emitted = opts.mode() != CanonicalizationMode::Exclusive
        || node.raw_qname().is_some_and(|name| name.prefix == prefix)
        || opts.inclusive_prefixes().iter().any(|included| {
            included.as_str() == prefix.map_or("#default", |prefix| doc.interner().resolve(prefix))
        });
    if !emitted && prefix.is_some() {
        for attribute in element.attributes() {
            meter.charge(1)?;
            if selected(attribute.as_node().handle()) && attribute.raw_qname().prefix == prefix {
                emitted = true;
                break;
            }
        }
    }
    Ok(selected(namespace.handle()) && emitted)
}

/// The namespace declarations in scope on the current branch of a document-order walk, so that
/// each element reads its bindings without walking its ancestors.
#[derive(Default)]
struct InScopeNamespaces<'a> {
    bindings: SmallVec<[ScopedBinding<'a>; 4]>,
    nearest: BTreeMap<&'a str, usize>,
}

struct ScopedBinding<'a> {
    prefix: &'a str,
    position: usize,
    shadowed: Option<usize>,
    active: bool,
    visible: bool,
}

impl<'a> InScopeNamespaces<'a> {
    /// Enter the declarations of an ancestor of the walk's root. Ancestors are entered nearest
    /// first, so a prefix that is already in scope keeps its nearer binding.
    fn inherit<N: Navigator + ?Sized>(
        &mut self,
        doc: &'a N,
        position: usize,
        meter: &Meter,
    ) -> Result<()> {
        let mut namespace = doc.storage_first_namespace(position);
        while let Some(declaration) = namespace {
            meter.charge(1)?;
            if let Some(prefix) = scoped_prefix(doc, declaration)
                && let Entry::Vacant(entry) = self.nearest.entry(prefix)
            {
                let active = is_active_namespace_declaration(doc, declaration);
                entry.insert(self.bindings.len());
                self.bindings.push(ScopedBinding {
                    prefix,
                    position: declaration,
                    // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "inherited entries form a permanent prefix: both traversal callers take every truncate mark after inherit_ancestors, so an inherited entry is never popped and its shadowed field is never read")]
                    shadowed: None,
                    active,
                    visible: active,
                });
            }
            namespace = doc.storage_next_namespace(declaration);
        }
        Ok(())
    }

    /// Enter the declarations of the node at `position`. The first declaration of a prefix on one
    /// node wins, and it hides the declaration of that prefix on any ancestor.
    fn declare<N: Navigator + ?Sized>(
        &mut self,
        doc: &'a N,
        position: usize,
        meter: &Meter,
    ) -> Result<()> {
        let start = self.bindings.len();
        let mut namespace = doc.storage_first_namespace(position);
        while let Some(declaration) = namespace {
            meter.charge(1)?;
            let Some(prefix) = scoped_prefix(doc, declaration) else {
                namespace = doc.storage_next_namespace(declaration);
                continue;
            };
            let shadowed = self.nearest.get(prefix).copied();
            if shadowed.is_none_or(|index| index < start) {
                if let Some(index) = shadowed {
                    self.bindings[index].visible = false;
                }
                let active = is_active_namespace_declaration(doc, declaration);
                self.nearest.insert(prefix, self.bindings.len());
                self.bindings.push(ScopedBinding {
                    prefix,
                    position: declaration,
                    shadowed,
                    active,
                    visible: active,
                });
            }
            namespace = doc.storage_next_namespace(declaration);
        }
        Ok(())
    }

    /// Leave every declaration entered after the first `len`.
    fn truncate(&mut self, len: usize) {
        while self.bindings.len() > len
            && let Some(binding) = self.bindings.pop()
        {
            if let Some(index) = binding.shadowed {
                self.bindings[index].visible = self.bindings[index].active;
                self.nearest.insert(binding.prefix, index);
            } else {
                self.nearest.remove(binding.prefix);
            }
        }
    }

    /// [`namespace_context_complete`] for a fully selected subtree, reading the bindings from this
    /// scope instead of from the ancestors of `element`.
    fn context_complete<N: Navigator + ?Sized>(
        &self,
        element: ElementRef<'_, N>,
        opts: &CanonicalizationEngine,
        meter: &Meter,
    ) -> Result<bool> {
        let doc = element.as_node().document();
        for binding in self.bindings.iter().filter(|binding| binding.visible) {
            meter.charge(1)?;
            let namespace = NodeRef::from_position(doc, binding.position);
            if !namespace_rendered(element, namespace, opts, meter, &|_| true)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The prefix that the declaration at `position` binds, or `None` for the `xml` prefix, which
/// [`namespace_rendered`] always authenticates and the scope therefore does not track.
fn scoped_prefix<N: Navigator + ?Sized>(doc: &N, position: usize) -> Option<&str> {
    let prefix = doc.storage_namespace_node_name(position).unwrap_or("");
    (prefix != "xml").then_some(prefix)
}

fn caller_visible_subtree<N: Navigator + ?Sized>(
    root: NodeRef<'_, N>,
    include_comments: bool,
    excluded: Option<NodeHandle>,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<CanonicalCoverage> {
    if Some(root.handle()) == excluded {
        return Ok(CanonicalCoverage::default());
    }
    let mut coverage = SubtreeCoverage::new(root, include_comments, opts, meter);
    coverage.inherit_ancestors()?;
    let mut pending = vec![(root, coverage.scope.bindings.len())];
    while let Some((node, parent_scope)) = pending.pop() {
        coverage.scope.truncate(parent_scope);
        if node.kind() == NodeKind::Element {
            coverage.enter_element(node.position())?;
        } else {
            coverage.visit_leaf(node.position())?;
        }
        let start = pending.len();
        let node_scope = coverage.scope.bindings.len();
        pending.extend(
            node.children()
                .filter(|child| Some(child.handle()) != excluded)
                .map(|child| (child, node_scope)),
        );
        pending[start..].reverse();
    }
    coverage.finish()
}

/// The [`CanonicalCoverage`] of a fully selected subtree, built node by node in document order.
/// Every node except the root is charged once for its visit.
struct SubtreeCoverage<'a, 'o, N: Navigator + ?Sized> {
    doc: &'a N,
    root: usize,
    include_comments: bool,
    opts: &'o CanonicalizationEngine,
    meter: &'o Meter,
    scope: InScopeNamespaces<'a>,
    nodes: Vec<NodeHandle>,
    complete_namespaces: Vec<NodeHandle>,
    /// The first failure, which the canonicalization walk reports only as its own error.
    error: Option<crate::Error>,
}

impl<'a, 'o, N: Navigator + ?Sized> SubtreeCoverage<'a, 'o, N> {
    fn new(
        root: NodeRef<'a, N>,
        include_comments: bool,
        opts: &'o CanonicalizationEngine,
        meter: &'o Meter,
    ) -> Self {
        Self {
            doc: root.document(),
            root: root.position(),
            include_comments,
            opts,
            meter,
            scope: InScopeNamespaces::default(),
            nodes: Vec::new(),
            complete_namespaces: Vec::new(),
            error: None,
        }
    }

    /// Charges the root and enters the declarations that its ancestors put in scope.
    fn inherit_ancestors(&mut self) -> Result<()> {
        let (doc, meter) = (self.doc, self.meter);
        meter.charge(1)?;
        let mut ancestor = doc.storage_parent(self.root);
        while let Some(position) = ancestor {
            meter.charge(1)?;
            self.scope.inherit(doc, position, meter)?;
            ancestor = doc.storage_parent(position);
        }
        Ok(())
    }

    /// Records the element at `position` and enters its declarations. Returns the scope to
    /// restore after its subtree.
    fn enter_element(&mut self, position: usize) -> Result<usize> {
        let (doc, opts, meter) = (self.doc, self.opts, self.meter);
        let is_root = position == self.root;
        if !is_root {
            meter.charge(1)?;
        }
        let node = NodeRef::from_position(doc, position);
        meter.charge(1)?;
        self.nodes.push(node.handle());
        let parent_scope = self.scope.bindings.len();
        self.scope.declare(doc, position, meter)?;
        let element = node.as_element().expect("element kind");
        for attribute in element.attributes() {
            meter.charge(1)?;
            if !is_root
                || literal_attribute_covered(attribute.as_node(), node, opts, meter, |_| false)?
            {
                meter.charge(1)?;
                self.nodes.push(attribute.as_node().handle());
            }
        }
        let complete = if doc.storage_namespace_axis_nodes(position).is_some() {
            namespace_context_complete(element, opts, meter, |_| true)?
        } else {
            let complete = self.scope.context_complete(element, opts, meter)?;
            debug_assert!(
                namespace_context_complete(
                    element,
                    opts,
                    &Meter::new(TransformBudget::unlimited()),
                    |_| true,
                )
                .is_ok_and(|ancestor_walk| ancestor_walk == complete),
                "in-scope stack and ancestor walk disagree on namespace coverage",
            );
            complete
        };
        if complete {
            meter.charge(1)?;
            self.complete_namespaces.push(node.handle());
        }
        Ok(parent_scope)
    }

    /// Records the node at `position`, which is not an element.
    fn visit_leaf(&mut self, position: usize) -> Result<()> {
        if position != self.root {
            self.meter.charge(1)?;
        }
        let node = NodeRef::from_position(self.doc, position);
        let covered = match node.kind() {
            NodeKind::Text | NodeKind::CData | NodeKind::ProcessingInstruction => true,
            NodeKind::Comment => self.include_comments && self.opts.comments(),
            _ => false,
        };
        if covered {
            self.meter.charge(1)?;
            self.nodes.push(node.handle());
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn fail(&mut self, error: crate::Error) -> CanonicalizerError {
        let signal = CanonicalizerError::from(error.clone());
        self.error.get_or_insert(error);
        signal
    }

    fn finish(&mut self) -> Result<CanonicalCoverage> {
        let (doc, meter) = (self.doc, self.meter);
        let nodes = mem::take(&mut self.nodes);
        let mut complete_namespaces = mem::take(&mut self.complete_namespaces);
        meter.charge(nodes.len() as u64)?;
        debug_assert!(
            nodes.is_sorted_by(|&left, &right| doc.document_order(left, right).is_le()),
            "a pre-order walk with attributes after their element is in document order",
        );
        let nodes_by_id = if nodes.is_sorted() {
            None
        } else {
            let mut by_id = nodes.clone();
            by_id.sort_unstable();
            Some(by_id.into_boxed_slice())
        };
        complete_namespaces.sort_unstable();
        Ok(CanonicalCoverage {
            nodes: nodes.into_boxed_slice(),
            nodes_by_id,
            complete_namespaces: complete_namespaces.into_boxed_slice(),
        })
    }
}

/// Positions in a [`WithoutSubtree`] view are those of its source, so one observer serves both.
impl<V: Navigator + ?Sized, N: Navigator + ?Sized> WalkObserver<V> for SubtreeCoverage<'_, '_, N> {
    type Mark = usize;

    fn open(&mut self, element: ElementRef<'_, V>) -> result::Result<usize, CanonicalizerError> {
        self.enter_element(element.as_node().position())
            .map_err(|error| self.fail(error))
    }

    fn close(&mut self, mark: usize) {
        self.scope.truncate(mark);
    }

    fn leaf(&mut self, node: NodeRef<'_, V>) -> result::Result<(), CanonicalizerError> {
        self.visit_leaf(node.position())
            .map_err(|error| self.fail(error))
    }
}

/// [`canonicalize_selection`] together with [`caller_visible_selection`]. A subtree selection
/// records its coverage during its canonicalization walk.
fn canonicalize_covered(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    selection: &NodeSelection,
    opts: &CanonicalizationEngine,
    meter: &Meter,
) -> Result<(Vec<u8>, CanonicalCoverage)> {
    let NodeSelection::Subtree {
        anchor,
        include_comments,
        excluded,
    } = *selection
    else {
        let covered = caller_visible_selection(doc, config_doc, selection, opts, meter)?;
        return Ok((
            canonicalize_selection(doc, config_doc, selection, opts, meter)?,
            covered,
        ));
    };
    if Some(anchor) == excluded {
        config_doc.node(anchor)?;
        return Ok((Vec::new(), CanonicalCoverage::default()));
    }
    let root = NodeRef::new(config_doc, anchor);
    let mut coverage = SubtreeCoverage::new(root, include_comments, opts, meter);
    coverage.inherit_ancestors()?;
    let engine = opts
        .clone()
        .with_comments(opts.comments() && include_comments);
    let octets = if let Some(excluded) = excluded {
        if !config_doc
            .node(excluded)?
            .ancestors()
            .any(|node| node == root)
        {
            return Err(err("enveloped Signature is outside the referenced subtree"));
        }
        let view = WithoutSubtree {
            source: config_doc,
            excluded:
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "config_doc.node(excluded)? immediately above already verified that excluded belongs to config_doc.")]
                config_doc.storage_resolve(excluded)?,
        };
        canonical_octets(
            engine.signature_observed_subtree(NodeRef::new(&view, anchor), &mut coverage),
            // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "Removing the work meter allows unbounded canonicalization work.")]
            Some(meter),
        )
    } else {
        canonical_octets(
            engine.signature_observed_subtree(root, &mut coverage),
            Some(meter),
        )
    };
    let octets = octets.map_err(|error| coverage.error.take().unwrap_or(error))?;
    Ok((octets, coverage.finish()?))
}

/// Dereference a reference and run its transform chain, producing the canonical octets to digest
/// together with a record of what those octets cover.
///
/// Returns `Ok(None)` for a reference with an external URI.
/// Exemel never fetches external resources, preventing XXE through reference resolution.
/// It cannot resolve or verify such a reference.
/// The caller records this rather than returning an error, so verification still checks any in-document references.
fn reference_octets(
    signature: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    config_doc: &(impl Navigator + ?Sized),
    ids: &model::IdIndex,
    reference: &model::Reference,
    meter: &Meter,
    namespaces_are_per_element: bool,
    xpath_cache: &mut XPathCache,
) -> Result<Option<(Vec<u8>, SignedReference)>> {
    let doc = signature.document();
    let Some((anchor, mut state)) = reference_input(
        doc,
        config_doc,
        ids,
        reference,
        namespaces_are_per_element,
        meter,
    )?
    else {
        return Ok(None);
    };
    for (alg, tnode) in &reference.transforms {
        state = apply_transform(
            signature,
            state,
            alg,
            crate::dom::NodeRef::new(config_doc, *tnode),
            meter,
            xpath_cache,
        )?;
    }
    // A final node-set uses the XML Signature default: inclusive C14N 1.0 without comments.
    let (octets, covered) = match state {
        State::Nodes { selection, .. } => {
            let engine = crate::c14n::CanonicalizationEngine::builder().build();
            let (octets, covered) =
                canonicalize_covered(doc, config_doc, &selection, &engine, meter)?;
            (octets, Some(covered))
        }
        State::Octets { bytes, from_nodes } => (bytes, from_nodes),
    };
    Ok(Some((
        octets,
        signed_reference(reference, anchor, covered, doc.storage_edit_observer()),
    )))
}

fn reference_input(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    ids: &model::IdIndex,
    reference: &model::Reference,
    namespaces_are_per_element: bool,
    meter: &Meter,
) -> Result<Option<(NodeHandle, State)>> {
    let Some((anchor, include_comments)) =
        model::same_document_reference(config_doc, ids, &reference.uri)?
    else {
        return Ok(None);
    };
    let selection = if namespaces_are_per_element {
        let mut set = BTreeSet::new();
        admitted_subtree_into_set(
            crate::dom::NodeRef::new(doc, anchor),
            include_comments,
            &mut set,
            None,
            meter,
        )?;
        NodeSelection::Subset(set)
    } else {
        NodeSelection::Subtree {
            anchor,
            include_comments,
            excluded: None,
        }
    };
    Ok(Some((anchor, State::Nodes { selection, anchor })))
}

fn signed_reference(
    reference: &model::Reference,
    anchor: NodeHandle,
    covered: Option<CanonicalCoverage>,
    edits: crate::dom::EditObserver,
) -> SignedReference {
    let (nodes, nodes_by_id, complete_namespaces) = covered.map_or_else(
        || (None, None, Box::default()),
        |covered| {
            (
                Some(covered.nodes),
                covered.nodes_by_id,
                covered.complete_namespaces,
            )
        },
    );
    SignedReference {
        uri: reference.uri.clone(),
        anchor: Some(anchor),
        nodes,
        nodes_by_id,
        complete_namespaces,
        edits,
    }
}

fn reference_octets_from_source<N: Navigator + ?Sized>(
    signature: crate::dom::NodeRef<'_, N>,
    namespace_view: Option<&NamespaceAxisView<'_, N>>,
    ids: &model::IdIndex,
    reference: &model::Reference,
    meter: &Meter,
    xpath_cache: &mut XPathCache,
) -> Result<Option<(Vec<u8>, SignedReference)>> {
    let doc = signature.document();
    let needs_namespace_axis = reference_needs_namespace_axis(reference);
    if let Some(view) = namespace_view {
        reference_octets(
            crate::dom::NodeRef::new(view, signature.handle()),
            doc,
            ids,
            reference,
            meter,
            needs_namespace_axis,
            xpath_cache,
        )
    } else {
        reference_octets(
            signature,
            doc,
            ids,
            reference,
            meter,
            needs_namespace_axis,
            xpath_cache,
        )
    }
}

fn reference_needs_namespace_axis(reference: &model::Reference) -> bool {
    reference
        .transforms
        .iter()
        .any(|(algorithm, _)| algorithm.as_ref() == TRANSFORM_XPATH)
}

fn references_need_namespace_axis(references: &[model::Reference]) -> bool {
    references.iter().any(reference_needs_namespace_axis)
}

fn incremental_transform_prefix(reference: &model::Reference) -> Option<usize> {
    let prefix = reference.transforms.len()
        - usize::from(
            reference
                .transforms
                .last()
                .is_some_and(|(algorithm, _)| is_c14n_alg(algorithm)),
        );
    reference.transforms[..prefix]
        .iter()
        .all(|(algorithm, _)| matches!(algorithm.as_ref(), TRANSFORM_ENVELOPED | TRANSFORM_XPATH))
        .then_some(prefix)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the reference borrows source views, operation state and caller resources"
)]
async fn incremental_reference(
    doc: &(impl Navigator + ?Sized),
    config_doc: &(impl Navigator + ?Sized),
    ids: &model::IdIndex,
    signature: NodeHandle,
    reference: &model::Reference,
    meter: &Meter,
    xpath_cache: &mut XPathCache,
    id: usize,
    memory: &(dyn Memory + Sync),
    exchange: &super::navigator_crypto::Exchange,
) -> Result<CheckedReference> {
    let per_element = reference_needs_namespace_axis(reference);
    let resolved = if let Some(prefix) = incremental_transform_prefix(reference) {
        let Some((anchor, mut state)) =
            reference_input(doc, config_doc, ids, reference, per_element, meter)?
        else {
            return Ok(CheckedReference {
                uri: reference.uri.clone(),
                digest_matched: false,
                signed: None,
            });
        };
        for (algorithm, node) in &reference.transforms[..prefix] {
            state = apply_transform(
                crate::dom::NodeRef::new(doc, signature),
                state,
                algorithm,
                crate::dom::NodeRef::new(config_doc, *node),
                meter,
                xpath_cache,
            )?;
        }
        let selection = state
            .into_selection()
            .expect("the reference input and its enveloped and XPath transforms keep a node-set");
        let engine = if let Some((algorithm, node)) = reference.transforms.get(prefix) {
            c14n_options_at(crate::dom::NodeRef::new(config_doc, *node), algorithm)?
        } else {
            crate::c14n::CanonicalizationEngine::builder().build()
        }
        .with_output_chunk_size(exchange.output_chunk_size());
        let covered = caller_visible_selection(doc, config_doc, &selection, &engine, meter)?;
        let algorithm = reference.digest_method.to_string();
        let digest = match &selection {
            NodeSelection::Subset(set) => {
                exchange
                    .canonical_digest(
                        algorithm,
                        id,
                        engine.canonicalize_subset(doc, set.iter().copied(), memory),
                        Some(meter),
                    )
                    .await?
            }
            NodeSelection::Subtree {
                anchor,
                include_comments,
                excluded,
            } => {
                let engine = engine
                    .clone()
                    .with_comments(engine.comments() && *include_comments)
                    .with_output_chunk_size(exchange.output_chunk_size());
                if let Some(excluded) = excluded {
                    if excluded == anchor {
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "canonical_digest with an empty chunk iterator only awaits Start and Finish replies and returns Ok; no fallible chunk or meter operation runs")]
                        exchange
                            .canonical_digest(
                                algorithm,
                                id,
                                iter::empty(),
                                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "the chunk iterator is empty, so canonical_digest never reaches its optional meter charge")]
                                Some(meter),
                            )
                            .await?
                    } else {
                        let view = WithoutSubtree {
                            source: config_doc,
                            excluded:
                                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "excluded is the validated signature handle obtained from the same immutable config navigator; envelope selection cannot manufacture another handle")]
                                config_doc.storage_resolve(*excluded)?,
                        };
                        exchange
                            .canonical_digest(
                                algorithm,
                                id,
                                engine.canonicalize_subtree(
                                    crate::dom::NodeRef::new(&view, *anchor),
                                    memory,
                                ),
                                Some(meter),
                            )
                            .await?
                    }
                } else {
                    exchange
                        .canonical_digest(
                            algorithm,
                            id,
                            engine.canonicalize_subtree(
                                crate::dom::NodeRef::new(config_doc, *anchor),
                                memory,
                            ),
                            Some(meter),
                        )
                        .await?
                }
            }
        };
        Some((
            digest,
            signed_reference(
                reference,
                anchor,
                Some(covered),
                doc.storage_edit_observer(),
            ),
        ))
    } else if let Some((octets, signed)) = reference_octets(
        crate::dom::NodeRef::new(doc, signature),
        config_doc,
        ids,
        reference,
        meter,
        per_element,
        xpath_cache,
    )? {
        Some((
            exchange
                .digest(reference.digest_method.to_string(), octets)
                .await,
            signed,
        ))
    } else {
        None
    };
    let (digest_matched, signed) = match resolved {
        Some((digest, signed)) => (
            digest_matches(&digest, &reference.digest_value)?,
            Some(signed),
        ),
        None => (false, None),
    };
    Ok(CheckedReference {
        uri: reference.uri.clone(),
        digest_matched,
        signed,
    })
}

/// Reserves the next digest context ID of a verification operation.
fn take_digest_id(next_id: &mut usize) -> Result<usize> {
    let id = *next_id;
    *next_id = id
        .checked_add(1)
        .ok_or_else(|| err("too many digest contexts"))?;
    Ok(id)
}

pub(super) async fn check_references_incremental<N: Navigator + ?Sized>(
    signature: crate::dom::NodeRef<'_, N>,
    references: Vec<model::Reference>,
    meter: Meter,
    ids: &model::IdIndex,
    next_id: &mut usize,
    memory: &(dyn Memory + Sync),
    exchange: &super::navigator_crypto::Exchange,
) -> Result<Vec<CheckedReference>> {
    let doc = signature.document();
    let view = if references_need_namespace_axis(&references) {
        Some(NamespaceAxisView::from_document_with_admission(
            doc,
            |count| meter.charge(count as u64),
        )?)
    } else {
        None
    };
    let mut cache = XPathCache::new();
    let mut checked = Vec::with_capacity(references.len());
    for reference in references {
        let id = take_digest_id(next_id)?;
        checked.push(if let Some(view) = &view {
            incremental_reference(
                view,
                doc,
                ids,
                signature.handle(),
                &reference,
                &meter,
                &mut cache,
                id,
                memory,
                exchange,
            )
            .await?
        } else {
            incremental_reference(
                doc,
                doc,
                ids,
                signature.handle(),
                &reference,
                &meter,
                &mut cache,
                id,
                memory,
                exchange,
            )
            .await?
        });
    }
    meter.finish()?;
    Ok(checked)
}

/// Whether the position of `signed` resembles an XML Signature Wrapping attack. See
/// [`Verification::suspicious_wrapping`].
fn is_suspicious_wrapping(doc: &(impl Navigator + ?Sized), signed: &SignedReference) -> bool {
    let Some(anchor) = signed.anchor else {
        return false;
    };
    let anchor = crate::dom::NodeRef::new(doc, anchor);
    if anchor.kind() != NodeKind::Element {
        return false;
    }
    // (1) The signed content was relocated inside a signature (typically a `ds:Object`), so the
    //     copy at the application-visible position is not the one that was signed.
    if anchor.ancestors().any(|a| is_dsig(a, "Signature")) {
        return true;
    }
    // (2) A same-named sibling is not covered, so a "first matching child" lookup can read it
    //     instead of the signed element.
    let (Some(parent), Some(element)) = (anchor.parent(), anchor.as_element()) else {
        return false;
    };
    // Names of one document share its interner, so equal atoms mean equal names.
    let name = element.raw_expanded_name();
    parent.child_elements().any(|sibling| {
        sibling.as_node() != anchor
            && sibling.raw_expanded_name() == name
            && !signed.covers(sibling.as_node().handle())
    })
}

fn authenticated_verdict(
    signature: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    references: Vec<CheckedReference>,
) -> Verification {
    let doc = signature.document();
    let references_valid = references
        .iter()
        .all(|reference| reference.signed.is_none() || reference.digest_matched);
    let external_references_unresolved = references
        .iter()
        .any(|reference| reference.signed.is_none());
    let references: Vec<_> = if references_valid && !external_references_unresolved {
        references
            .into_iter()
            .filter_map(|reference| reference.signed)
            .collect()
    } else {
        Vec::new()
    };
    Verification {
        signature: signature.handle(),
        signature_valid: true,
        references_valid,
        external_references_unresolved,
        suspicious_wrapping: references
            .iter()
            .any(|signed| is_suspicious_wrapping(doc, signed)),
        references,
    }
}

async fn incremental_verification(
    signature: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    options: VerificationOptions,
    aggregate: Option<&Meter>,
    ids: &model::IdIndex,
    next_id: &mut usize,
    memory: &(dyn Memory + Sync),
    exchange: &super::navigator_crypto::Exchange,
) -> Result<Verification> {
    let doc = signature.document();
    let sig = model::parse_with_budget(signature, aggregate)?;
    let octets = signed_info_octets(doc, &sig, aggregate)?;
    if !exchange
        .verify(
            sig.sig_method.into_string(),
            octets,
            sig.value,
            sig.hmac_output_length,
        )
        .await
    {
        return Ok(Verification::unauthenticated(signature.handle()));
    }
    let references = check_references_incremental(
        signature,
        sig.references,
        Meter::configured(options, aggregate),
        ids,
        next_id,
        memory,
        exchange,
    )
    .await?;
    Ok(authenticated_verdict(signature, references))
}

/// Verifies like [`verify`], but hashes node selections in chunks with buffer memory that you supply.
///
/// The [`VerifyRequest`] for `SignedInfo` comes first, before any work on the references.
/// A node selection uses `XPath` or enveloped-signature filters, then optional canonicalization.
/// For such a reference, the operation sends these requests:
///
/// - One [`DigestStartRequest`](crate::dsig::DigestStartRequest).
/// - One [`DigestUpdateRequest`](crate::dsig::DigestUpdateRequest) for each chunk.
/// - One [`DigestFinishRequest`](crate::dsig::DigestFinishRequest).
///
/// Each chunk has at most 65,536 bytes by default.
/// Other transform chains ask for a complete digest with a [`DigestRequest`].
/// Your code must support both kinds of request.
///
/// The digest IDs belong to this operation.
/// Release your digest contexts if the operation fails or if you drop it before the end.
/// The operation borrows the navigator and the memory while it waits for an answer.
/// It continues only when you answer a request.
/// Exemel starts no runtime, no background work, and no I/O.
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
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
///
/// let memory = GlobalPool::new();
/// let verdict = crypto.drive(dsig::verify_incremental(doc.resolve(signature)?, &memory)?)?;
/// assert!(verdict.is_valid() && verdict.covers(root));
/// assert!(crypto.0.is_empty());
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the errors of [`verify`].
/// Canonicalization can also fail after a digest context starts.
pub fn verify_incremental<'a>(
    signature: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Verification>> {
    verify_incremental_with_options(signature, &VerificationOptions::default(), memory)
}

/// Verifies like [`verify_incremental`], with the limits and the chunk size in `options`.
///
/// # Errors
///
/// Returns the errors of [`verify_with_options`].
/// Some errors can occur after a digest context starts.
pub fn verify_incremental_with_options<'a>(
    signature: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
    options: &VerificationOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Verification>> {
    let options = *options;
    let output_chunk_size = options.output_chunk_size();
    super::navigator_crypto::start(move |exchange| async move {
        let exchange = exchange.with_output_chunk_size(output_chunk_size);
        incremental_verification(
            signature,
            options,
            None,
            &model::IdIndex::new(),
            &mut 0,
            memory,
            &exchange,
        )
        .await
    })
}

/// Verifies the first signature like [`verify_first`], with chunked digests like [`verify_incremental`].
///
/// # Errors
///
/// Returns the errors of [`verify_first`].
/// Some errors can occur after a digest context starts.
pub fn verify_first_incremental<'a>(
    doc: &'a (impl Navigator + ?Sized),
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Verification>> {
    verify_first_incremental_with_options(doc, &VerificationOptions::default(), memory)
}

/// Verifies like [`verify_first_incremental`], with the limits and the chunk size in `options`.
///
/// # Errors
///
/// Returns the errors of [`verify_first_with_options`].
/// Some errors can occur after a digest context starts.
pub fn verify_first_incremental_with_options<'a>(
    doc: &'a (impl Navigator + ?Sized),
    options: &VerificationOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Verification>> {
    let signature = crate::dom::NodeRef::from_position(doc, doc.storage_root())
        .descendants()
        .find(|&node| is_dsig(node, "Signature"))
        .ok_or_else(|| err("no ds:Signature element found in the document"))?;
    verify_incremental_with_options(signature, options, memory)
}

/// Verifies every signature like [`verify_all`], with chunked digests like [`verify_incremental`].
///
/// The digest IDs stay different across all signatures in this operation.
/// Each signature gets its own transform budget, inside the shared operation budget.
///
/// # Errors
///
/// Returns the errors of [`verify_all`].
/// Some errors can occur after a digest context starts.
pub fn verify_all_incremental<'a>(
    doc: &'a (impl Navigator + ?Sized),
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Vec<Verification>>> {
    verify_all_incremental_with_options(doc, &VerificationOptions::default(), memory)
}

/// Verifies like [`verify_all_incremental`], with the limits and the chunk size in `options`.
///
/// # Errors
///
/// Returns the errors of [`verify_all_with_options`].
/// Some errors can occur after a digest context starts.
pub fn verify_all_incremental_with_options<'a>(
    doc: &'a (impl Navigator + ?Sized),
    options: &VerificationOptions,
    memory: &'a (dyn Memory + Sync),
) -> Result<SignatureStep<'a, Vec<Verification>>> {
    let options = *options;
    let output_chunk_size = options.output_chunk_size();
    let signatures = all_signatures(doc, options.max_signatures())?;
    super::navigator_crypto::start(move |exchange| async move {
        let exchange = exchange.with_output_chunk_size(output_chunk_size);
        let ids = model::IdIndex::new();
        let mut next_id = 0;
        let aggregate = Meter::new(options.operation_budget());
        let mut results = Vec::with_capacity(signatures.len());
        for signature in signatures {
            results.push(
                incremental_verification(
                    NodeRef::new(doc, signature),
                    options,
                    Some(&aggregate),
                    &ids,
                    &mut next_id,
                    memory,
                    &exchange,
                )
                .await?,
            );
        }
        Ok(results)
    })
}

/// Verifies one `ds:Signature` element and reports what it signed.
///
/// `signature` must be a `ds:Signature` element.
/// The operation first sends a [`VerifyRequest`] for `SignedInfo`.
/// Your code selects a trusted key and decides which algorithms it accepts.
/// The operation resolves references and runs transforms only after a `true` answer.
/// Then it sends a digest request for each reference.
///
/// The returned [`Verification`] identifies the signed nodes.
/// Use [`Verification::covers`] to bind the result to the content that your application reads.
/// A valid verdict alone does not show that this content is signed.
///
/// # Examples
///
/// Verify a signature, then make sure that it covers the text that you read:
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
/// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference]);
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
///
/// let verdict = crypto.drive(dsig::verify(doc.resolve(signature)?)?)?;
/// let text = doc.resolve(root)?.first_child().ok_or("no text")?;
/// assert_eq!(text.string_value(), "12");
/// assert!(verdict.is_valid() && verdict.covers(text.handle()));
/// assert!(dsig::verify(doc.resolve(root)?).is_err());
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns an error in these cases:
///
/// - `signature` is not a `ds:Signature` element, or its structure is not valid.
/// - The signature uses an unsupported URI, transform, or algorithm.
/// - Your code answers a digest request with an empty or oversized digest.
/// - Your code answers a request with an error.
///
/// A digest mismatch or a signature mismatch is not an error.
/// The returned [`Verification`] reports it.
pub fn verify(
    signature: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
) -> Result<SignatureStep<'_, Verification>> {
    verify_with_options(signature, &VerificationOptions::default())
}

/// Verifies like [`verify`], with options that limit the work of the transforms.
///
/// After the signature verifies, the signer controls the transform chain.
/// An `XPath` filter evaluates an expression for each node.
/// With the `dsig-xslt` feature and runtime permission, a transform can run any stylesheet.
/// The transform budget limits the `XPath` work, and it counts the XSLT work and output.
/// If the budget runs out, the operation returns an error.
/// Use [`TransformBudget::unlimited`](crate::dsig::TransformBudget::unlimited) only when you
/// trust every signer.
///
/// # Examples
///
/// Reference canonicalization uses one step for each output byte, so a budget of one step is too
/// small:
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
/// use exemel::dsig::{SignatureMethod, SigningOptions, TransformBudget, VerificationOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let reference = SignReference::new("", DigestMethod::from_uri(SHA1)).with_enveloped(true);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///     .with_references(vec![reference]);
/// let mut crypto = Crypto::default();
/// let signature = crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
///
/// let tiny = VerificationOptions::new().with_transform_budget(TransformBudget::new(1));
/// let result = crypto.drive(dsig::verify_with_options(doc.resolve(signature)?, &tiny)?);
/// let error = result.err().ok_or("expected an error")?;
/// assert_eq!(error.context(), Some("signature transform budget exhausted"));
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the errors of [`verify`], and an error when the transform budget runs out.
pub fn verify_with_options<'a>(
    signature: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
    options: &VerificationOptions,
) -> Result<SignatureStep<'a, Verification>> {
    verify_with_ids(
        signature,
        *options,
        None,
        model::IdIndex::new(),
        |verification| Ok(SignatureStep::Complete(verification)),
    )
}

fn verify_with_ids<'a, N, I, T, F>(
    signature: crate::dom::NodeRef<'a, N>,
    options: VerificationOptions,
    aggregate: Option<Meter>,
    ids: I,
    finish: F,
) -> Result<SignatureStep<'a, T>>
where
    N: Navigator + ?Sized,
    I: Borrow<model::IdIndex> + Send + 'a,
    T: 'a,
    F: FnOnce(Verification) -> Result<SignatureStep<'a, T>> + Send + 'a,
{
    let doc = signature.document();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The immediately following model::parse repeats this root check and identical error before any parsing side effect.")]
    !is_dsig(signature, "Signature") {
        return Err(err("node is not a ds:Signature element"));
    }

    // Phase 1 — authenticate `SignedInfo`. `canonicalize_subtree` walks the declared-namespace
    // chain, so (unlike the node-set canonicalization in phase 2) it needs neither a materialized
    // namespace axis nor a clone of the document.
    let sig = model::parse_with_budget(signature, aggregate.as_ref())?;
    let si_octets = signed_info_octets(doc, &sig, aggregate.as_ref())?;
    Ok(SignatureStep::Crypto(CryptoRequest::Verify(
        VerifyRequest::new(
            sig.sig_method.into_string(),
            si_octets,
            sig.value,
            sig.hmac_output_length,
            Box::new(move |valid| {
                if !valid {
                    return finish(Verification::unauthenticated(signature.handle()));
                }
                check_references_with_ids(
                    signature,
                    sig.references,
                    Meter::configured(options, aggregate.as_ref()),
                    ids,
                    move |references| finish(authenticated_verdict(signature, references)),
                )
            }),
        ),
    )))
}

pub(super) struct CheckedReference {
    pub(super) uri: CompactString,
    pub(super) digest_matched: bool,
    pub(super) signed: Option<SignedReference>,
}

struct ReferenceChecks<'a, N: Navigator + ?Sized, I, F> {
    doc: &'a N,
    signature: NodeHandle,
    references: vec::IntoIter<model::Reference>,
    namespace_view: Option<NamespaceAxisView<'a, N>>,
    ids: I,
    meter: Meter,
    xpath_cache: XPathCache,
    checked: Vec<CheckedReference>,
    /// The reference whose digest the current request asks for.
    pending: Option<PendingDigest>,
    finish: F,
}

/// A resolved reference that waits for its digest.
struct PendingDigest {
    uri: CompactString,
    expected: Vec<u8>,
    signed: SignedReference,
}

impl<'a, N: Navigator + ?Sized, I: Borrow<model::IdIndex> + Send + 'a, F: Send + 'a>
    ReferenceChecks<'a, N, I, F>
{
    fn advance<T: 'a>(mut self: Box<Self>) -> Result<SignatureStep<'a, T>>
    where
        F: FnOnce(Vec<CheckedReference>) -> Result<SignatureStep<'a, T>>,
    {
        while let Some(reference) = self.references.next() {
            let resolved = reference_octets_from_source(
                crate::dom::NodeRef::new(self.doc, self.signature),
                self.namespace_view.as_ref(),
                self.ids.borrow(),
                &reference,
                &self.meter,
                &mut self.xpath_cache,
            )?;
            let Some((octets, signed)) = resolved else {
                self.checked.push(CheckedReference {
                    uri: reference.uri,
                    digest_matched: false,
                    signed: None,
                });
                continue;
            };
            self.pending = Some(PendingDigest {
                uri: reference.uri,
                expected: reference.digest_value,
                signed,
            });
            return Ok(SignatureStep::Crypto(CryptoRequest::Digest(
                DigestRequest::resuming(reference.digest_method, octets, self),
            )));
        }
        self.meter.finish()?;
        let Self {
            checked,
            finish,
            references,
            namespace_view,
            ids,
            xpath_cache,
            pending,
            ..
        } = *self;
        drop((references, namespace_view, ids, xpath_cache, pending));
        finish(checked)
    }
}

impl<'a, N, I, T, F> Resume<'a, Vec<u8>, T> for ReferenceChecks<'a, N, I, F>
where
    N: Navigator + ?Sized,
    I: Borrow<model::IdIndex> + Send + 'a,
    T: 'a,
    F: FnOnce(Vec<CheckedReference>) -> Result<SignatureStep<'a, T>> + Send + 'a,
{
    fn resume(mut self: Box<Self>, response: Vec<u8>) -> Result<SignatureStep<'a, T>> {
        let pending = self
            .pending
            .take()
            .expect("a digest request leaves its reference pending");
        self.checked.push(CheckedReference {
            uri: pending.uri,
            digest_matched: digest_matches(&response, &pending.expected)?,
            signed: Some(pending.signed),
        });
        self.advance()
    }
}

pub(super) fn check_references<'a, N, T, F>(
    signature: crate::dom::NodeRef<'a, N>,
    references: Vec<model::Reference>,
    meter: Meter,
    finish: F,
) -> Result<SignatureStep<'a, T>>
where
    N: Navigator + ?Sized,
    T: 'a,
    F: FnOnce(Vec<CheckedReference>) -> Result<SignatureStep<'a, T>> + Send + 'a,
{
    check_references_with_ids(signature, references, meter, model::IdIndex::new(), finish)
}

fn check_references_with_ids<'a, N, I, T, F>(
    signature: crate::dom::NodeRef<'a, N>,
    references: Vec<model::Reference>,
    meter: Meter,
    ids: I,
    finish: F,
) -> Result<SignatureStep<'a, T>>
where
    N: Navigator + ?Sized,
    I: Borrow<model::IdIndex> + Send + 'a,
    T: 'a,
    F: FnOnce(Vec<CheckedReference>) -> Result<SignatureStep<'a, T>> + Send + 'a,
{
    let doc = signature.document();
    let namespace_view = if references_need_namespace_axis(&references) {
        Some(NamespaceAxisView::from_document_with_admission(
            doc,
            |count| meter.charge(count as u64),
        )?)
    } else {
        None
    };
    let checked = Vec::with_capacity(references.len());
    Box::new(ReferenceChecks {
        doc,
        signature: signature.handle(),
        references: references.into_iter(),
        namespace_view,
        ids,
        meter,
        xpath_cache: XPathCache::new(),
        checked,
        pending: None,
        finish,
    })
    .advance()
}

/// Verifies the first `ds:Signature` element in document order.
///
/// A document can contain more than one signature, and this function verifies only the first.
/// An attacker who adds a signature before yours chooses which signature this function checks.
/// If the document can contain more than one signature, use [`verify_all`].
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::dsig;
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order>12</order>"))?;
/// let error = dsig::verify_first(&doc).err().ok_or("expected an error")?;
/// assert_eq!(error.context(), Some("no ds:Signature element found in the document"));
/// # Ok(())
/// # }
/// ```
///
/// [`SignatureStep`] shows `verify_first` on a signed document.
///
/// # Errors
///
/// Returns the errors of [`verify`], and an error if the document contains no `ds:Signature`
/// element.
pub fn verify_first(doc: &(impl Navigator + ?Sized)) -> Result<SignatureStep<'_, Verification>> {
    verify_first_with_options(doc, &VerificationOptions::default())
}

/// Verifies the first signature like [`verify_first`], with the limits in `options`.
///
/// [`verify_with_options`] explains the transform budget.
///
/// # Errors
///
/// Returns the errors of [`verify_first`], and an error when the transform budget runs out.
pub fn verify_first_with_options<'a>(
    doc: &'a (impl Navigator + ?Sized),
    options: &VerificationOptions,
) -> Result<SignatureStep<'a, Verification>> {
    let signature = crate::dom::NodeRef::from_position(doc, doc.storage_root())
        .descendants()
        .find(|&n| is_dsig(n, "Signature"))
        .ok_or_else(|| err("no ds:Signature element found in the document"))?;
    verify_with_options(signature, options)
}

/// Verifies every `ds:Signature` element in the document, in document order.
///
/// The function returns one [`Verification`] for each signature.
/// Each verdict names its own signature element with [`Verification::signature`].
/// Then you can require coverage by a signature that you trust, not by the first signature in the
/// document.
/// The function uses the default [`VerificationOptions`], so it accepts at most 64 signatures.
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
/// use exemel::dom::{Document, ElementHandle};
/// use exemel::dsig::{self, CanonicalizationMethod, DigestMethod, SignReference};
/// use exemel::dsig::{SignatureMethod, SigningOptions, VerificationOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut doc = Document::parse(StringEventReader::from_str("<doc><a Id='a'/><b Id='b'/></doc>"))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let mut crypto = Crypto::default();
/// for uri in ["#a", "#b"] {
///     let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::from_uri(HMAC_SHA1))
///         .with_references(vec![SignReference::new(uri, DigestMethod::from_uri(SHA1))]);
///     crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
/// }
/// let verdicts = crypto.drive(dsig::verify_all(&doc)?)?;
/// assert_eq!(verdicts.len(), 2);
/// assert!(verdicts.iter().all(|verdict| verdict.is_valid()));
/// assert_eq!(verdicts[0].references()[0].uri(), "#a");
///
/// let one = VerificationOptions::new().with_max_signatures(1);
/// assert!(dsig::verify_all_with_options(&doc, &one).is_err());
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns the errors of [`verify`].
/// Also returns an error if the document contains no `ds:Signature` element or more than 64.
pub fn verify_all(doc: &(impl Navigator + ?Sized)) -> Result<SignatureStep<'_, Vec<Verification>>> {
    verify_all_with_options(doc, &VerificationOptions::default())
}

/// Verifies every signature like [`verify_all`], with limits for each signature and for the whole call.
///
/// Each signature has its own transform budget.
/// All signatures also share [`VerificationOptions::operation_budget`], which counts the canonical
/// `SignedInfo` bytes and the reference work.
/// [`VerificationOptions::max_signatures`] is 64 by default.
/// The function checks it before it sends the first request.
/// Each canonical `SignedInfo` can have at most 1 MiB.
///
/// The results come in the document order of the signatures.
/// An operational error stops the call, and the call returns no partial results.
/// An invalid signature stays in the results as an invalid verdict.
/// The [`verify_all`] example shows the signature limit.
///
/// # Errors
///
/// Returns the errors of [`verify_all`].
/// Also returns an error if the document has more signatures than the limit, or if a budget runs
/// out.
pub fn verify_all_with_options<'a>(
    doc: &'a (impl Navigator + ?Sized),
    options: &VerificationOptions,
) -> Result<SignatureStep<'a, Vec<Verification>>> {
    let signatures = all_signatures(doc, options.max_signatures())?;
    let results = Vec::with_capacity(signatures.len());
    verify_next(
        doc,
        signatures.into_iter(),
        *options,
        Meter::new(options.operation_budget()),
        results,
        Arc::new(model::IdIndex::new()),
    )
}

fn verify_next(
    doc: &(impl Navigator + ?Sized),
    mut signatures: vec::IntoIter<NodeHandle>,
    options: VerificationOptions,
    aggregate: Meter,
    mut results: Vec<Verification>,
    ids: Arc<model::IdIndex>,
) -> Result<SignatureStep<'_, Vec<Verification>>> {
    let Some(signature) = signatures.next() else {
        return Ok(SignatureStep::Complete(results));
    };
    // Every signature starts with an authentication request, so advancement cannot recurse through
    // an unbounded sequence of synchronously completed signatures.
    verify_with_ids(
        crate::dom::NodeRef::new(doc, signature),
        options,
        Some(aggregate.clone()),
        Arc::clone(&ids),
        move |result| {
            results.push(result);
            verify_next(doc, signatures, options, aggregate, results, ids)
        },
    )
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::panic,
        clippy::unwrap_used,
        reason = "test setup uses known-valid fixtures and explicit defensive-branch assertions"
    )]
    use crate::c14n::test_support::CollectCanonicalization as _;
    use crate::dom::LegacyNavigator;
    #[cfg(feature = "readonly-dom")]
    use crate::dom::NavigatorExt;
    use crate::dom::NodeSource;

    use super::{
        C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
        C14N_EXCLUSIVE_COMMENTS, HereFn, MAX_CACHED_XPATH_EXPRESSIONS, NodeSelection,
        SignedReference, State, TRANSFORM_BASE64, TRANSFORM_ENVELOPED, TRANSFORM_XPATH,
        WithoutSubtree, XPathCache, apply_transform, c14n_of_state, c14n_options, c14n_options_at,
        canonicalize_covered, canonicalize_subtree_without, is_c14n_alg, is_suspicious_wrapping,
        reference_octets, references_need_namespace_axis, remove_subtree_from_set_with_namespaces,
        selection_len, subtree_into_set, xpath_filter,
    };
    #[cfg(feature = "dsig-xslt")]
    use super::{TRANSFORM_XSLT, state_source_xml, xslt_transform};
    use crate::NodeKind;
    use crate::c14n::{CanonicalizationEngine, CanonicalizationMode};
    #[cfg(feature = "readonly-dom")]
    use crate::dom::ReadOnlyDocument;
    use crate::dom::{
        Document, Navigator, NodeAccessError, NodeHandle, NodeRef, NodeStorage, SourceNodes,
    };
    use crate::dsig::TransformBudget;
    use crate::dsig::model::{self, IdIndex};
    use crate::dsig::transform_budget::Meter;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::Context;
    use crate::{Atom, ExpandedName, Interner, QName};
    use alloc::borrow::Cow;
    use alloc::boxed::Box;
    use alloc::collections::BTreeMap;
    use alloc::collections::BTreeSet;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;
    use compact_str::CompactString;
    use core::borrow::Borrow;
    use core::cell::Cell;
    use core::cmp::Ordering;
    use core::error::Error;
    use core::iter;
    #[cfg(all(feature = "dsig-xslt", feature = "std"))]
    use core::str;
    use core::sync::atomic;

    #[test]
    fn exclusive_namespace_coverage_requires_selected_binding_and_first_selected_attribute() {
        let doc = Document::parse_str_internal("<r xmlns:p='urn:p' p:a='1' p:b='2'/>").unwrap();
        let element = doc.document_element().unwrap();
        let namespace = element
            .as_node()
            .namespace_nodes()
            .find(|node| node.namespace_node_name() == Some("p"))
            .unwrap();
        let attribute = element.attributes().next().unwrap().as_node().handle();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        for (binding, attr, expected) in [
            (true, false, false),
            (false, true, false),
            (true, true, true),
        ] {
            let selected =
                |handle| (binding && handle == namespace.handle()) || (attr && handle == attribute);
            assert_eq!(
                super::namespace_rendered(
                    element,
                    namespace,
                    &options,
                    &Meter::new(TransformBudget::unlimited()),
                    &selected,
                )
                .unwrap(),
                expected,
            );
        }
        assert!(
            super::namespace_rendered(
                element,
                namespace,
                &options,
                &Meter::new(TransformBudget::new(1)),
                &|handle| handle == namespace.handle() || handle == attribute,
            )
            .unwrap(),
            "the second attribute must not spend work after a prefix was authenticated"
        );
    }

    #[test]
    fn octet_recanonicalization_respects_the_requested_comment_mode() {
        let doc = Document::parse_str_internal("<config/>").unwrap();
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder().comments(comments).build();
            let result = c14n_of_state(
                &doc,
                &doc,
                State::octets(b"<r><!--kept--><a/></r>".to_vec()),
                &options,
                &Meter::new(TransformBudget::unlimited()),
            )
            .unwrap();
            let State::Octets { bytes, .. } = result else {
                panic!("expected octets")
            };
            assert_eq!(
                bytes,
                if comments {
                    b"<r><!--kept--><a></a></r>".as_slice()
                } else {
                    b"<r><a></a></r>".as_slice()
                }
            );
        }
    }

    #[test]
    fn remove_subtree_admits_exact_initial_and_attribute_work_before_mutating_the_set() {
        let document = Document::parse_str_internal("<r a='value'/>").unwrap();
        let root = document.document_element().unwrap().as_node();
        let attribute = root.attribute_nodes().next().unwrap().handle();
        let meter = Meter::new(TransformBudget::new(2));
        let mut selected = BTreeSet::from([root.handle(), attribute]);
        super::admitted_remove_subtree(root, &mut selected, false, &meter).unwrap();
        assert!(selected.is_empty());
        assert_eq!(meter.remaining(), Some(0));
        let mut selected = BTreeSet::from([root.handle(), attribute]);
        let error = super::admitted_remove_subtree(
            root,
            &mut selected,
            false,
            &Meter::new(TransformBudget::new(1)),
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        assert!(selected.contains(&attribute));
    }

    #[test]
    fn removing_an_enveloped_subtree_charges_namespaces_and_descendants_and_returns_exhaustion() {
        let document = Document::parse_str_internal(
            "<r xmlns:p='urn:p' p:a='value'><p:child>text</p:child></r>",
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let mut original = BTreeSet::new();
        subtree_into_set(root, true, &mut original);
        let meter = Meter::new(TransformBudget::new(5));
        let mut selected = original.clone();
        super::admitted_remove_subtree(root, &mut selected, false, &meter).unwrap();
        assert_eq!(meter.remaining(), Some(0));
        assert!(!selected.contains(&root.handle()));
        for child in root.descendants() {
            assert!(!selected.contains(&child.handle()));
        }
        for per_element in [false, true] {
            for allowance in 0..=4 {
                let mut selected = original.clone();
                let error = super::admitted_remove_subtree(
                    root,
                    &mut selected,
                    per_element,
                    &Meter::new(TransformBudget::new(allowance)),
                )
                .expect_err("insufficient traversal allowance");
                assert_eq!(
                    error.context(),
                    Some("signature transform budget exhausted")
                );
            }
        }
    }

    #[test]
    fn an_enveloped_view_preserves_declarations_and_doctype_metadata_when_copied() {
        let document = Document::parse_str_internal(
            "<?xml version='1.0' standalone='yes'?><!DOCTYPE r PUBLIC 'urn:public' 'schema.dtd'><r><Signature/><keep/></r>",
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let excluded = root.first_child().unwrap().position();
        let view = WithoutSubtree {
            source: &document,
            excluded,
        };
        let copy = Document::from_document(&view).unwrap();
        let xml = copy.to_xml_string().unwrap();
        assert!(
            xml.starts_with("<?xml version=\"1.0\" standalone=\"yes\"?>"),
            "{xml}"
        );
        assert!(
            xml.contains("<!DOCTYPE r PUBLIC \"urn:public\" \"schema.dtd\">"),
            "{xml}"
        );
        assert!(xml.contains("<keep></keep>"), "{xml}");
        assert!(!xml.contains("Signature"), "{xml}");
    }

    #[test]
    fn canonicalization_propagates_parse_parameter_budget_and_foreign_handle_errors() {
        let document = Document::parse_str_internal("<r><inner xml:base='child'/></r>").unwrap();
        let foreign = Document::parse_str_internal("<foreign/>").unwrap();
        let root = document.document_element().unwrap().as_node();
        let inner = root.child_elements().next().unwrap().as_node();
        let attribute = inner.attribute_nodes().next().unwrap();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml11)
            .build();
        let error = super::caller_visible_nodes(
            &document,
            &BTreeSet::from([inner.handle(), attribute.handle()]),
            &options,
            &Meter::new(TransformBudget::new(2)),
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        let foreign = foreign.root().as_node().handle();
        for selection in [
            NodeSelection::Subtree {
                anchor: foreign,
                include_comments: false,
                excluded: Some(foreign),
            },
            NodeSelection::Subtree {
                anchor: root.handle(),
                include_comments: false,
                excluded: Some(foreign),
            },
        ] {
            assert!(
                super::canonicalize_covered(
                    &document,
                    &document,
                    &selection,
                    &options,
                    &Meter::new(TransformBudget::unlimited())
                )
                .is_err()
            );
        }
        assert!(
            super::canonicalize_subtree_octets_without(
                root,
                foreign,
                &options,
                &Meter::new(TransformBudget::unlimited())
            )
            .is_err()
        );
        assert!(
            c14n_of_state(
                &document,
                &document,
                State::octets(b"<".to_vec()),
                &options,
                &Meter::new(TransformBudget::unlimited())
            )
            .is_err()
        );
        let transform = Document::parse_str_internal(format!(
            "<Transform xmlns:ec='{}'><ec:InclusiveNamespaces PrefixList='{}'/></Transform>",
            super::EXC_C14N_NS,
            "p ".repeat(257),
        ))
        .unwrap();
        let error = apply_transform(
            root,
            State::octets(b"<r/>".to_vec()),
            C14N_EXCLUSIVE,
            transform.document_element().unwrap().as_node(),
            &Meter::new(TransformBudget::unlimited()),
            &mut XPathCache::new(),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.context(),
            Some("InclusiveNamespaces PrefixList limit exceeded")
        );
    }

    #[test]
    fn octet_recanonicalization_charges_parsing_and_namespace_admission_exactly_once() {
        let document = Document::parse_str_internal("<unused/>").unwrap();
        let meter = Meter::new(TransformBudget::new(36));
        let state = c14n_of_state(
            &document,
            &document,
            State::octets(b"<r/>".to_vec()),
            &CanonicalizationEngine::builder().build(),
            &meter,
        )
        .unwrap();
        let State::Octets { bytes, from_nodes } = state else {
            panic!("octets expected")
        };
        assert_eq!(bytes, b"<r></r>");
        assert!(from_nodes.is_none());
        assert_eq!(meter.remaining(), Some(0));
    }

    #[test]
    fn xpath_configuration_errors_are_returned_for_foreign_here_and_duplicate_children() {
        let source = Document::parse_str_internal("<r/>").unwrap();
        let duplicate = Document::parse_str_internal(
            "<Transform xmlns='http://www.w3.org/2000/09/xmldsig#'><XPath>true()</XPath><XPath>false()</XPath></Transform>",
        ).unwrap();
        let foreign = Document::parse_str_internal(
            "<Transform xmlns='http://www.w3.org/2000/09/xmldsig#'><XPath>true()</XPath></Transform>",
        ).unwrap();
        for transform in [&duplicate, &foreign] {
            assert!(
                xpath_filter(
                    &source,
                    &BTreeSet::new(),
                    transform.document_element().unwrap().as_node(),
                    &Meter::new(TransformBudget::unlimited()),
                    &mut XPathCache::new(),
                )
                .is_err()
            );
        }
        assert!(XPathCache::new().compile("here(1)").is_err());
    }

    #[test]
    fn canonical_chunk_collection_reuses_the_owned_first_allocation() {
        let chunk = vec![b'x'; 65_536];
        let pointer = chunk.as_ptr();
        let meter = Meter::new(TransformBudget::new(chunk.len() as u64));
        let output = super::canonical_octets(iter::once(Ok(chunk)), Some(&meter)).unwrap();
        assert_eq!(output.as_ptr(), pointer);
        assert_eq!(output, vec![b'x'; 65_536]);
        assert_eq!(meter.remaining(), Some(0));
    }

    struct NamespaceMetadata<'a>(&'a Document);

    impl crate::dom::NodeStorage for NamespaceMetadata<'_> {
        fn local_len(&self) -> usize {
            self.0.storage_len()
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, crate::dom::NodeAccessError> {
            self.0.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.0.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.0.storage_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.0.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.0.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.0.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.0.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.0.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.0.storage_next_namespace(c)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.0.storage_same_node(a, b)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.0.storage_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<crate::ExpandedName> {
            self.0.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<crate::QName> {
            self.0.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.0.storage_string_value(c)
        }
        fn local_interner(&self) -> &crate::Interner {
            self.0.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.0.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            match self.0.storage_namespace_node_name(c) {
                Some("") => None,
                Some("x") => Some("xml"),
                Some("q") => Some("p"),
                other => other,
            }
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<crate::Atom>, crate::Atom)> {
            let (prefix, uri) = self.0.storage_namespace_binding(c)?;
            match prefix.map(|prefix| self.0.interner().resolve(prefix)) {
                Some("x") => Some((
                    self.0.interner().get("xml"),
                    self.0
                        .interner()
                        .get("http://www.w3.org/XML/1998/namespace")
                        .unwrap(),
                )),
                Some("q") => Some((self.0.interner().get("p"), uri)),
                _ => Some((prefix, uri)),
            }
        }
    }

    #[test]
    fn namespace_scope_keeps_first_declarations_after_xml_and_distinguishes_unnamed_defaults() {
        let document = Document::parse_str_internal(
            "<r xmlns:x='urn:x' xmlns:p='urn:first' xmlns:q='urn:second'/>",
        )
        .unwrap();
        let view = NamespaceMetadata(&document);
        let root = NodeRef::new(&view, document.document_element_handle().unwrap().as_node());
        let meter = Meter::new(TransformBudget::unlimited());
        let mut scope = super::InScopeNamespaces::default();
        scope.declare(&view, root.position(), &meter).unwrap();
        let bindings: Vec<_> = scope
            .bindings
            .iter()
            .filter(|binding| binding.visible)
            .map(|binding| {
                (
                    binding.prefix,
                    view.storage_string_value(binding.position).into_owned(),
                )
            })
            .collect();
        assert_eq!(bindings, [("p", "urn:first".to_string())]);
        let document = Document::parse_str_internal(
            "<outer xmlns='urn:outer' xmlns:xyzzy='urn:other'><inner xmlns='urn:inner'/></outer>",
        )
        .unwrap();
        let view = NamespaceMetadata(&document);
        let root = NodeRef::new(&view, document.document_element_handle().unwrap().as_node());
        let inner = root.child_elements().next().unwrap().as_node();
        let mut seen = BTreeSet::new();
        super::admitted_namespaces(inner, &meter, |node| {
            seen.insert(node.string_value().into_owned());
            Ok(())
        })
        .unwrap();
        assert!(seen.contains("urn:inner"));
        assert!(seen.contains("urn:other"));
        assert!(!seen.contains("urn:outer"));
        let mut scope = super::InScopeNamespaces::default();
        scope.inherit(&view, root.position(), &meter).unwrap();
        scope.declare(&view, inner.position(), &meter).unwrap();
        let bindings: BTreeMap<_, _> = scope
            .bindings
            .iter()
            .filter(|binding| binding.visible)
            .map(|binding| {
                (
                    binding.prefix,
                    view.storage_string_value(binding.position).into_owned(),
                )
            })
            .collect();
        assert_eq!(bindings.get(""), Some(&"urn:inner".to_string()));
        assert_eq!(bindings.get("xyzzy"), Some(&"urn:other".to_string()));
    }

    #[cfg(all(feature = "dsig-xslt", feature = "std"))]
    #[test]
    fn xslt_setup_admission_precedes_internal_document_allocation() {
        let document = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><ok/></xsl:template></xsl:stylesheet></Transform>",
        ).unwrap();
        let error = crate::dom::DocTag::with_identity_budget(0, || {
            super::xslt_transform(
                &document,
                document.document_element().unwrap().as_node(),
                &State::octets(b"<r/>".to_vec()),
                &Meter::new(TransformBudget::new(2_000)),
            )
        })
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
    }

    #[cfg(feature = "dsig-xslt")]
    #[test]
    fn stylesheet_subtree_serialization_omits_declarations_and_returns_reader_and_writer_errors() {
        let declared = Document::parse_str_internal("<?xml version='1.0'?><r/>").unwrap();
        assert_eq!(
            super::subtree_xml(
                declared.root().as_node(),
                &Meter::new(TransformBudget::unlimited())
            )
            .unwrap(),
            "<r></r>"
        );
        let doctype = Document::parse_str_internal("<!DOCTYPE r><r/>").unwrap();
        let missing_details = NamespaceMetadata(&doctype);
        let error = super::subtree_xml(
            NodeRef::new(&missing_details, doctype.root_handle().as_node()),
            &Meter::new(TransformBudget::unlimited()),
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("navigator has a doctype node without doctype details")
        );
        let mut document = Document::parse_str_internal("<r/>").unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        assert_eq!(
            super::subtree_xml(
                NodeRef::new(&document, root),
                &Meter::new(TransformBudget::unlimited())
            )
            .unwrap(),
            "<r></r>"
        );
        let comment = document.create_comment_handle("invalid--comment").unwrap();
        document.append_child(root, comment);
        assert!(
            super::subtree_xml(
                NodeRef::new(&document, root),
                &Meter::new(TransformBudget::unlimited())
            )
            .is_err()
        );
        let mut document = Document::parse_str_internal("<r/>").unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        document
            .rename_qualified(root, None, Some("p"), "r")
            .unwrap();
        assert!(
            super::subtree_xml(
                NodeRef::new(&document, root),
                &Meter::new(TransformBudget::unlimited())
            )
            .is_err()
        );
        let mut document = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'/></Transform>",
        ).unwrap();
        let sheet = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .handle()
            .as_node();
        let comment = document.create_comment_handle("invalid--comment").unwrap();
        document.append_child(sheet, comment);
        assert!(
            super::xslt_transform(
                &document,
                document.document_element().unwrap().as_node(),
                &State::octets(b"<r/>".to_vec()),
                &Meter::new(TransformBudget::unlimited()),
            )
            .is_err()
        );
    }

    #[cfg(all(feature = "dsig-xslt", feature = "std"))]
    #[test]
    fn xslt_transform_propagates_staged_stylesheet_and_source_identity_exhaustion() {
        let document = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><ok/></xsl:template></xsl:stylesheet></Transform>",
        ).unwrap();
        let transform = document.document_element().unwrap().as_node();
        let sheet = transform.child_elements().next().unwrap().as_node();
        let sheet_xml =
            super::subtree_xml(sheet, &Meter::new(TransformBudget::unlimited())).unwrap();
        let preparatory_mints = crate::dom::DocTag::with_identity_budget(usize::MAX, || {
            let source = Document::parse_str_internal(&sheet_xml).unwrap();
            super::Stylesheet::compile(source)
                .and_then(crate::CompilationStep::<_, crate::xslt::CompilationError>::into_result)
                .unwrap();
            usize::MAX - crate::dom::DocTag::remaining_identity_budget().unwrap()
        });
        for permitted in [0, preparatory_mints] {
            let result = crate::dom::DocTag::with_identity_budget(permitted, || {
                super::xslt_transform(
                    &document,
                    transform,
                    &State::octets(b"<source/>".to_vec()),
                    &Meter::new(TransformBudget::unlimited()),
                )
            });
            assert_eq!(
                result.unwrap_err().context(),
                Some("document identity capacity exceeded")
            );
        }
        let output = super::xslt_transform(
            &document,
            transform,
            &State::octets(b"<source/>".to_vec()),
            &Meter::new(TransformBudget::unlimited()),
        )
        .unwrap();
        assert!(str::from_utf8(&output).unwrap().contains("<ok"));
    }

    #[test]
    fn unresolved_external_references_never_authenticate_partial_local_coverage() {
        let document = Document::parse_str_internal("<r/>").unwrap();
        let root = document.document_element().unwrap().as_node();
        let signed = SignedReference {
            uri: "#local".into(),
            anchor: Some(root.handle()),
            nodes: Some(vec![root.handle()].into_boxed_slice()),
            nodes_by_id: None,
            complete_namespaces: Box::default(),
            edits: crate::dom::EditObserver::default(),
        };
        let verification = super::authenticated_verdict(
            root,
            vec![
                super::CheckedReference {
                    uri: "#local".into(),
                    digest_matched: true,
                    signed: Some(signed),
                },
                super::CheckedReference {
                    uri: "https://example.invalid/external".into(),
                    digest_matched: false,
                    signed: None,
                },
            ],
        );
        assert!(verification.signature_valid);
        assert!(verification.references_valid);
        assert!(verification.external_references_unresolved);
        assert_eq!(verification.references.len(), 0);
    }

    #[test]
    fn wrapping_checks_ignore_uncovered_anchors_and_non_element_nodes_inside_signatures() {
        let document = Document::parse_str_internal(
            "<r><item>text</item><Signature xmlns='http://www.w3.org/2000/09/xmldsig#'><Object>payload</Object></Signature></r>",
        ).unwrap();
        let root = document.document_element().unwrap().as_node();
        let item = root.child_elements().next().unwrap().as_node();
        let signature = root.child_elements().nth(1).unwrap().as_node();
        let inside = signature
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap();
        for (anchor, selected) in [
            (item.handle(), item.first_child().unwrap().handle()),
            (inside.handle(), inside.handle()),
        ] {
            let signed = SignedReference {
                uri: "#selected".into(),
                anchor: Some(anchor),
                nodes: Some(vec![selected].into_boxed_slice()),
                nodes_by_id: None,
                complete_namespaces: Box::default(),
                edits: crate::dom::EditObserver::default(),
            };
            assert!(!is_suspicious_wrapping(&document, &signed));
        }
    }

    fn external_campaign_reference(transform: Option<NodeHandle>) -> model::Reference {
        model::Reference {
            uri: "https://example.invalid/external".into(),
            transforms: transform
                .map(|node| vec![(Box::from(TRANSFORM_XPATH), node)])
                .unwrap_or_default(),
            digest_method: "urn:digest".into(),
            digest_value: vec![1],
        }
    }

    #[test]
    fn external_reference_admission_counts_only_the_requested_namespace_view() {
        let document = Document::parse_str_internal("<r xmlns:p='urn:p'><a/></r>").unwrap();
        let signature = document.document_element().unwrap().as_node();
        let expected = document.storage_len() as u64
            + signature
                .descendants_and_self()
                .filter_map(NodeRef::as_element)
                .map(|element| element.namespaces_in_scope().count() as u64)
                .sum::<u64>();
        let reference = external_campaign_reference(Some(signature.handle()));
        let meter = Meter::new(TransformBudget::new(expected));
        let result = super::check_references_with_ids(
            signature,
            vec![reference],
            meter.clone(),
            IdIndex::new(),
            |checked| Ok(crate::dsig::SignatureStep::Complete(checked)),
        )
        .unwrap();
        let crate::dsig::SignatureStep::Complete(checked) = result else {
            panic!("external references need no crypto")
        };
        assert_eq!(checked.len(), 1);
        assert!(checked[0].signed.is_none());
        assert!(!checked[0].digest_matched);
        assert_eq!(meter.remaining(), Some(0));
        let memory = bytesbuf::mem::GlobalPool::new();
        let meter = Meter::new(TransformBudget::new(expected));
        let copy = meter.clone();
        let memory_ref = &memory;
        let result = super::super::navigator_crypto::start(move |exchange| async move {
            super::check_references_incremental(
                signature,
                vec![external_campaign_reference(Some(signature.handle()))],
                copy,
                &IdIndex::new(),
                &mut 0,
                memory_ref,
                &exchange,
            )
            .await
        })
        .unwrap();
        assert!(
            matches!(result, crate::dsig::SignatureStep::Complete(checked) if checked.len() == 1 && checked[0].signed.is_none())
        );
        assert_eq!(meter.remaining(), Some(0));
        let meter = Meter::new(TransformBudget::new(100));
        let copy = meter.clone();
        let result = super::super::navigator_crypto::start(move |exchange| async move {
            super::check_references_incremental(
                signature,
                Vec::new(),
                copy,
                &IdIndex::new(),
                &mut 0,
                memory_ref,
                &exchange,
            )
            .await
        })
        .unwrap();
        assert!(
            matches!(result, crate::dsig::SignatureStep::Complete(checked) if checked.is_empty())
        );
        assert_eq!(meter.remaining(), Some(100));
    }

    #[test]
    fn unresolved_reference_does_not_skip_the_next_local_reference() {
        let document = Document::parse_str_internal("<r Id='local'/>").unwrap();
        let signature = document.document_element().unwrap().as_node();
        let mut local = external_campaign_reference(None);
        local.uri = "#local".into();
        let result = super::check_references_with_ids(
            signature,
            vec![external_campaign_reference(None), local],
            Meter::new(TransformBudget::unlimited()),
            IdIndex::new(),
            |checked| Ok(crate::dsig::SignatureStep::Complete(checked)),
        )
        .unwrap();
        let crate::dsig::SignatureStep::Crypto(crate::dsig::CryptoRequest::Digest(request)) =
            result
        else {
            panic!("local reference must request its digest")
        };
        assert_eq!(request.data(), b"<r Id=\"local\"></r>");
        let crate::dsig::SignatureStep::Complete(checked) = request.provide(vec![1]).unwrap()
        else {
            panic!("both references are complete")
        };
        assert_eq!(checked.len(), 2);
        assert!(checked[0].signed.is_none());
        assert!(!checked[0].digest_matched);
        assert!(checked[1].signed.is_some());
        assert!(checked[1].digest_matched);
    }

    fn stale_aggregate_meter() -> Meter {
        let aggregate = Meter::new(TransformBudget::new(100));
        let meter = Meter::configured(
            crate::dsig::VerificationOptions::new()
                .with_transform_budget(TransformBudget::new(100)),
            Some(&aggregate),
        );
        meter.charge(20).unwrap();
        aggregate.charge(90).unwrap();
        meter
    }

    #[test]
    fn reference_completion_runs_once_after_all_digest_responses() {
        let document = Document::parse_str_internal("<r Id='local'/>").unwrap();
        let signature = document.document_element().unwrap().as_node();
        let calls = Arc::new(atomic::AtomicUsize::new(0));
        let completed = Arc::clone(&calls);
        let local = || {
            let mut reference = external_campaign_reference(None);
            reference.uri = "#local".into();
            reference
        };
        let mut step = super::check_references_with_ids(
            signature,
            vec![local(), external_campaign_reference(None), local()],
            Meter::new(TransformBudget::unlimited()),
            IdIndex::new(),
            move |checked| {
                completed.fetch_add(1, atomic::Ordering::SeqCst);
                assert_eq!(checked.len(), 3);
                assert!(checked[0].digest_matched);
                assert!(checked[1].signed.is_none());
                assert!(!checked[2].digest_matched);
                Ok(crate::dsig::SignatureStep::Complete(checked.len()))
            },
        )
        .unwrap();
        for response in [vec![1], vec![2]] {
            assert_eq!(calls.load(atomic::Ordering::SeqCst), 0);
            let crate::dsig::SignatureStep::Crypto(crate::dsig::CryptoRequest::Digest(request)) =
                step
            else {
                panic!("each resolved reference needs its digest")
            };
            step = request.provide(response).unwrap();
        }
        assert!(matches!(step, crate::dsig::SignatureStep::Complete(3)));
        assert_eq!(calls.load(atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn reference_completion_releases_the_old_state_before_starting_more_work() {
        use core::sync::atomic::{AtomicBool, Ordering};
        struct Index {
            ids: IdIndex,
            dropped: Arc<AtomicBool>,
        }
        impl Borrow<IdIndex> for Index {
            fn borrow(&self) -> &IdIndex {
                &self.ids
            }
        }
        impl Drop for Index {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        let document = Document::parse_str_internal("<r/>").unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let before_finish = Arc::clone(&dropped);
        let step = super::check_references_with_ids(
            document.document_element().unwrap().as_node(),
            Vec::new(),
            Meter::new(TransformBudget::unlimited()),
            Index {
                ids: IdIndex::new(),
                dropped,
            },
            move |checked| {
                assert!(before_finish.load(Ordering::SeqCst));
                Ok(crate::dsig::SignatureStep::Complete(checked.len()))
            },
        )
        .unwrap();
        assert!(matches!(step, crate::dsig::SignatureStep::Complete(0)));
    }

    #[test]
    fn reference_completion_propagates_aggregate_settlement_and_digest_identity_exhaustion() {
        let document = Document::parse_str_internal("<r/>").unwrap();
        let signature = document.document_element().unwrap().as_node();
        let error = super::check_references_with_ids(
            signature,
            Vec::new(),
            stale_aggregate_meter(),
            IdIndex::new(),
            |checked| Ok(crate::dsig::SignatureStep::Complete(checked)),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.context(),
            Some("signature operation budget exhausted")
        );
        let memory = bytesbuf::mem::GlobalPool::new();
        for overflow in [false, true] {
            let memory = &memory;
            let result = super::super::navigator_crypto::start(|exchange| async move {
                let mut next = if overflow { usize::MAX } else { 0 };
                let references = if overflow {
                    vec![external_campaign_reference(None)]
                } else {
                    Vec::new()
                };
                super::check_references_incremental(
                    signature,
                    references,
                    if overflow {
                        Meter::new(TransformBudget::unlimited())
                    } else {
                        stale_aggregate_meter()
                    },
                    &IdIndex::new(),
                    &mut next,
                    memory,
                    &exchange,
                )
                .await
            });
            let error = result.err().unwrap();
            assert_eq!(
                error.context(),
                Some(if overflow {
                    "too many digest contexts"
                } else {
                    "signature operation budget exhausted"
                })
            );
        }
    }

    #[test]
    fn unresolved_incremental_reference_reports_no_digest_match() {
        let document = Document::parse_str_internal("<r/>").unwrap();
        let mut reference = external_campaign_reference(None);
        reference.transforms.push((
            Box::from(TRANSFORM_BASE64),
            document.document_element_handle().unwrap().as_node(),
        ));
        let meter = Meter::new(TransformBudget::unlimited());
        let memory = bytesbuf::mem::GlobalPool::new();
        let (reference, bytes, started) = drive_campaign_reference(
            start_campaign_reference(
                &document,
                document.document_element_handle().unwrap().as_node(),
                &reference,
                &meter,
                &memory,
            ),
            &meter,
        )
        .unwrap();
        assert!(reference.signed.is_none());
        assert!(!reference.digest_matched);
        assert_eq!(bytes, Vec::<u8>::new());
        assert_eq!(started, None);
    }

    #[test]
    fn admitted_subtree_budget_counts_nodes_attributes_and_namespace_work_exactly() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r a='v'><child b='x'>text</child><!--comment--></r>",
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        for comments in [false, true] {
            let mut expected = BTreeSet::new();
            let mut work = 0;
            for node in iter::once(root).chain(root.descendants()) {
                work += 1;
                if node.kind() != NodeKind::Comment || comments {
                    expected.insert(node.handle());
                }
                if let Some(element) = node.as_element() {
                    for attribute in element.attributes() {
                        work += 1;
                        expected.insert(attribute.as_node().handle());
                    }
                    let namespaces = Meter::new(TransformBudget::new(10_000));
                    super::admitted_namespaces(node, &namespaces, |namespace| {
                        expected.insert(namespace.handle());
                        Ok(())
                    })
                    .unwrap();
                    work += 10_000 - namespaces.remaining().unwrap();
                }
            }
            let meter = Meter::new(TransformBudget::new(work));
            let mut actual = BTreeSet::new();
            super::admitted_subtree_into_set(root, comments, &mut actual, None, &meter).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(meter.remaining(), Some(0));
            assert_eq!(
                super::admitted_subtree_into_set(
                    root,
                    comments,
                    &mut BTreeSet::new(),
                    None,
                    &Meter::new(TransformBudget::new(work - 1))
                )
                .unwrap_err()
                .context(),
                Some("signature transform budget exhausted")
            );
        }
        let meter = Meter::new(TransformBudget::new(0));
        let error = apply_transform(
            root,
            State::Nodes {
                selection: NodeSelection::Subset(BTreeSet::from([root.handle()])),
                anchor: root.handle(),
            },
            TRANSFORM_ENVELOPED,
            root,
            &meter,
            &mut XPathCache::new(),
        )
        .err()
        .unwrap();
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
    }

    #[test]
    fn namespace_admission_has_independent_exact_costs_and_preserves_visitor_errors() {
        for materialized in [false, true] {
            let mut document = Document::parse(
                crate::stream::adapters::StringEventReader::from_str("<r xmlns:p='urn:p'/>"),
            )
            .unwrap();
            if materialized {
                document.materialize_namespace_nodes().unwrap();
            }
            let root = document.document_element().unwrap().as_node();
            let required = if materialized { 2 } else { 4 };
            for allowance in [0, 1, required - 1, required] {
                let meter = Meter::new(TransformBudget::new(allowance));
                let mut prefixes = BTreeSet::new();
                let result = super::admitted_namespaces(root, &meter, |namespace| {
                    prefixes.insert(namespace.namespace_node_name().unwrap().to_string());
                    Ok(())
                });
                if allowance == required {
                    result.unwrap();
                    assert_eq!(meter.remaining(), Some(0));
                    assert_eq!(
                        prefixes,
                        BTreeSet::from(["p".to_string(), "xml".to_string()])
                    );
                } else {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("signature transform budget exhausted")
                    );
                }
            }
            let error =
                super::admitted_namespaces(root, &Meter::new(TransformBudget::new(100)), |_| {
                    Err(super::err("namespace visitor sentinel"))
                })
                .unwrap_err();
            assert_eq!(error.context(), Some("namespace visitor sentinel"));
        }
    }

    #[test]
    fn excluded_subtree_views_keep_visible_siblings_and_document_order_consistent() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/><excluded/><c/><d/></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let excluded = root.child_elements().nth(2).unwrap().as_node();
        let view = WithoutSubtree {
            source: &document,
            excluded: excluded.position(),
        };
        let root = NodeRef::from_position(&view, root.position());
        let visible: Vec<_> = root.children().collect();
        assert_eq!(
            visible
                .iter()
                .map(|node| node.local_name().unwrap())
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d"],
        );
        for pair in visible.windows(2) {
            assert_eq!(pair[0].next_sibling(), Some(pair[1]));
            assert_eq!(pair[1].prev_sibling(), Some(pair[0]));
        }
        for left in &visible {
            for right in &visible {
                assert_eq!(
                    view.storage_document_order(left.position(), right.position()),
                    document.storage_document_order(left.position(), right.position()),
                );
            }
        }
    }

    #[test]
    fn literal_base_coverage_charges_ancestor_and_attribute_work_independently() {
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml11)
            .build();
        for parent_attribute in ["base='ordinary'", "xml:lang='en'"] {
            let xml = format!("<r {parent_attribute}><c xml:base='child'/></r>");
            let document =
                Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                    .unwrap();
            let root = document.document_element().unwrap();
            let owner = root.as_node().child_elements().next().unwrap().as_node();
            let attribute = owner
                .as_element()
                .unwrap()
                .attributes()
                .next()
                .unwrap()
                .as_node();
            for allowance in [0, 1, 2, 3] {
                let meter = Meter::new(TransformBudget::new(allowance));
                let result =
                    super::literal_attribute_covered(attribute, owner, &options, &meter, |_| false);
                if allowance == 3 {
                    assert!(result.unwrap());
                    assert_eq!(meter.remaining(), Some(0));
                } else {
                    assert_eq!(
                        result.unwrap_err().context(),
                        Some("signature transform budget exhausted")
                    );
                }
            }
            let meter = Meter::new(TransformBudget::new(1));
            assert!(
                super::literal_attribute_covered(attribute, owner, &options, &meter, |handle| {
                    handle == root.as_node().handle()
                })
                .unwrap()
            );
            assert_eq!(meter.remaining(), Some(0));
        }
    }

    #[test]
    fn namespace_coverage_charges_attributes_only_when_visibility_requires_them() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<q:r xmlns='urn:default' xmlns:p='urn:p' xmlns:q='urn:q' p:a='v'/>",
        ))
        .unwrap();
        let element = document.document_element().unwrap();
        let default = element
            .namespaces()
            .find(|ns| ns.prefix().is_none())
            .unwrap()
            .as_node();
        let p = element
            .namespaces()
            .find(|ns| ns.prefix() == Some("p"))
            .unwrap()
            .as_node();
        let inclusive = CanonicalizationEngine::builder().build();
        let exclusive = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let listed = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(["p"])
            .build();
        for (binding, options, expected) in [
            (default, &exclusive, false),
            (p, &inclusive, true),
            (p, &listed, true),
        ] {
            let meter = Meter::new(TransformBudget::new(0));
            assert_eq!(
                super::namespace_rendered(element, binding, options, &meter, &|_| true).unwrap(),
                expected,
            );
            assert_eq!(meter.remaining(), Some(0));
        }
        let meter = Meter::new(TransformBudget::new(1));
        assert!(super::namespace_rendered(element, p, &exclusive, &meter, &|_| true).unwrap());
        assert_eq!(meter.remaining(), Some(0));
    }

    #[test]
    fn materialized_namespace_context_preserves_inner_budget_failures() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><c p:a='v'/></r>",
        ))
        .unwrap();
        document.materialize_namespace_nodes().unwrap();
        let child = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let meter = Meter::new(TransformBudget::new(1));
        assert_eq!(
            super::namespace_context_complete(child, &options, &meter, |_| false)
                .unwrap_err()
                .context(),
            Some("signature transform budget exhausted"),
        );
    }

    #[test]
    fn subtree_leaf_coverage_has_separate_admission_and_retention_costs() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>text<!--comment--><?pi data?></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let options = CanonicalizationEngine::builder().comments(true).build();
        for include_comments in [false, true] {
            for leaf in root.children() {
                let selected = leaf.kind() != NodeKind::Comment || include_comments;
                let required = if selected { 2 } else { 1 };
                for allowance in [required - 1, required] {
                    let meter = Meter::new(TransformBudget::new(allowance));
                    let mut coverage =
                        super::SubtreeCoverage::new(root, include_comments, &options, &meter);
                    let result = coverage.visit_leaf(leaf.position());
                    if allowance == required {
                        result.unwrap();
                        assert_eq!(meter.remaining(), Some(0));
                        assert_eq!(
                            coverage.nodes,
                            if selected {
                                vec![leaf.handle()]
                            } else {
                                Vec::new()
                            },
                        );
                    } else {
                        assert_eq!(
                            result.unwrap_err().context(),
                            Some("signature transform budget exhausted")
                        );
                    }
                }
                if selected {
                    let meter = Meter::new(TransformBudget::new(1));
                    let mut coverage =
                        super::SubtreeCoverage::new(leaf, include_comments, &options, &meter);
                    coverage.visit_leaf(leaf.position()).unwrap();
                    assert_eq!(meter.remaining(), Some(0));
                    assert_eq!(coverage.nodes, vec![leaf.handle()]);
                }
            }
        }
    }

    #[test]
    fn subtree_element_coverage_preserves_base_and_materialized_namespace_failures() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r base='ordinary'><c xml:base='child'/></r>",
        ))
        .unwrap();
        let child = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml11)
            .build();
        let meter = Meter::new(TransformBudget::new(2));
        let mut coverage = super::SubtreeCoverage::new(child, false, &options, &meter);
        assert_eq!(
            coverage
                .enter_element(child.position())
                .unwrap_err()
                .context(),
            Some("signature transform budget exhausted"),
        );

        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'/>",
        ))
        .unwrap();
        document.materialize_namespace_nodes().unwrap();
        let root = document.document_element().unwrap().as_node();
        for allowance in [2, 5] {
            let meter = Meter::new(TransformBudget::new(allowance));
            let mut coverage = super::SubtreeCoverage::new(root, false, &options, &meter);
            let result = coverage.enter_element(root.position());
            if allowance == 5 {
                result.unwrap();
                assert_eq!(meter.remaining(), Some(0));
                assert_eq!(coverage.complete_namespaces, vec![root.handle()]);
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("signature transform budget exhausted")
                );
            }
        }
    }

    #[test]
    fn inherited_namespace_shadowing_restores_scope_and_charges_visible_bindings_only() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:root'><c xmlns:p='urn:child' xmlns:q='urn:q' q:a='v'><leaf/></c></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap();
        let child = root.as_node().child_elements().next().unwrap();
        let leaf = child.as_node().child_elements().next().unwrap();
        let inclusive = CanonicalizationEngine::builder().build();
        let exclusive = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let unlimited = Meter::new(TransformBudget::new(100));
        let mut scope = super::InScopeNamespaces::default();
        scope
            .inherit(&document, root.as_node().position(), &unlimited)
            .unwrap();
        let mark = scope.bindings.len();
        let meter = Meter::new(TransformBudget::new(2));
        scope
            .declare(&document, child.as_node().position(), &meter)
            .unwrap();
        assert_eq!(meter.remaining(), Some(0));
        let nearest = scope.nearest["p"];
        let (_, uri) = document
            .storage_namespace_binding(scope.bindings[nearest].position)
            .unwrap();
        assert_eq!(document.interner().resolve(uri), "urn:child");
        let meter = Meter::new(TransformBudget::new(2));
        assert!(scope.context_complete(child, &inclusive, &meter).unwrap());
        assert_eq!(meter.remaining(), Some(0));
        let meter = Meter::new(TransformBudget::new(1));
        assert_eq!(
            scope
                .context_complete(child, &exclusive, &meter)
                .unwrap_err()
                .context(),
            Some("signature transform budget exhausted"),
        );
        scope.truncate(mark);
        assert_eq!(scope.nearest.len(), 1);
        assert_eq!(scope.nearest.get("p"), Some(&0));
        let meter = Meter::new(TransformBudget::new(1));
        assert!(scope.context_complete(root, &inclusive, &meter).unwrap());
        assert_eq!(meter.remaining(), Some(0));

        let mut inherited = super::InScopeNamespaces::default();
        inherited
            .inherit(&document, child.as_node().position(), &unlimited)
            .unwrap();
        inherited
            .inherit(&document, root.as_node().position(), &unlimited)
            .unwrap();
        let meter = Meter::new(TransformBudget::new(2));
        assert!(
            inherited
                .context_complete(leaf, &inclusive, &meter)
                .unwrap()
        );
        assert_eq!(meter.remaining(), Some(0));
    }

    #[test]
    fn subtree_coverage_charges_nonroot_entry_once_and_propagates_failure() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><child/></r>",
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let child = root.child_elements().next().unwrap().as_node();
        let options = CanonicalizationEngine::builder().build();
        let meter = Meter::new(TransformBudget::new(5));
        let mut coverage = super::SubtreeCoverage::new(root, false, &options, &meter);
        coverage.enter_element(root.position()).unwrap();
        assert_eq!(meter.remaining(), Some(3));
        coverage.enter_element(child.position()).unwrap();
        assert_eq!(meter.remaining(), Some(0));
        let meter = Meter::new(TransformBudget::new(2));
        let mut coverage = super::SubtreeCoverage::new(root, false, &options, &meter);
        coverage.enter_element(root.position()).unwrap();
        assert_eq!(
            coverage
                .enter_element(child.position())
                .unwrap_err()
                .context(),
            Some("signature transform budget exhausted")
        );
    }

    #[test]
    fn base64_nodeset_budget_counts_selected_text_bytes_without_rounding() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>Zg==</r>",
        ))
        .unwrap();
        let root = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let text = root.children().next().unwrap();
        let selection = NodeSelection::Subset(BTreeSet::from([text.handle()]));
        let prefix_meter = Meter::new(TransformBudget::new(10_000));
        super::caller_visible_selection(
            &doc,
            &doc,
            &selection,
            &CanonicalizationEngine::builder().build(),
            &prefix_meter,
        )
        .unwrap();
        let prefix = 10_000 - prefix_meter.remaining().unwrap();
        for allowance in [3, 4] {
            let meter = Meter::new(TransformBudget::new(prefix + allowance));
            let result = apply_transform(
                root,
                State::Nodes {
                    selection: NodeSelection::Subset(BTreeSet::from([text.handle()])),
                    anchor: root.handle(),
                },
                TRANSFORM_BASE64,
                root,
                &meter,
                &mut XPathCache::new(),
            );
            if allowance == 3 {
                assert_eq!(
                    result.err().unwrap().context(),
                    Some("signature transform budget exhausted")
                );
            } else {
                let State::Octets { bytes, .. } = result.unwrap() else {
                    panic!("expected octets")
                };
                assert_eq!(bytes, b"f");
                assert_eq!(meter.remaining(), Some(0));
            }
        }
    }

    fn start_campaign_reference<'a>(
        doc: &'a Document,
        signature: NodeHandle,
        reference: &'a model::Reference,
        meter: &'a Meter,
        memory: &'a bytesbuf::mem::GlobalPool,
    ) -> crate::Result<crate::dsig::SignatureStep<'a, super::CheckedReference>> {
        super::super::navigator_crypto::start(move |exchange| async move {
            super::incremental_reference(
                doc,
                doc,
                &IdIndex::new(),
                signature,
                reference,
                meter,
                &mut XPathCache::new(),
                0,
                memory,
                &exchange,
            )
            .await
        })
    }

    fn drive_campaign_reference<'a, T: 'a>(
        result: crate::Result<crate::dsig::SignatureStep<'a, T>>,
        meter: &Meter,
    ) -> crate::Result<(T, Vec<u8>, Option<u64>)> {
        use crate::dsig::{CryptoRequest, SignatureStep};
        let mut step = result?;
        let mut bytes = Vec::new();
        let mut before_digest = None;
        loop {
            step = match step {
                SignatureStep::Complete(value) => return Ok((value, bytes, before_digest)),
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    before_digest = meter.remaining();
                    request.provide(())?
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    bytes.extend_from_slice(request.data());
                    request.provide(())?
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    request.provide(vec![1])?
                }
                SignatureStep::Crypto(_) => panic!("unexpected whole-value request"),
            };
        }
    }

    #[test]
    fn incremental_reference_branches_charge_each_emitted_byte_and_propagate_exhaustion() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root><Signature Id='s'/><target Id='t'><!--secret-->text</target><Transform/></root>",
        ))
        .unwrap();
        let signature = doc
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("Signature"))
            .unwrap()
            .handle();
        let transform = doc
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("Transform"))
            .unwrap()
            .handle();
        let memory = bytesbuf::mem::GlobalPool::new();
        for (uri, enveloped, comments) in [
            ("#t", false, false),
            ("#t", false, true),
            ("#xpointer(id('t'))", false, true),
            ("", true, false),
            ("#s", true, false),
        ] {
            let mut transforms = Vec::new();
            if enveloped {
                transforms.push((Box::from(TRANSFORM_ENVELOPED), transform));
            }
            transforms.push((
                Box::from(if comments {
                    C14N_1_0_COMMENTS
                } else {
                    C14N_1_0
                }),
                transform,
            ));
            let reference = model::Reference {
                uri: uri.into(),
                transforms,
                digest_method: "urn:digest".into(),
                digest_value: vec![1],
            };
            let run = |budget| {
                let meter = Meter::new(TransformBudget::new(budget));
                let result = start_campaign_reference(&doc, signature, &reference, &meter, &memory);
                let result = drive_campaign_reference(result, &meter);
                (result, meter.remaining())
            };
            let (result, remaining) = run(10_000);
            let (checked, bytes, before_digest) = result.unwrap();
            assert!(checked.digest_matched);
            assert!(checked.signed.is_some());
            assert_eq!(
                before_digest.unwrap() - remaining.unwrap(),
                bytes.len() as u64,
                "{uri}: digest bytes must be charged after DigestStart"
            );
            if uri == "#s" {
                assert_eq!(bytes.as_slice(), &[] as &[u8]);
            } else {
                assert_ne!(bytes.as_slice(), &[] as &[u8]);
                assert_eq!(
                    bytes
                        .windows(b"<!--secret-->".len())
                        .any(|w| w == b"<!--secret-->"),
                    uri == "#xpointer(id('t'))"
                );
                let used = 10_000 - remaining.unwrap();
                let (result, _) = run(used - 1);
                assert_eq!(
                    result.err().unwrap().context(),
                    Some("signature transform budget exhausted")
                );
            }
        }
        let reference = model::Reference {
            uri: "https://example.test/external".into(),
            transforms: Vec::new(),
            digest_method: "urn:digest".into(),
            digest_value: vec![1],
        };
        let meter = Meter::new(TransformBudget::unlimited());
        let (checked, bytes, started) = drive_campaign_reference(
            start_campaign_reference(&doc, signature, &reference, &meter, &memory),
            &meter,
        )
        .unwrap();
        assert!(!checked.digest_matched);
        assert!(checked.signed.is_none());
        assert_eq!(bytes.as_slice(), &[] as &[u8]);
        assert!(started.is_none());
    }

    #[test]
    fn exclusive_reference_parameter_errors_propagate_before_starting_a_digest() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root Id='t'><Transform><ec:InclusiveNamespaces xmlns:ec='http://www.w3.org/2001/10/xml-exc-c14n#'/><ec:InclusiveNamespaces xmlns:ec='http://www.w3.org/2001/10/xml-exc-c14n#'/></Transform></root>",
        )).unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let transform = doc
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("Transform"))
            .unwrap()
            .handle();
        let reference = model::Reference {
            uri: "#t".into(),
            transforms: vec![(Box::from(C14N_EXCLUSIVE), transform)],
            digest_method: "urn:digest".into(),
            digest_value: vec![1],
        };
        let meter = Meter::new(TransformBudget::unlimited());
        let memory = bytesbuf::mem::GlobalPool::new();
        let error = drive_campaign_reference(
            start_campaign_reference(&doc, root, &reference, &meter, &memory),
            &meter,
        )
        .err()
        .unwrap();
        assert_eq!(
            error.context(),
            Some("duplicate InclusiveNamespaces element")
        );
    }

    #[test]
    fn literal_attribute_coverage_distinguishes_base_fixup_from_literal_values() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer xml:base='https://example.test/'><target xmlns:p='urn:p' xml:base='child/' p:base='literal' xml:lang='en'/></outer>",
        )).unwrap();
        let target = doc
            .root()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("target"))
            .unwrap();
        let element = target.as_element().unwrap();
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            let options = CanonicalizationEngine::builder().mode(mode).build();
            for attribute in element.attributes() {
                let rewritten = mode == CanonicalizationMode::InclusiveXml11
                    && attribute.namespace_uri() == Some(crate::XML_NS_URI)
                    && attribute.local_name() == "base";
                assert_eq!(
                    super::literal_attribute_covered(
                        attribute.as_node(),
                        target,
                        &options,
                        &Meter::new(TransformBudget::unlimited()),
                        |_| false
                    )
                    .unwrap(),
                    !rewritten,
                );
                assert!(
                    super::literal_attribute_covered(
                        attribute.as_node(),
                        target,
                        &options,
                        &Meter::new(TransformBudget::unlimited()),
                        |_| true
                    )
                    .unwrap()
                );
            }
        }
    }

    #[test]
    fn exclusive_namespace_coverage_observes_element_and_inclusive_default_prefixes() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<p:root xmlns='urn:default' xmlns:p='urn:p' xmlns:q='urn:q'/>",
        ))
        .unwrap();
        let root = doc.root().as_node().child_elements().next().unwrap();
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::Exclusive,
        ] {
            for prefixes in [Vec::<&str>::new(), vec!["#default", "q"]] {
                let options = CanonicalizationEngine::builder()
                    .mode(mode)
                    .inclusive_prefixes(prefixes.iter().copied())
                    .build();
                super::admitted_namespaces(
                    root.as_node(),
                    &Meter::new(TransformBudget::unlimited()),
                    |namespace| {
                        let (prefix, _) = namespace.raw_namespace_binding().unwrap();
                        let prefix = prefix.map(|prefix| doc.interner().resolve(prefix));
                        let expected = prefix == Some("xml")
                            || mode != CanonicalizationMode::Exclusive
                            || prefix == Some("p")
                            || prefixes.contains(&prefix.unwrap_or("#default"));
                        assert_eq!(
                            super::namespace_rendered(
                                root,
                                namespace,
                                &options,
                                &Meter::new(TransformBudget::unlimited()),
                                &|_| true
                            )
                            .unwrap(),
                            expected
                        );
                        Ok(())
                    },
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn transform_octet_budget_failure_is_returned_instead_of_panicking() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root/>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        for budget in [0, 3, 4] {
            let meter = Meter::new(TransformBudget::new(budget));
            let result = apply_transform(
                NodeRef::new(&doc, root),
                State::octets(b"Zg==".to_vec()),
                TRANSFORM_BASE64,
                NodeRef::new(&doc, root),
                &meter,
                &mut XPathCache::new(),
            );
            if budget < 4 {
                assert_eq!(
                    result.err().unwrap().context(),
                    Some("signature transform budget exhausted")
                );
            } else {
                let State::Octets { bytes, .. } = result.unwrap() else {
                    panic!("expected octets")
                };
                assert_eq!(bytes, b"f");
                assert!(meter.charge(1).is_err());
            }
        }
    }

    #[test]
    fn only_node_set_states_have_a_selection() {
        assert!(State::octets(vec![1]).into_selection().is_none());
        let selection = State::Nodes {
            selection: NodeSelection::Subset(BTreeSet::new()),
            anchor: NodeHandle::fresh_owner().unwrap(),
        }
        .into_selection();
        assert!(matches!(selection, Some(NodeSelection::Subset(set)) if set.is_empty()));
    }

    #[test]
    fn digest_context_ids_stop_before_the_counter_wraps() {
        let mut next = usize::MAX - 1;
        assert_eq!(super::take_digest_id(&mut next).unwrap(), usize::MAX - 1);
        assert_eq!(next, usize::MAX);
        assert_eq!(
            super::take_digest_id(&mut next).unwrap_err().context(),
            Some("too many digest contexts")
        );
        assert_eq!(next, usize::MAX);
    }

    #[test]
    fn detached_element_namespace_admission_charges_the_implicit_xml_binding() {
        let mut document = Document::new().unwrap();
        let detached = document.create_element("detached").unwrap().handle();
        let node = crate::dom::NodeRef::new(&document, detached.as_node());
        assert!(node.parent().is_none());
        for limit in 0..=2 {
            let meter = Meter::new(TransformBudget::new(limit));
            let mut visited = Vec::new();
            let result = super::admitted_namespaces(node, &meter, |namespace| {
                let (prefix, uri) = namespace.raw_namespace_binding().unwrap();
                assert_eq!(
                    prefix.map(|prefix| document.interner().resolve(prefix)),
                    Some("xml")
                );
                assert_eq!(document.interner().resolve(uri), crate::XML_NS_URI);
                visited.push(namespace.handle());
                Ok(())
            });
            if limit < 2 {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("signature transform budget exhausted")
                );
                assert_eq!(visited, Vec::<NodeHandle>::new());
            } else {
                result.unwrap();
                assert_eq!(visited.len(), 1);
                assert!(meter.charge(1).is_err());
            }
        }
        let cause = crate::Error::unsupported_feature(crate::Position::START)
            .with_context("namespace visitor stopped");
        let error =
            super::admitted_namespaces(node, &Meter::new(TransformBudget::unlimited()), |_| {
                Err(cause.clone())
            })
            .unwrap_err();
        assert_eq!(error.to_string(), cause.to_string());
    }

    #[test]
    fn collected_output_is_charged_one_bounded_chunk_at_a_time() {
        let xml = format!(
            r#"<root xml:lang="{}">{}</root>"#,
            "l".repeat(64 * 1024),
            "<c/>".repeat(64)
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let orphans: BTreeSet<NodeHandle> = NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        let opts = c14n_options(C14N_1_0).unwrap();
        let limit = opts.output_chunk_size().get();
        let subtree: Vec<_> = opts
            .signature_subtree(NodeRef::new(&doc, root))
            .map(Result::unwrap)
            .collect();
        let subset: Vec<_> = opts
            .signature_subset(&doc, &orphans)
            .map(Result::unwrap)
            .collect();
        for chunks in [&subtree, &subset] {
            assert!(chunks.len() > 1);
            assert!(chunks.iter().all(|chunk| chunk.len() <= limit));
        }
        assert!(subset.iter().map(Vec::len).sum::<usize>() > 64 * 64 * 1024);

        let budget = 1 << 20;
        let mut pulled = 0;
        let error = super::canonical_octets(
            opts.signature_subset(&doc, &orphans).inspect(|chunk| {
                pulled += chunk.as_ref().map_or(0, Vec::len);
            }),
            Some(&Meter::new(TransformBudget::new(budget))),
        )
        .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        assert!(pulled <= usize::try_from(budget).unwrap() + limit);
    }

    #[test]
    fn canonical_text_joins_split_utf8_and_preserves_input_failures() {
        let chunks = [
            Vec::new(),
            b"prefix:".to_vec(),
            vec![0xc3],
            Vec::new(),
            vec![0xa9],
        ];
        assert_eq!(
            super::canonical_text(chunks.into_iter().map(Ok)).unwrap(),
            "prefix:\u{e9}"
        );
        let error = super::canonical_text(iter::once(Ok(vec![0xff]))).unwrap_err();
        assert_eq!(
            error.category(),
            crate::Error::invalid_encoding(crate::Position::START).category()
        );
        let cause = Error::source(&error)
            .unwrap()
            .downcast_ref::<alloc::string::FromUtf8Error>()
            .unwrap();
        assert_eq!(cause.as_bytes(), &[0xff]);

        let original = crate::Error::resource_limit(crate::Position::START)
            .with_context("canonical chunk budget");
        let visited = Cell::new(0);
        let chunks = [
            Ok(b"partial".to_vec()),
            Err(original.clone().into()),
            Ok(b"must remain unread".to_vec()),
        ];
        let error = super::canonical_text(chunks.into_iter().inspect(|_| {
            visited.set(visited.get() + 1);
        }))
        .unwrap_err();
        assert_eq!(visited.get(), 2);
        assert_eq!(error.category(), original.category());
        assert!(
            error.to_string().contains("canonical chunk budget"),
            "{error}"
        );
    }

    fn reference_node_indices(reference: &SignedReference) -> Option<Vec<usize>> {
        reference
            .nodes()
            .map(|nodes| nodes.iter().copied().map(NodeHandle::index).collect())
    }

    #[test]
    #[cfg(feature = "std")]
    fn enveloped_views_compose_with_namespace_axes_for_nonzero_document_roots() {
        let document = Document::parse_str_internal(
            "<r xmlns:p='urn:p'><p:item>kept</p:item><Signature/><tail/></r>",
        )
        .unwrap();
        let source = document.campaign_rotated_root();
        let root = crate::dom::NavigatorExt::document_element(&source)
            .unwrap()
            .as_node();
        let excluded = root.children().nth(1).unwrap().position();
        let view = WithoutSubtree {
            source: &source,
            excluded,
        };
        let namespaces = crate::dom::NamespaceAxisView::new(&view).unwrap();
        for position in 0..namespaces.storage_len() {
            let handle = namespaces.storage_handle(position);
            assert_eq!(namespaces.storage_resolve(handle).unwrap(), position);
        }
        let engine = CanonicalizationEngine::builder().build();
        let octets = super::canonical_octets(
            engine.signature_subtree(crate::dom::NodeRef::from_position(
                &namespaces,
                namespaces.storage_root(),
            )),
            None,
        )
        .unwrap();
        assert_eq!(
            octets,
            b"<r xmlns:p=\"urn:p\"><p:item>kept</p:item><tail></tail></r>"
        );
    }

    #[test]
    fn enveloped_views_forward_source_metadata_axes_and_sorting() {
        let doc = Document::parse_with_options(
            crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:p='urn:p'><first/><Signature/><last/></r>",
            ),
            &crate::dom::DocumentLoadOptions::default()
                .with_base_uri("https://source.test/document.xml"),
            None,
        )
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let children: Vec<_> = root.children().collect();
        let excluded = children[1].position();
        let view = WithoutSubtree {
            source: &doc,
            excluded,
        };
        assert_eq!(view.base_uri(), Some("https://source.test/document.xml"));
        let mut handles = [children[2].handle(), children[0].handle()];
        assert!(view.storage_sort_document_order(&mut handles));
        assert_eq!(handles, [children[0].handle(), children[2].handle()]);

        let namespaces = doc.namespace_axis_view().unwrap();
        let view = WithoutSubtree {
            source: &namespaces,
            excluded,
        };
        let axis: Vec<_> = view
            .storage_namespace_axis_nodes(root.position())
            .unwrap()
            .map(|position| {
                crate::dom::NodeRef::from_position(&view, position)
                    .namespace_binding()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            axis,
            [(Some("p"), "urn:p"), (Some("xml"), crate::XML_NS_URI)]
        );
    }

    #[test]
    fn enveloped_view_observes_edits_to_its_source() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><Signature/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let excluded = root.children().next().unwrap().position();
        let observer = WithoutSubtree {
            source: &doc,
            excluded,
        }
        .storage_edit_observer();
        assert!(observer.unchanged());
        doc.note_edit();
        assert!(!observer.unchanged());
    }

    #[test]
    fn enveloped_source_skips_only_the_selected_subtree() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:p="urn:p" first="one" second="two"><p:item>text</p:item><Signature/><tail><?done ok?></tail></root>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let first = doc.cursor_first_child(root).unwrap();
        let excluded = doc.cursor_next_sibling(first).unwrap();
        let last = doc.cursor_next_sibling(excluded).unwrap();
        let filtered = WithoutSubtree {
            source: &doc,
            excluded: doc.storage_resolve(excluded).unwrap(),
        };
        assert_eq!(filtered.root_handle(), doc.root_handle().as_node());
        assert_eq!(filtered.declaration(), doc.declaration());
        assert_eq!(filtered.doctype_info(root), doc.doctype_info(root));
        assert_eq!(filtered.kind(first), doc.kind(first));
        assert_eq!(filtered.cursor_parent(first), doc.cursor_parent(first));
        assert_eq!(filtered.cursor_first_child(root), Some(first));
        assert_eq!(filtered.cursor_next_sibling(first), Some(last));
        assert_eq!(filtered.cursor_prev_sibling(last), Some(first));
        assert_eq!(
            filtered.cursor_first_child(first),
            doc.cursor_first_child(first)
        );

        let attribute = filtered.cursor_first_attribute(root).unwrap();
        assert_eq!(
            filtered.cursor_next_attribute(attribute),
            doc.cursor_next_attribute(attribute)
        );
        assert_eq!(
            filtered.string_value(attribute),
            doc.string_value(attribute)
        );
        let namespace = filtered.cursor_first_namespace(root).unwrap();
        assert_eq!(
            filtered.cursor_next_namespace(namespace),
            doc.cursor_next_namespace(namespace)
        );
        assert_eq!(
            filtered.cursor_namespace_axis_nodes(root),
            doc.cursor_namespace_axis_nodes(root)
        );
        assert_eq!(
            filtered.namespace_node_name(namespace),
            doc.namespace_node_name(namespace)
        );
        assert_eq!(
            filtered.namespace_binding(namespace),
            doc.namespace_binding(namespace)
        );

        assert!(filtered.same_node(first, first));
        assert_eq!(
            filtered.document_order(first, last),
            doc.document_order(first, last)
        );
        assert_eq!(filtered.expanded_name(first), doc.expanded_name(first));
        assert_eq!(filtered.qname(first), doc.qname(first));
        assert_eq!(filtered.interner().len(), doc.interner().len());
        let pi = doc.cursor_first_child(last).unwrap();
        assert_eq!(filtered.pi_target(pi), doc.pi_target(pi));
    }

    #[test]
    fn c14n_options_accepts_every_canonicalization_uri() {
        // Every one of the six Canonical XML algorithm URIs must map to options (a deleted match
        // arm would make the corresponding URI an error).
        for uri in [
            C14N_1_0,
            C14N_1_0_COMMENTS,
            C14N_1_1,
            C14N_1_1_COMMENTS,
            C14N_EXCLUSIVE,
            C14N_EXCLUSIVE_COMMENTS,
        ] {
            assert!(c14n_options(uri).is_ok(), "expected Ok for {uri}");
        }
        c14n_options("http://example.com/not-a-real-alg")
            .expect_err("unknown canonicalization algorithm");
    }

    #[test]
    fn c14n_options_preserve_each_mode_and_comment_flag() {
        for (uri, mode, comments) in [
            (C14N_1_0, CanonicalizationMode::InclusiveXml10, false),
            (
                C14N_1_0_COMMENTS,
                CanonicalizationMode::InclusiveXml10,
                true,
            ),
            (C14N_1_1, CanonicalizationMode::InclusiveXml11, false),
            (
                C14N_1_1_COMMENTS,
                CanonicalizationMode::InclusiveXml11,
                true,
            ),
            (C14N_EXCLUSIVE, CanonicalizationMode::Exclusive, false),
            (
                C14N_EXCLUSIVE_COMMENTS,
                CanonicalizationMode::Exclusive,
                true,
            ),
        ] {
            let options = c14n_options(uri).unwrap();
            assert_eq!(options.mode(), mode, "{uri}");
            assert_eq!(options.comments(), comments, "{uri}");
        }
    }

    #[test]
    fn is_c14n_alg_is_true_only_for_canonicalization_uris() {
        for uri in [
            C14N_1_0,
            C14N_1_0_COMMENTS,
            C14N_1_1,
            C14N_1_1_COMMENTS,
            C14N_EXCLUSIVE,
            C14N_EXCLUSIVE_COMMENTS,
        ] {
            assert!(is_c14n_alg(uri), "expected c14n alg for {uri}");
        }
        // A transform URI that is not a canonicalization algorithm must be rejected.
        assert!(!is_c14n_alg(TRANSFORM_ENVELOPED));
        assert!(!is_c14n_alg("http://example.com/not-a-real-alg"));
    }

    #[test]
    fn prefix_list_is_read_only_for_exclusive_algorithms() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            r#"<ds:CanonicalizationMethod xmlns:ds="http://www.w3.org/2000/09/xmldsig#""#,
            r#" xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#">"#,
            r#"<ec:InclusiveNamespaces PrefixList="soap  wsse #default"/>"#,
            "</ds:CanonicalizationMethod>",
        )))
        .expect("valid test document");
        let node = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("document element");

        let exclusive = c14n_options_at(crate::dom::NodeRef::new(&doc, node), C14N_EXCLUSIVE)
            .expect("exclusive options");
        assert_eq!(exclusive.inclusive_prefixes(), ["soap", "wsse", "#default"]);

        // The parameter is inapplicable to inclusive algorithms and must fail closed.
        let inclusive_err = c14n_options_at(crate::dom::NodeRef::new(&doc, node), C14N_1_0)
            .expect_err("InclusiveNamespaces must be rejected on inclusive C14N");
        assert_eq!(
            inclusive_err.category(),
            crate::ErrorCategory::UnsupportedFeature
        );
    }

    #[test]
    fn exclusive_prefix_list_rejects_unrecognized_parameter_elements() {
        for xml in [
            concat!(
                r#"<ds:Transform xmlns:ds="http://www.w3.org/2000/09/xmldsig#""#,
                r#" xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#" xmlns:x="urn:wrong">"#,
                r#"<x:InclusiveNamespaces PrefixList="wrong-namespace"/>"#,
                r#"<ec:InclusiveNamespaces PrefixList="correct"/>"#,
                "</ds:Transform>",
            ),
            concat!(
                r#"<ds:Transform xmlns:ds="http://www.w3.org/2000/09/xmldsig#""#,
                r#" xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#">"#,
                r#"<ec:WrongLocal PrefixList="wrong-local"/>"#,
                r#"<ec:InclusiveNamespaces PrefixList="correct"/>"#,
                "</ds:Transform>",
            ),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let node = doc
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap();
            let err = c14n_options_at(crate::dom::NodeRef::new(&doc, node), C14N_EXCLUSIVE)
                .expect_err("unrecognized parameter child must be rejected");
            assert_eq!(err.category(), crate::ErrorCategory::UnsupportedFeature);
        }
    }

    #[test]
    fn subtree_ignores_nodes_that_cannot_root_a_reference() {
        let doc = Document::parse(StringEventReader::from_str("<root attribute=\"value\"/>"))
            .expect("valid test document");
        let attribute = doc
            .cursor_attributes(
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .expect("document element"),
            )
            .next()
            .expect("test attribute");
        let mut set = BTreeSet::new();

        subtree_into_set(crate::dom::NodeRef::new(&doc, attribute), true, &mut set);

        assert!(set.is_empty());
    }

    #[test]
    fn subtree_comment_and_removal_semantics_are_exact() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><p:child attr="v"><!--comment--><leaf/></p:child></root>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc.root_handle().as_node();
        let element = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = crate::dom::NodeRef::new(&doc, element)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let comment = doc
            .cursor_descendants(child)
            .find(|&node| doc.kind(node) == NodeKind::Comment)
            .unwrap();

        let mut without_comments = BTreeSet::new();
        subtree_into_set(
            crate::dom::NodeRef::new(&doc, root),
            false,
            &mut without_comments,
        );
        assert!(without_comments.contains(&element));
        assert!(!without_comments.contains(&comment));

        let mut with_comments = BTreeSet::new();
        subtree_into_set(
            crate::dom::NodeRef::new(&doc, root),
            true,
            &mut with_comments,
        );
        assert!(with_comments.contains(&comment));
        assert!(with_comments.contains(&child));
        assert!(
            doc.cursor_attributes(child)
                .all(|attribute| with_comments.contains(&attribute))
        );

        for namespaces_are_per_element in [false, true] {
            let mut removed = with_comments.clone();
            remove_subtree_from_set_with_namespaces(
                crate::dom::NodeRef::new(&doc, child),
                &mut removed,
                namespaces_are_per_element,
            );
            assert!(!removed.contains(&child));
            assert!(!removed.contains(&comment));
            assert!(
                doc.cursor_attributes(child)
                    .all(|attribute| !removed.contains(&attribute))
            );
            assert!(
                doc.cursor_namespaces(child)
                    .all(|namespace| !removed.contains(&namespace))
            );
        }

        let own_namespace_doc = Document::parse(StringEventReader::from_str(
            r#"<root><child xmlns:q="urn:q"><q:leaf/></child></root>"#,
        ))
        .unwrap();
        let root = own_namespace_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = crate::dom::NodeRef::new(&own_namespace_doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut set = BTreeSet::new();
        subtree_into_set(
            crate::dom::NodeRef::new(&own_namespace_doc, child),
            true,
            &mut set,
        );
        let namespace = own_namespace_doc.cursor_namespaces(child).next().unwrap();
        assert!(set.contains(&namespace));
        remove_subtree_from_set_with_namespaces(
            crate::dom::NodeRef::new(&own_namespace_doc, child),
            &mut set,
            false,
        );
        assert!(!set.contains(&namespace));
    }

    #[test]
    fn selection_length_counts_subsets_subtrees_and_exclusions() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:p="urn:p"><p:child/><other/></root>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut subset = BTreeSet::new();
        subset.insert(root);
        subset.insert(child);
        assert_eq!(selection_len(&doc, &NodeSelection::Subset(subset)), 2);

        let full = NodeSelection::Subtree {
            anchor: root,
            include_comments: false,
            excluded: None,
        };
        let excluded = NodeSelection::Subtree {
            anchor: root,
            include_comments: false,
            excluded: Some(child),
        };
        assert!(selection_len(&doc, &full) > selection_len(&doc, &excluded));
        assert!(selection_len(&doc, &excluded) > 0);

        let mut expected = BTreeSet::new();
        subtree_into_set(crate::dom::NodeRef::new(&doc, root), false, &mut expected);
        remove_subtree_from_set_with_namespaces(
            crate::dom::NodeRef::new(&doc, child),
            &mut expected,
            false,
        );
        assert_eq!(selection_len(&doc, &excluded), expected.len());
    }

    #[test]
    fn xpath_filter_uses_one_based_singleton_context_and_exact_budget() {
        let doc = Document::parse(StringEventReader::from_str("<root xmlns='http://www.w3.org/2000/09/xmldsig#'><Transform><XPath>position() = 1 and last() = 1</XPath></Transform><item/></root>"))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let item = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let set = BTreeSet::from([item]);
        let probe = Meter::new(TransformBudget::default());
        let allowance = probe.remaining().unwrap();
        let filtered = xpath_filter(
            &doc,
            &set,
            crate::dom::NodeRef::new(&doc, transform),
            &probe,
            &mut XPathCache::new(),
        )
        .unwrap();
        assert_eq!(filtered, set);
        let exact = allowance - probe.remaining().unwrap();
        // Setup charges descendants/text, expression length, ancestor/namespace scope, plus 1 node.
        assert!(exact > 1);

        let meter = Meter::new(TransformBudget::new(exact));
        let filtered = xpath_filter(
            &doc,
            &set,
            crate::dom::NodeRef::new(&doc, transform),
            &meter,
            &mut XPathCache::new(),
        )
        .unwrap();
        assert_eq!(filtered, set);
        assert!(meter.charge(1).is_err());

        assert!(
            xpath_filter(
                &doc,
                &set,
                crate::dom::NodeRef::new(&doc, transform),
                &Meter::new(TransformBudget::new(exact - 1)),
                &mut XPathCache::new()
            )
            .is_err()
        );

        let invalid = Document::parse(StringEventReader::from_str("<root xmlns='http://www.w3.org/2000/09/xmldsig#'><Transform><XPath>$missing</XPath></Transform><item/></root>"))
        .unwrap();
        let root = invalid
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&invalid, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let item = crate::dom::NodeRef::new(&invalid, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        assert_eq!(
            xpath_filter(
                &invalid,
                &BTreeSet::from([item]),
                crate::dom::NodeRef::new(&invalid, transform),
                &Meter::new(TransformBudget::unlimited()),
                &mut XPathCache::new()
            )
            .unwrap_err()
            .context(),
            Some("unbound variable '$missing'")
        );
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "exact shared-budget boundary matrix")]
    fn xpath_inner_work_is_shared_across_nodes_and_reference_filters() {
        for expression in [
            "count(for $i in 1 to 20 return $i) = 20",
            "string-length(concat(string(.), '1234567890')) > 0",
            "count(/root/item) = 2",
        ] {
            let doc = Document::parse(StringEventReader::from_str(&(format!(
                "<root xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:Transform><ds:XPath>{expression}</ds:XPath></ds:Transform><item/><item/></root>"
            )))).unwrap();
            let root = doc
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap();
            let transform = crate::dom::NodeRef::new(&doc, root)
                .child_elements()
                .map(|element| element.as_node().handle())
                .next()
                .unwrap();
            let items: Vec<_> = crate::dom::NodeRef::new(&doc, root)
                .child_elements()
                .map(|element| element.as_node().handle())
                .skip(1)
                .collect();
            let one = BTreeSet::from([items[0]]);
            let two = BTreeSet::from([items[0], items[1]]);
            let mut cache = XPathCache::new();
            let setup_probe = Meter::new(TransformBudget::default());
            let setup_allowance = setup_probe.remaining().unwrap();
            assert!(
                xpath_filter(
                    &doc,
                    &BTreeSet::new(),
                    crate::dom::NodeRef::new(&doc, transform),
                    &setup_probe,
                    &mut cache,
                )
                .unwrap()
                .is_empty()
            );
            let setup_cost = setup_allowance - setup_probe.remaining().unwrap();
            assert!(
                setup_cost > 0,
                "{expression}: XPath setup work was not charged"
            );

            let probe = Meter::new(TransformBudget::default());
            let allowance = probe.remaining().unwrap();
            assert_eq!(
                xpath_filter(
                    &doc,
                    &one,
                    crate::dom::NodeRef::new(&doc, transform),
                    &probe,
                    &mut cache,
                )
                .unwrap(),
                one
            );
            // Sequence storage and strings charge bytes as well as iteration and traversal.
            // Measure one evaluation so this tests sharing, not a particular Value layout.
            let cost = allowance - probe.remaining().unwrap();
            let eval_cost = cost - setup_cost;
            assert!(
                eval_cost > 1,
                "{expression}: inner XPath work was not charged"
            );
            for _ in 0..2 {
                assert_eq!(
                    xpath_filter(
                        &doc,
                        &one,
                        crate::dom::NodeRef::new(&doc, transform),
                        &Meter::new(TransformBudget::new(cost)),
                        &mut cache
                    )
                    .unwrap(),
                    one
                );
            }
            let shared = Meter::new(TransformBudget::new(2 * cost - 1));
            assert_eq!(
                xpath_filter(
                    &doc,
                    &one,
                    crate::dom::NodeRef::new(&doc, transform),
                    &shared,
                    &mut cache
                )
                .unwrap(),
                one
            );
            assert_eq!(shared.remaining(), Some(cost - 1), "{expression}");
            assert_eq!(
                xpath_filter(
                    &doc,
                    &one,
                    crate::dom::NodeRef::new(&doc, transform),
                    &shared,
                    &mut cache
                )
                .unwrap_err()
                .context(),
                Some("signature transform budget exhausted")
            );
            assert_eq!(shared.remaining(), Some(0), "{expression}");
            let two_cost = setup_cost + 2 * eval_cost;
            let shared_nodes = Meter::new(TransformBudget::new(two_cost));
            assert_eq!(
                xpath_filter(
                    &doc,
                    &two,
                    crate::dom::NodeRef::new(&doc, transform),
                    &shared_nodes,
                    &mut cache,
                )
                .unwrap(),
                two
            );
            assert_eq!(shared_nodes.remaining(), Some(0), "{expression}");
            assert_eq!(
                xpath_filter(
                    &doc,
                    &two,
                    crate::dom::NodeRef::new(&doc, transform),
                    &Meter::new(TransformBudget::new(two_cost - 1)),
                    &mut cache
                )
                .unwrap_err()
                .context(),
                Some("signature transform budget exhausted")
            );
        }
    }

    #[test]
    fn immutable_reference_path_matches_materialized_workspace() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            r#"<root xmlns:p="urn:outer"><target Id="target"><p:data>kept</p:data>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:test:sig"/>"#,
            r##"<ds:Reference URI="#target"><ds:Transforms>"##,
            r#"<ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"/>"#,
            r#"<ds:Transform Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
            r#"</ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>"#,
            r##"<ds:Reference URI="#other"><ds:Transforms>"##,
            r#"<ds:Transform Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
            r#"</ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>"#,
            r#"</ds:SignedInfo><ds:SignatureValue>AA==</ds:SignatureValue></ds:Signature>"#,
            r#"</target><other Id="other" xmlns:p="urn:shadow"><p:value xml:lang="en">fixed</p:value></other><noise/></root>"#,
        )))
        .expect("valid test document");
        let signature = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| model::is_dsig(crate::dom::NodeRef::new(&doc, node), "Signature"))
            .expect("signature element");
        let parsed = model::parse(crate::dom::NodeRef::new(&doc, signature))
            .expect("valid signature structure");
        assert!(!references_need_namespace_axis(&parsed.references));

        let direct_ids = IdIndex::new();
        let mut materialized = doc.clone_deep().unwrap();
        let materialized_signature = materialized.remap_cloned_handle(&doc, signature);
        materialized.materialize_namespace_nodes().unwrap();
        let materialized_parsed = model::parse(crate::dom::NodeRef::new(
            &materialized,
            materialized_signature,
        ))
        .unwrap();
        let materialized_ids = IdIndex::new();

        for (reference, materialized_reference) in parsed
            .references
            .iter()
            .zip(&materialized_parsed.references)
        {
            let mut direct_xpath_cache = XPathCache::new();
            let direct = reference_octets(
                crate::dom::NodeRef::new(&doc, signature),
                &doc,
                &direct_ids,
                reference,
                &Meter::new(TransformBudget::unlimited()),
                false,
                &mut direct_xpath_cache,
            )
            .unwrap()
            .unwrap();
            let mut expected_xpath_cache = XPathCache::new();
            let expected = reference_octets(
                crate::dom::NodeRef::new(&materialized, materialized_signature),
                &materialized,
                &materialized_ids,
                materialized_reference,
                &Meter::new(TransformBudget::unlimited()),
                true,
                &mut expected_xpath_cache,
            )
            .unwrap()
            .unwrap();

            assert_eq!(direct.0, expected.0, "{}", reference.uri);
            assert_eq!(
                direct.1.anchor().map(NodeHandle::index),
                expected.1.anchor().map(NodeHandle::index)
            );
            assert_eq!(
                reference_node_indices(&direct.1),
                reference_node_indices(&expected.1),
            );
            for &node in direct.1.nodes().expect("canonicalized node coverage") {
                let _ = doc.kind(node);
            }
        }
    }

    #[test]
    fn xpath_namespace_view_matches_materialized_workspace_and_returns_caller_nodes() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            r#"<root><outside/><target Id="target" xmlns:p="urn:p"><p:item>kept</p:item></target>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:test:sig"/>"#,
            r##"<ds:Reference URI="#target"><ds:Transforms>"##,
            r#"<ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xpath-19991116">"#,
            r#"<ds:XPath>count(/root/outside)=1 and (self::* or self::text() or (name()='p' and .='urn:p' and parent::*[namespace::p='urn:p']))</ds:XPath>"#,
            r#"</ds:Transform><ds:Transform Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"#,
            r#"</ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/><ds:DigestValue>AA==</ds:DigestValue>"#,
            r#"</ds:Reference></ds:SignedInfo><ds:SignatureValue>AA==</ds:SignatureValue>"#,
            r#"</ds:Signature></root>"#,
        )))
        .expect("valid test document");
        let signature = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| model::is_dsig(crate::dom::NodeRef::new(&doc, node), "Signature"))
            .expect("signature element");
        let parsed = model::parse(crate::dom::NodeRef::new(&doc, signature))
            .expect("valid signature structure");
        let reference = parsed.references.first().expect("one reference");
        assert_eq!(reference.transforms[0].0.as_ref(), TRANSFORM_XPATH);
        assert!(references_need_namespace_axis(&parsed.references));

        let view = doc.namespace_axis_view().unwrap();
        let target = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| doc.local_name(node) == Some("target"))
            .expect("target element");
        let mut initial = BTreeSet::new();
        subtree_into_set(crate::dom::NodeRef::new(&view, target), false, &mut initial);
        let mut xpath_cache = XPathCache::new();
        let filtered = xpath_filter(
            &view,
            &initial,
            crate::dom::NodeRef::new(&view, reference.transforms[0].1),
            &Meter::new(TransformBudget::unlimited()),
            &mut xpath_cache,
        )
        .expect("XPath filtering succeeds");
        assert_two_parented_p_namespaces(&view, &filtered);

        let mut direct_xpath_cache = XPathCache::new();
        let direct = reference_octets(
            crate::dom::NodeRef::new(&view, signature),
            &doc,
            &IdIndex::new(),
            reference,
            &Meter::new(TransformBudget::unlimited()),
            true,
            &mut direct_xpath_cache,
        )
        .unwrap()
        .unwrap();

        let mut materialized = doc.clone_deep().unwrap();
        let materialized_signature = materialized.remap_cloned_handle(&doc, signature);
        materialized.materialize_namespace_nodes().unwrap();
        let materialized_parsed = model::parse(crate::dom::NodeRef::new(
            &materialized,
            materialized_signature,
        ))
        .unwrap();
        let mut expected_xpath_cache = XPathCache::new();
        let expected = reference_octets(
            crate::dom::NodeRef::new(&materialized, materialized_signature),
            &materialized,
            &IdIndex::new(),
            &materialized_parsed.references[0],
            &Meter::new(TransformBudget::unlimited()),
            true,
            &mut expected_xpath_cache,
        )
        .unwrap()
        .unwrap();

        assert_eq!(direct.0, expected.0);
        assert_eq!(
            direct.1.anchor().map(NodeHandle::index),
            expected.1.anchor().map(NodeHandle::index)
        );
        assert_eq!(
            reference_node_indices(&direct.1),
            reference_node_indices(&expected.1),
        );
        assert_eq!(direct.1.anchor(), Some(target));
        assert!(
            direct
                .1
                .nodes()
                .expect("canonicalized node coverage")
                .iter()
                .all(|&node| doc.kind(node) != NodeKind::Namespace)
        );
    }

    fn assert_two_parented_p_namespaces(
        view: &(impl Navigator + ?Sized),
        nodes: &BTreeSet<NodeHandle>,
    ) {
        let selected: Vec<_> = nodes
            .iter()
            .map(|&node| view.resolve(node).expect("selected source node"))
            .filter(|node| {
                node.kind() == NodeKind::Namespace && node.namespace_node_name() == Some("p")
            })
            .collect();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().all(|node| node.parent().is_some()));
    }

    #[test]
    fn enveloped_view_preserves_context_comments_and_document_markup() {
        let doc = Document::parse(StringEventReader::from_str(r#"<!--before--><outer xmlns="urn:outer" xmlns:p="urn:p" xml:lang="en" xml:base="../base/"><middle xmlns=""><target><p:value/><!--kept--><Signature xmlns:q="urn:discard"><q:child/></Signature><?after yes?></target></middle></outer><!--after-->"#))
        .unwrap();
        let target = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|&node| doc.local_name(node) == Some("target"))
            .unwrap();
        let signature = crate::dom::NodeRef::new(&doc, target)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let view = WithoutSubtree {
            source: &doc,
            excluded: doc.storage_resolve(signature).unwrap(),
        };
        let first = crate::dom::NodeRef::new(&doc, target)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert_eq!(
            view.cursor_prev_sibling(first),
            doc.cursor_prev_sibling(first)
        );
        let mut removed = doc.clone_deep().unwrap();
        let removed_signature = removed.remap_cloned_handle(&doc, signature);
        removed.detach(removed_signature);
        for anchor in [doc.root_handle().as_node(), target] {
            for mode in [
                CanonicalizationMode::InclusiveXml10,
                CanonicalizationMode::InclusiveXml11,
                CanonicalizationMode::Exclusive,
            ] {
                for comments in [false, true] {
                    let options = crate::c14n::CanonicalizationEngine::builder()
                        .mode(mode)
                        .comments(comments)
                        .build();
                    assert_eq!(
                        canonicalize_subtree_without(
                            crate::dom::NodeRef::new(&doc, anchor),
                            signature,
                            &options
                        )
                        .unwrap(),
                        options.collect_subtree(crate::dom::NodeRef::new(
                            &removed,
                            removed.remap_cloned_handle(&doc, anchor)
                        )),
                        "{mode:?}, comments={comments}, document={}",
                        // coverage:off -- test-only assertion diagnostic runs only on mismatch.
                        anchor == doc.root_handle().as_node() // coverage:on
                    );
                }
            }
        }
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn enveloped_view_on_read_only_source_keeps_original_node_ids() {
        let source = Document::parse(StringEventReader::from_str(r#"<root xmlns:p="urn:p" xml:lang="en"><target><Signature/><p:item><!--kept--></p:item></target></root>"#))
        .unwrap();
        let readonly =
            ReadOnlyDocument::from_document(&source).expect("document fits read-only storage");
        let target = readonly
            .resolve(readonly.root_handle())
            .unwrap()
            .descendants()
            .map(crate::dom::NodeRef::handle)
            .find(|&node| readonly.local_name(node) == Some("target"))
            .unwrap();
        let signature = readonly
            .node(target)
            .expect("retained source position")
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut removed = source.clone_deep().unwrap();
        let removed_target = removed
            .cursor_descendants(removed.root_handle().as_node())
            .find(|&node| removed.local_name(node) == Some("target"))
            .unwrap();
        let removed_signature = crate::dom::NodeRef::new(&removed, removed_target)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        removed.detach(removed_signature);
        let options = crate::c14n::CanonicalizationEngine::builder()
            .comments(true)
            .build();
        assert_eq!(
            canonicalize_subtree_without(
                crate::dom::NodeRef::new(&readonly, target),
                signature,
                &options
            )
            .unwrap(),
            options.collect_subtree(crate::dom::NodeRef::new(&removed, removed_target))
        );
        assert_eq!(readonly.local_name(signature), Some("Signature"));
    }

    #[test]
    fn excluding_the_reference_anchor_canonicalizes_to_empty() {
        let doc =
            Document::parse(StringEventReader::from_str("<doc><root/><outside/></doc>")).unwrap();
        let document = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let root = crate::dom::NodeRef::new(&doc, document)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let outside = crate::dom::NodeRef::new(&doc, document)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();

        let mut selected = BTreeSet::from([outside]);
        super::admitted_subtree_into_set(
            crate::dom::NodeRef::new(&doc, root),
            false,
            &mut selected,
            Some(root),
            &Meter::new(TransformBudget::new(0)),
        )
        .unwrap();
        assert_eq!(selected, BTreeSet::from([outside]));
        assert_eq!(
            canonicalize_subtree_without(
                crate::dom::NodeRef::new(&doc, root),
                root,
                &crate::c14n::CanonicalizationEngine::builder().build()
            )
            .unwrap(),
            ""
        );
        assert_eq!(
            canonicalize_subtree_without(
                crate::dom::NodeRef::new(&doc, root),
                outside,
                &crate::c14n::CanonicalizationEngine::builder().build()
            )
            .unwrap_err()
            .context(),
            Some("enveloped Signature is outside the referenced subtree")
        );
        let selection = NodeSelection::Subtree {
            anchor: root,
            include_comments: false,
            excluded: Some(outside),
        };
        assert_eq!(
            canonicalize_covered(
                &doc,
                &doc,
                &selection,
                &CanonicalizationEngine::builder().build(),
                &Meter::new(TransformBudget::unlimited()),
            )
            .unwrap_err()
            .context(),
            Some("enveloped Signature is outside the referenced subtree")
        );
    }

    // coverage:off -- test-only error assertion must not run its failure arm when rejection works.
    #[test]
    fn xpath_transform_rejects_a_lazy_subtree_state() {
        let doc = Document::parse(StringEventReader::from_str(
            r"<root><Transform><XPath>true()</XPath></Transform></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let state = State::Nodes {
            selection: NodeSelection::Subtree {
                anchor: root,
                include_comments: false,
                excluded: None,
            },
            anchor: root,
        };

        let result = apply_transform(
            crate::dom::NodeRef::new(&doc, root),
            state,
            TRANSFORM_XPATH,
            crate::dom::NodeRef::new(&doc, transform),
            &Meter::new(TransformBudget::unlimited()),
            &mut XPathCache::new(),
        );
        let Err(error) = result else {
            panic!("lazy subtree XPath input must be rejected");
        };
        assert_eq!(
            error.context(),
            Some("XPath transform requires a per-element namespace-axis source")
        );
    }
    // coverage:on

    // coverage:off -- test-only result-shape assertion fails if base64 is not decoded to octets.
    #[test]
    fn transform_budget_charges_base64_c14n_and_default_reference_exactly() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root Id=\"target\"><child/></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();

        let base64_meter = Meter::new(TransformBudget::new(4));
        let decoded = apply_transform(
            crate::dom::NodeRef::new(&doc, root),
            State::octets(b"Zg==".to_vec()),
            TRANSFORM_BASE64,
            crate::dom::NodeRef::new(&doc, child),
            &base64_meter,
            &mut XPathCache::new(),
        )
        .unwrap();
        let State::Octets { bytes, .. } = decoded else {
            panic!("base64 must produce octets");
        };
        assert_eq!(bytes, b"f");
        assert!(base64_meter.charge(1).is_err());

        let subset = BTreeSet::from([root]);
        // 6 coverage steps, 8 subset-canonicalization walk steps, plus the 13 bytes of `<root></root>`.
        let c14n_meter = Meter::new(TransformBudget::new(27));
        apply_transform(
            crate::dom::NodeRef::new(&doc, root),
            State::Nodes {
                selection: NodeSelection::Subset(subset),
                anchor: root,
            },
            C14N_1_0,
            crate::dom::NodeRef::new(&doc, child),
            &c14n_meter,
            &mut XPathCache::new(),
        )
        .unwrap();
        assert!(c14n_meter.charge(1).is_err());

        let reference = model::Reference {
            uri: "#target".into(),
            transforms: Vec::new(),
            digest_method: "urn:digest".into(),
            digest_value: Vec::new(),
        };
        // 13 selection and coverage steps plus the 40 bytes of `<root Id="target"><child></child></root>`.
        let reference_meter = Meter::new(TransformBudget::new(53));
        reference_octets(
            crate::dom::NodeRef::new(&doc, root),
            &doc,
            &IdIndex::new(),
            &reference,
            &reference_meter,
            false,
            &mut XPathCache::new(),
        )
        .unwrap()
        .unwrap();
        assert!(reference_meter.charge(1).is_err());
    }
    // coverage:on

    #[test]
    fn base64_transform_treats_non_ascii_whitespace_the_same_at_every_position() {
        let doc = Document::parse(StringEventReader::from_str(
            "<root xmlns='http://www.w3.org/2000/09/xmldsig#'><Transform><XPath>\u{a0}true()\u{a0}</XPath></Transform></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let decode = |input: &str| {
            apply_transform(
                crate::dom::NodeRef::new(&doc, root),
                State::octets(input.as_bytes().to_vec()),
                TRANSFORM_BASE64,
                crate::dom::NodeRef::new(&doc, root),
                &Meter::new(TransformBudget::default()),
                &mut XPathCache::new(),
            )
            .is_ok()
        };
        assert!(decode(" Zm9v\nYmFy\t"));
        let edge = decode("Zm9vYmFy\u{a0}");
        let between = decode("Zm9v\u{a0}YmFy");
        assert_eq!(edge, between);
        assert!(!edge);

        let transform = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert!(
            xpath_filter(
                &doc,
                &BTreeSet::from([root]),
                crate::dom::NodeRef::new(&doc, transform),
                &Meter::new(TransformBudget::default()),
                &mut XPathCache::new(),
            )
            .is_err()
        );
    }

    // coverage:off -- test-only result-shape and error assertions have intentionally unexecuted panic arms.
    #[test]
    fn c14n_octet_input_materializes_namespace_nodes() {
        let source = r#"<root xmlns:p="urn:p"><p:child/></root>"#;
        let doc = Document::parse(StringEventReader::from_str("<config/>")).unwrap();
        let State::Octets { bytes, .. } = c14n_of_state(
            &doc,
            &doc,
            State::octets(source.as_bytes().to_vec()),
            &crate::c14n::CanonicalizationEngine::builder().build(),
            &Meter::new(TransformBudget::default()),
        )
        .unwrap() else {
            panic!("canonicalization must produce octets");
        };
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            r#"<root xmlns:p="urn:p"><p:child></p:child></root>"#
        );
        let Err(error) = c14n_of_state(
            &doc,
            &doc,
            State::octets(vec![0xff]),
            &crate::c14n::CanonicalizationEngine::builder().build(),
            &Meter::new(TransformBudget::default()),
        ) else {
            panic!("non-UTF-8 canonicalization input must fail");
        };
        assert_eq!(
            error.context(),
            Some("canonicalization input octets are not UTF-8")
        );
    }
    // coverage:on

    // coverage:off -- test-only result-shape assertion fails if XSLT does not produce octets.
    #[cfg(feature = "dsig-xslt")]
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one signed-document scenario checks state and budget failures"
    )]
    fn xslt_state_errors_and_work_budget_are_enforced() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            r#"<root><Transform><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">"#,
            r#"<xsl:output method="xml" omit-xml-declaration="yes"/>"#,
            r#"<xsl:template match="/"><xsl:message>diagnostic only</xsl:message><marker>kept</marker></xsl:template>"#,
            "</xsl:stylesheet></Transform><input/></root>",
        )))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let input = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();

        assert_eq!(
            state_source_xml(
                &doc,
                &doc,
                &State::octets(vec![0xff]),
                &Meter::new(TransformBudget::unlimited())
            )
            .unwrap_err()
            .context(),
            Some("XSLT transform input is not UTF-8")
        );

        let make_state = || State::Nodes {
            selection: NodeSelection::Subtree {
                anchor: input,
                include_comments: false,
                excluded: None,
            },
            anchor: input,
        };
        let State::Octets { bytes, .. } = apply_transform(
            crate::dom::NodeRef::new(&doc, root),
            make_state(),
            TRANSFORM_XSLT,
            crate::dom::NodeRef::new(&doc, transform),
            &Meter::configured(
                crate::dsig::VerificationOptions::new()
                    .with_transform_budget(TransformBudget::unlimited())
                    .with_xslt_transforms(true),
                None,
            ),
            &mut XPathCache::new(),
        )
        .unwrap() else {
            panic!("XSLT must produce octets");
        };
        assert_eq!(bytes, b"<marker>kept</marker>");
        let meter = Meter::configured(
            crate::dsig::VerificationOptions::new()
                .with_transform_budget(TransformBudget::new(bytes.len() as u64))
                .with_xslt_transforms(true),
            None,
        );
        let error = apply_transform(
            crate::dom::NodeRef::new(&doc, root),
            make_state(),
            TRANSFORM_XSLT,
            crate::dom::NodeRef::new(&doc, transform),
            &meter,
            &mut XPathCache::new(),
        )
        .err()
        .expect("output-sized budget must not cover stylesheet work");
        assert_eq!(
            error.context(),
            Some("signature transform budget exhausted")
        );
        assert!(meter.charge(1).is_err());

        let unlimited = Meter::new(TransformBudget::unlimited());
        let missing = Document::parse(StringEventReader::from_str(
            "<root><Transform/><input/></root>",
        ))
        .unwrap();
        let root = missing
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&missing, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let input = crate::dom::NodeRef::new(&missing, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let state = State::Nodes {
            selection: NodeSelection::Subtree {
                anchor: input,
                include_comments: false,
                excluded: None,
            },
            anchor: input,
        };
        assert_eq!(
            xslt_transform(
                &missing,
                crate::dom::NodeRef::new(&missing, transform),
                &state,
                &unlimited
            )
            .unwrap_err()
            .context(),
            Some("XSLT transform missing an xsl:stylesheet")
        );

        let invalid = Document::parse(StringEventReader::from_str(concat!(
            r#"<root><Transform><xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">"#,
            r#"<xsl:template match="["><marker/></xsl:template>"#,
            "</xsl:stylesheet></Transform><input/></root>",
        )))
        .unwrap();
        let root = invalid
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let transform = crate::dom::NodeRef::new(&invalid, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let input = crate::dom::NodeRef::new(&invalid, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let state = State::Nodes {
            selection: NodeSelection::Subtree {
                anchor: input,
                include_comments: false,
                excluded: None,
            },
            anchor: input,
        };
        assert_eq!(
            xslt_transform(
                &invalid,
                crate::dom::NodeRef::new(&invalid, transform),
                &state,
                &unlimited
            )
            .unwrap_err()
            .context(),
            Some("expected a node test")
        );
    }
    // coverage:on

    #[test]
    fn xpath_cache_reuses_compilation_with_fresh_here_and_namespace_contexts() {
        let doc = Document::parse(StringEventReader::from_str(concat!(
            r#"<root xmlns:x="urn:x" xmlns:y="urn:y">"#,
            "<here-a/><here-b/><x:item/><y:item/></root>",
        )))
        .expect("valid test document");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root element");
        let child = |name| {
            crate::dom::NodeRef::new(&doc, root)
                .child_elements()
                .map(|element| element.as_node().handle())
                .find(|&node| doc.local_name(node) == Some(name))
                .expect("named child")
        };
        let here_a = child("here-a");
        let here_b = child("here-b");
        let items: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .filter(|&node| doc.local_name(node) == Some("item"))
            .collect();
        let expression = "self::p:item and count(here() | /root/here-a) = 1";
        let mut cache = XPathCache::new();
        assert!(cache.registry.is_none());
        let compiled = cache.compile(expression).unwrap();

        assert!(
            compiled
                .as_xpath()
                .evaluate_boolean_at(
                    crate::dom::NodeRef::new(&doc, items[0]),
                    &Context::new().with_namespace("p", "urn:x"),
                    &HereFn { node: here_a },
                    1,
                    1
                )
                .unwrap()
        );
        assert!(
            !compiled
                .as_xpath()
                .evaluate_boolean_at(
                    crate::dom::NodeRef::new(&doc, items[1]),
                    &Context::new().with_namespace("p", "urn:y"),
                    &HereFn { node: here_b },
                    1,
                    1
                )
                .unwrap()
        );
        assert!(
            compiled
                .as_xpath()
                .evaluate_boolean_at(
                    crate::dom::NodeRef::new(&doc, items[1]),
                    &Context::new().with_namespace("p", "urn:y"),
                    &HereFn { node: here_a },
                    1,
                    1
                )
                .unwrap()
        );
        drop(compiled);
        let registry = Arc::clone(cache.registry.as_ref().unwrap());
        cache.compile(expression).unwrap();
        assert!(Arc::ptr_eq(cache.registry.as_ref().unwrap(), &registry));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.compilations, 1);
    }

    #[test]
    fn xpath_cache_retention_is_bounded() {
        let mut cache = XPathCache::new();
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        for i in 0..=MAX_CACHED_XPATH_EXPRESSIONS {
            let expression = format!("position() = {}", i + 1);
            let compiled = cache.compile(&expression).unwrap();
            if i == MAX_CACHED_XPATH_EXPRESSIONS {
                assert!(matches!(compiled, super::CompiledXPath::Owned(_)));
                assert!(matches!(
                    compiled.as_xpath().evaluate(
                        crate::dom::NodeRef::new(&doc, root),
                        &Context::new(),
                        &HereFn { node: root }
                    ),
                    Ok(super::Value::Bool(false))
                ));
            }
        }

        assert_eq!(cache.entries.len(), MAX_CACHED_XPATH_EXPRESSIONS);
        assert_eq!(cache.compilations, MAX_CACHED_XPATH_EXPRESSIONS + 1);
    }

    #[test]
    fn wrapping_check_is_never_suspicious_without_an_anchor() {
        // `SignedReference::anchor` is only `None` for a reference whose transform chain produced
        // octets unrelated to any node in `doc` (e.g. a base64 transform) — `reference_octets`
        // always sets an anchor for a same-document node-set reference, so this shape is not
        // reachable through `verify`. Exercise the defensive branch directly.
        let doc =
            Document::parse(StringEventReader::from_str("<root/>")).expect("valid test document");
        let signed = SignedReference {
            uri: CompactString::default(),
            anchor: None,
            nodes: None,
            nodes_by_id: None,
            complete_namespaces: Box::default(),
            edits: crate::dom::EditObserver::default(),
        };

        assert!(!is_suspicious_wrapping(&doc, &signed));
    }

    #[test]
    fn coverage_indexes_preserve_fresh_and_mutated_document_order() {
        for reordered in [false, true] {
            let mut doc = Document::parse(StringEventReader::from_str(
                "<root><first/><second/></root>",
            ))
            .unwrap();
            let root = doc.document_element_handle().unwrap().as_node();
            let children: Vec<_> = NodeRef::new(&doc, root)
                .child_elements()
                .map(|child| child.as_node().handle())
                .collect();
            if reordered {
                doc.edit(children[0]).unwrap().detach().unwrap();
                doc.edit(root).unwrap().append_child(children[0]).unwrap();
            }
            let selection = NodeSelection::Subtree {
                anchor: root,
                include_comments: true,
                excluded: None,
            };
            let coverage = super::caller_visible_selection(
                &doc,
                &doc,
                &selection,
                &CanonicalizationEngine::builder().build(),
                &Meter::new(TransformBudget::unlimited()),
            )
            .unwrap();
            assert_eq!(coverage.nodes_by_id.is_some(), reordered);
            let expected = if reordered {
                vec![root, children[1], children[0]]
            } else {
                vec![root, children[0], children[1]]
            };
            let reference = SignedReference {
                uri: CompactString::default(),
                anchor: Some(root),
                nodes: Some(coverage.nodes),
                nodes_by_id: coverage.nodes_by_id,
                complete_namespaces: coverage.complete_namespaces,
                edits: crate::dom::EditObserver::default(),
            };
            assert_eq!(reference.nodes(), Some(expected.as_slice()));
            for handle in expected {
                assert!(reference.covers(handle));
                assert!(reference.authenticates_namespace_context(handle));
            }
            let foreign = Document::new().unwrap().root_handle().as_node();
            assert!(!reference.covers(foreign));
            assert!(!reference.authenticates_namespace_context(foreign));
        }
    }

    #[test]
    fn direct_subtree_coverage_matches_namespace_expanded_selection() {
        for reordered in [false, true] {
            let mut doc = Document::parse(
                StringEventReader::from_str(
                    "<outer xmlns:p='urn:p' xmlns:keep='urn:kept' xml:base='http://example.test/base/'><target xml:base='relative/' a='v'>t<![CDATA[c]]><!--comment--><?pi data?><p:child p:a='v' xml:base='inside/'/><p:scoped xmlns:q='urn:q'><q:leaf/></p:scoped><p:after/><keep:shadow xmlns:p='urn:p2'/><plain/><drop><uncovered/></drop><tail/></target></outer>",
                ),
            )
            .unwrap();
            let outer = doc.document_element_handle().unwrap().as_node();
            let find = |name| {
                NodeRef::new(&doc, outer)
                    .descendants()
                    .find(|node| node.local_name() == Some(name))
                    .unwrap()
                    .handle()
            };
            let target = find("target");
            let excluded = find("drop");
            let tail = find("tail");
            if reordered {
                doc.edit(tail).unwrap().detach().unwrap();
                doc.edit(target).unwrap().prepend_child(tail).unwrap();
            }
            for mode in [
                CanonicalizationMode::InclusiveXml10,
                CanonicalizationMode::InclusiveXml11,
                CanonicalizationMode::Exclusive,
            ] {
                for include_comments in [false, true] {
                    for comments in [false, true] {
                        let engine = CanonicalizationEngine::builder()
                            .mode(mode)
                            .comments(comments)
                            .inclusive_prefixes(["keep"])
                            .build();
                        for anchor in [doc.root_handle().as_node(), outer, target] {
                            for excluded in [None, Some(excluded), Some(anchor)] {
                                let mut set = BTreeSet::new();
                                super::admitted_subtree_into_set(
                                    NodeRef::new(&doc, anchor),
                                    include_comments,
                                    &mut set,
                                    excluded,
                                    &Meter::new(TransformBudget::unlimited()),
                                )
                                .unwrap();
                                let expected = super::caller_visible_nodes(
                                    &doc,
                                    &set,
                                    &engine,
                                    &Meter::new(TransformBudget::unlimited()),
                                )
                                .unwrap();
                                let actual = super::caller_visible_subtree(
                                    NodeRef::new(&doc, anchor),
                                    include_comments,
                                    excluded,
                                    &engine,
                                    &Meter::new(TransformBudget::unlimited()),
                                )
                                .unwrap();
                                assert_eq!(actual, expected);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn coverage_recorded_by_the_canonicalization_walk_matches_the_separate_walk() {
        let doc = Document::parse(StringEventReader::from_str(
            "<?before data?><!--before--><outer xmlns:p='urn:p' xmlns:keep='urn:kept' xml:base='http://example.test/base/'><target xml:base='relative/' a='v'>t<![CDATA[c]]><!--comment--><?pi data?><p:child p:a='v' xml:base='inside/'/><p:scoped xmlns:q='urn:q'><q:leaf/></p:scoped><keep:shadow xmlns:p='urn:p2'/><drop><uncovered/></drop><tail/></target></outer><!--after--><?after?>",
        ))
        .unwrap();
        let outer = doc.document_element_handle().unwrap().as_node();
        let find = |name| {
            NodeRef::new(&doc, outer)
                .descendants()
                .find(|node| node.local_name() == Some(name))
                .unwrap()
                .handle()
        };
        let (target, drop, leaf) = (find("target"), find("drop"), find("leaf"));
        let before = NodeRef::new(&doc, doc.root_handle().as_node())
            .first_child()
            .unwrap()
            .handle();
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            for include_comments in [false, true] {
                for comments in [false, true] {
                    let engine = CanonicalizationEngine::builder()
                        .mode(mode)
                        .comments(comments)
                        .inclusive_prefixes(["keep"])
                        .build();
                    for anchor in [doc.root_handle().as_node(), outer, target, leaf, before] {
                        for excluded in [None, Some(drop), Some(anchor)] {
                            let selection = NodeSelection::Subtree {
                                anchor,
                                include_comments,
                                excluded: excluded.filter(|&excluded| {
                                    excluded == anchor || anchor != leaf && anchor != before
                                }),
                            };
                            let separate = Meter::new(TransformBudget::new(1_000_000));
                            let expected_coverage = super::caller_visible_selection(
                                &doc, &doc, &selection, &engine, &separate,
                            )
                            .unwrap();
                            let expected_octets = super::canonicalize_selection(
                                &doc, &doc, &selection, &engine, &separate,
                            )
                            .unwrap();
                            let merged = Meter::new(TransformBudget::new(1_000_000));
                            let (octets, coverage) = super::canonicalize_covered(
                                &doc, &doc, &selection, &engine, &merged,
                            )
                            .unwrap();
                            assert_eq!(coverage, expected_coverage);
                            assert_eq!(octets, expected_octets);
                            assert_eq!(merged.remaining(), separate.remaining());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn coverage_recorded_by_the_canonicalization_walk_reports_its_own_budget_error() {
        let doc =
            Document::parse(StringEventReader::from_str("<root><a/><b/><c/></root>")).unwrap();
        let selection = NodeSelection::Subtree {
            anchor: doc.document_element_handle().unwrap().as_node(),
            include_comments: false,
            excluded: None,
        };
        let engine = CanonicalizationEngine::builder().build();
        for allowance in 0..16 {
            let error = super::canonicalize_covered(
                &doc,
                &doc,
                &selection,
                &engine,
                &Meter::new(TransformBudget::new(allowance)),
            )
            .unwrap_err();
            assert_eq!(
                error.context(),
                Some("signature transform budget exhausted")
            );
            assert!(
                Error::source(&error).is_none(),
                "preserve the original budget error, not a canonicalizer wrapper at allowance {allowance}"
            );
        }
    }

    #[test]
    fn wrapping_check_is_never_suspicious_for_a_detached_anchor_element() {
        // A node freshly created with `create_element` has no parent until it is attached
        // somewhere in the tree, so `doc.cursor_parent(anchor)` is `None` — a shape that never arises for
        // an anchor produced by same-document reference resolution, which only returns nodes
        // already present in the document. Exercise the defensive branch directly.
        let mut doc =
            Document::parse(StringEventReader::from_str("<root/>")).expect("valid test document");
        let detached = doc.create_element_handle("orphan").expect("node capacity");
        let signed = SignedReference {
            uri: "#orphan".into(),
            anchor: Some(detached),
            nodes: None,
            nodes_by_id: None,
            complete_namespaces: Box::default(),
            edits: crate::dom::EditObserver::default(),
        };

        assert!(!is_suspicious_wrapping(&doc, &signed));
    }

    #[test]
    fn wrapping_check_discriminates_node_kind_and_each_sibling_condition() {
        let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:a="urn:a" xmlns:b="urn:b"><a:item>signed</a:item><a:item>shadow</a:item><b:item>other-ns</b:item><a:other>other-local</a:other></root>"#))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = crate::dom::NodeRef::new(&doc, root)
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        let signed = SignedReference {
            uri: "#signed".into(),
            anchor: Some(children[0]),
            nodes: Some(vec![children[0]].into_boxed_slice()),
            nodes_by_id: None,
            complete_namespaces: Box::default(),
            edits: crate::dom::EditObserver::default(),
        };
        assert!(is_suspicious_wrapping(&doc, &signed));

        let all_same_name_covered = SignedReference {
            nodes: Some(vec![children[0], children[1]].into_boxed_slice()),
            nodes_by_id: None,
            ..signed
        };
        assert!(!is_suspicious_wrapping(&doc, &all_same_name_covered));

        let text = doc.cursor_children(children[0]).next().unwrap();
        let text_reference = SignedReference {
            uri: "#text".into(),
            anchor: Some(text),
            nodes: Some(vec![text].into_boxed_slice()),
            nodes_by_id: None,
            complete_namespaces: Box::default(),
            edits: crate::dom::EditObserver::default(),
        };
        assert!(!is_suspicious_wrapping(&doc, &text_reference));
    }

    struct RawNamespaceAxis<'a> {
        doc: &'a Document,
        target: usize,
        axis: Vec<usize>,
    }

    impl NodeStorage for RawNamespaceAxis<'_> {
        fn local_len(&self) -> usize {
            self.doc.storage_len()
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            self.doc.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.doc.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.doc.storage_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.doc.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.doc.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.doc.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.doc.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.doc.storage_next_namespace(c)
        }
        fn local_namespace_axis_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
            (c == self.target).then(|| SourceNodes::from_positions(&self.axis))
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.doc.storage_same_node(a, b)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.doc.storage_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.doc.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.doc.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.doc.storage_string_value(c)
        }
        fn local_interner(&self) -> &Interner {
            self.doc.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.doc.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.doc.storage_namespace_node_name(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.doc.storage_namespace_binding(c)
        }
    }

    #[test]
    fn admitted_namespaces_skips_inactive_declarations_in_storage_axis() {
        let doc = Document::parse_str_internal(
            "<outer xmlns='urn:outer'><inner xmlns='' xmlns:p='urn:p'/></outer>",
        )
        .expect("document parses");
        let inner_handle = doc
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("outer")
            .as_node()
            .child_elements()
            .next()
            .expect("inner")
            .as_node()
            .handle();
        let inner_pos = doc.storage_resolve(inner_handle).expect("inner position");
        let mut axis = Vec::new();
        let mut ns = doc.storage_first_namespace(inner_pos);
        while let Some(pos) = ns {
            axis.push(pos);
            ns = doc.storage_next_namespace(pos);
        }
        assert_eq!(axis.len(), 2);
        let view = RawNamespaceAxis {
            doc: &doc,
            target: inner_pos,
            axis,
        };
        let mut visited = Vec::new();
        super::admitted_namespaces(
            NodeRef::new(&view, inner_handle),
            &Meter::new(TransformBudget::unlimited()),
            |node| {
                visited.push(node.string_value().into_owned());
                Ok(())
            },
        )
        .expect("admitted namespaces");
        assert_eq!(visited, ["urn:p"]);

        let fallback_view = RawNamespaceAxis {
            doc: &doc,
            target: usize::MAX,
            axis: Vec::new(),
        };
        let mut fallback_visited = Vec::new();
        super::admitted_namespaces(
            NodeRef::new(&fallback_view, inner_handle),
            &Meter::new(TransformBudget::unlimited()),
            |node| {
                fallback_visited.push(node.string_value().into_owned());
                Ok(())
            },
        )
        .expect("fallback admitted namespaces");
        assert_eq!(
            fallback_visited,
            ["urn:p", "http://www.w3.org/XML/1998/namespace"],
        );
    }

    fn minimal_signature_xml(canon_method: &str) -> String {
        format!(
            concat!(
                "<ds:Signature xmlns:ds='http://www.w3.org/2000/09/xmldsig#'>",
                "<ds:SignedInfo>",
                "<ds:CanonicalizationMethod Algorithm='{canon}'/>",
                "<ds:SignatureMethod Algorithm='http://www.w3.org/2001/04/xmldsig-more#rsa-sha256'/>",
                "<ds:Reference URI=''>",
                "<ds:DigestMethod Algorithm='http://www.w3.org/2001/04/xmlenc#sha256'/>",
                "<ds:DigestValue>AAAA</ds:DigestValue>",
                "</ds:Reference>",
                "</ds:SignedInfo>",
                "<ds:SignatureValue>AAAA</ds:SignatureValue>",
                "</ds:Signature>",
            ),
            canon = canon_method,
        )
    }

    fn parse_unbounded_doc(xml: &str) -> Document {
        let options = crate::reader::ReaderOptions::default()
            .with_max_document_size(usize::MAX)
            .with_max_text_len(usize::MAX);
        let reader =
            crate::stream::adapters::StringEventReader::from_str_with_options(xml, &options);
        Document::parse(reader).expect("document parses")
    }

    fn first_descendant_at_depth(doc: &Document, depth: usize) -> NodeRef<'_, Document> {
        let mut node = doc.document_element().unwrap().as_node();
        for _ in 0..depth {
            node = node.child_elements().next().unwrap().as_node();
        }
        node
    }

    #[test]
    fn signed_info_octets_enforces_xml_base_mode_budget_and_scheme_stop() {
        // C14N 1.1 charges xml:base (len 1), ignores unnamespaced `base` and `xml:xyzzy`,
        // and propagates budget exhaustion on the xml:base charge.
        let xml_11 = format!(
            "<doc xml:base='a' base='bb' xml:xyzzy='ccc'>{}</doc>",
            minimal_signature_xml(C14N_1_1),
        );
        let doc_11 = parse_unbounded_doc(&xml_11);
        let sig_11 = model::parse_with_budget(first_descendant_at_depth(&doc_11, 1), None).unwrap();
        let expected_11 = super::signed_info_octets(&doc_11, &sig_11, None).unwrap();
        let exact_11 = Meter::new(TransformBudget::new(expected_11.len() as u64 + 1));
        assert_eq!(
            super::signed_info_octets(&doc_11, &sig_11, Some(&exact_11)).unwrap(),
            expected_11,
        );
        assert_eq!(exact_11.remaining(), Some(0));
        let zero_meter = Meter::new(TransformBudget::new(0));
        assert_eq!(
            super::signed_info_octets(&doc_11, &sig_11, Some(&zero_meter))
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );

        // C14N 1.0 does not charge ancestor xml:base.
        let xml_10 = format!(
            "<doc xml:base='a' base='bb' xml:xyzzy='ccc'>{}</doc>",
            minimal_signature_xml(C14N_1_0),
        );
        let doc_10 = parse_unbounded_doc(&xml_10);
        let sig_10 = model::parse_with_budget(first_descendant_at_depth(&doc_10, 1), None).unwrap();
        let expected_10 = super::signed_info_octets(&doc_10, &sig_10, None).unwrap();
        let exact_10 = Meter::new(TransformBudget::new(expected_10.len() as u64));
        assert_eq!(
            super::signed_info_octets(&doc_10, &sig_10, Some(&exact_10)).unwrap(),
            expected_10,
        );
        assert_eq!(exact_10.remaining(), Some(0));

        // Ancestor xml:base walk stops at the first ancestor whose URI has a scheme.
        let scheme_xml = format!(
            "<outer xml:base='http://outer.invalid/1234567890'><mid xml:base='http://mid.test/a/'><inner xml:base='rel/'>{}</inner></mid></outer>",
            minimal_signature_xml(C14N_1_1),
        );
        let scheme_doc = parse_unbounded_doc(&scheme_xml);
        let scheme_sig =
            model::parse_with_budget(first_descendant_at_depth(&scheme_doc, 3), None).unwrap();
        let scheme_out = super::signed_info_octets(&scheme_doc, &scheme_sig, None).unwrap();
        let scheme_meter = Meter::new(TransformBudget::new(scheme_out.len() as u64 + 4 + 18));
        assert_eq!(
            super::signed_info_octets(&scheme_doc, &scheme_sig, Some(&scheme_meter)).unwrap(),
            scheme_out,
        );
        assert_eq!(scheme_meter.remaining(), Some(0));
    }

    #[test]
    fn signed_info_octets_enforces_1mib_xml_base_context_cap() {
        // Ancestor xml:base context admits exactly 1 MiB (1 << 20) and rejects 1 MiB + 1.
        let mid_base = "a".repeat(524_286);
        let ok_outer = "b".repeat(524_288);
        let cap_ok_xml = format!(
            "<outer xml:base='{ok_outer}'><mid xml:base='{mid_base}'><inner xml:base='/x'>{}</inner></mid></outer>",
            minimal_signature_xml(C14N_1_1),
        );
        let cap_ok_doc = parse_unbounded_doc(&cap_ok_xml);
        let cap_ok_sig =
            model::parse_with_budget(first_descendant_at_depth(&cap_ok_doc, 3), None).unwrap();
        super::signed_info_octets(&cap_ok_doc, &cap_ok_sig, None).unwrap();

        let over_outer = "b".repeat(524_289);
        let cap_over_xml = format!(
            "<outer xml:base='{over_outer}'><mid xml:base='{mid_base}'><inner xml:base='/x'>{}</inner></mid></outer>",
            minimal_signature_xml(C14N_1_1),
        );
        let cap_over_doc = parse_unbounded_doc(&cap_over_xml);
        let cap_over_sig =
            model::parse_with_budget(first_descendant_at_depth(&cap_over_doc, 3), None).unwrap();
        let cap_err = super::signed_info_octets(&cap_over_doc, &cap_over_sig, None).unwrap_err();
        assert_eq!(cap_err.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            cap_err.context(),
            Some("SignedInfo xml:base context exceeds 1 MiB"),
        );
    }

    #[test]
    fn xpath_filter_charges_exact_descendant_expr_ancestor_namespace_and_node_budgets() {
        let doc = Document::parse_str_internal(
            "<doc xmlns:p='urn:p'><ds:Transform xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:XPath>true()<!--c--></ds:XPath></ds:Transform></doc>",
        )
        .unwrap();
        let root_elem = doc.document_element().unwrap();
        let tnode = root_elem
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let set: BTreeSet<NodeHandle> = core::iter::once(root_elem.as_node().handle()).collect();

        // Descendants: 2 nodes (Text "true()" len 6, Comment "c" len 1) -> 2 + 6 = 8
        // Expr: "true()".len().max(1) = 6
        // Ancestors of ds:XPath: ds:Transform, doc, Document -> 3
        // Namespaces in scope: xml (3+36), p (1+5), ds (2+34) -> 3 + 39 + 6 + 36 = 84 (exact verified below)
        // Node eval loop: 1 node + XPath eval steps
        let mut cache = XPathCache::new();
        let probe = Meter::new(TransformBudget::new(10_000));
        let kept = xpath_filter(&doc, &set, tnode, &probe, &mut cache).unwrap();
        assert_eq!(kept, set);
        let used = 10_000 - probe.remaining().unwrap();
        // Assert exact known charge (102 steps) so any +1/-1/0/2/min/negate mutation fails.
        assert_eq!(used, 102);

        let exact = Meter::new(TransformBudget::new(102));
        assert_eq!(
            xpath_filter(&doc, &set, tnode, &exact, &mut cache).unwrap(),
            set
        );
        assert_eq!(exact.remaining(), Some(0));

        // 1-byte expression distinguishes `.max(1)` from `.max(2)`.
        let one_doc = Document::parse_str_internal(
            "<ds:Transform xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:XPath>1</ds:XPath></ds:Transform>",
        )
        .unwrap();
        let one_tnode = one_doc.document_element().unwrap().as_node();
        let one_set: BTreeSet<NodeHandle> = core::iter::once(one_tnode.handle()).collect();
        let mut one_cache = XPathCache::new();
        let one_probe = Meter::new(TransformBudget::new(10_000));
        assert_eq!(
            xpath_filter(&one_doc, &one_set, one_tnode, &one_probe, &mut one_cache).unwrap(),
            one_set,
        );
        let one_used = 10_000 - one_probe.remaining().unwrap();
        assert_eq!(one_used, 83);
        let one_exact = Meter::new(TransformBudget::new(83));
        assert_eq!(
            xpath_filter(&one_doc, &one_set, one_tnode, &one_exact, &mut one_cache).unwrap(),
            one_set,
        );
        assert_eq!(one_exact.remaining(), Some(0));

        // Whitespace-only expression (trimmed len 0) still charges 1 before failing compilation,
        // distinguishing `.max(1)` from `.max(0)`.
        let empty_doc = Document::parse_str_internal(
            "<ds:Transform xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:XPath>   </ds:XPath></ds:Transform>",
        )
        .unwrap();
        let empty_tnode = empty_doc.document_element().unwrap().as_node();
        let empty_meter = Meter::new(TransformBudget::new(100));
        let mut empty_cache = XPathCache::new();
        xpath_filter(
            &empty_doc,
            &BTreeSet::new(),
            empty_tnode,
            &empty_meter,
            &mut empty_cache,
        )
        .unwrap_err();
        // Descendant text "   ": 1 (node) + 3 (text len) + 1 (expr.len().max(1)) = 5 charged -> 95 remaining.
        assert_eq!(empty_meter.remaining(), Some(95));
    }

    #[cfg(feature = "dsig-xslt")]
    #[test]
    fn state_source_xml_charges_exact_octet_length() {
        let doc = Document::parse_str_internal("<a/>").unwrap();
        let octets = State::octets(b"<a/>".to_vec());

        // state_source_xml charges exact octet length and propagates budget exhaustion.
        let short_meter = Meter::new(TransformBudget::new(3));
        assert_eq!(
            state_source_xml(&doc, &doc, &octets, &short_meter)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        let exact_src_meter = Meter::new(TransformBudget::new(4));
        assert_eq!(
            state_source_xml(&doc, &doc, &octets, &exact_src_meter).unwrap(),
            "<a/>",
        );
        assert_eq!(exact_src_meter.remaining(), Some(0));
    }

    #[cfg(feature = "dsig-xslt")]
    #[test]
    fn xslt_transform_enforces_exact_limits_and_selection() {
        let doc = Document::parse_str_internal("<a/>").unwrap();
        let octets = State::octets(b"<a/>".to_vec());

        // Stylesheet lookup requires both XSLT namespace and stylesheet|transform local name.
        for bad_transform in [
            "<Transform><stylesheet xmlns='urn:other' version='1.0'/></Transform>",
            "<Transform><xsl:other xmlns:xsl='http://www.w3.org/1999/XSL/Transform'/></Transform>",
        ] {
            let bad_doc = Document::parse_str_internal(bad_transform).unwrap();
            let bad_tnode = bad_doc.document_element().unwrap().as_node();
            let err = xslt_transform(
                &doc,
                bad_tnode,
                &octets,
                &Meter::new(TransformBudget::unlimited()),
            )
            .unwrap_err();
            assert_eq!(
                err.context(),
                Some("XSLT transform missing an xsl:stylesheet")
            );
        }

        // Exact compilation_work charge catches sheet_xml.len() +/- 1 mutations.
        let ok_doc = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><ok/></xsl:template></xsl:stylesheet></Transform>",
        )
        .unwrap();
        let ok_tnode = ok_doc.document_element().unwrap().as_node();
        let probe = Meter::new(TransformBudget::new(1_000_000));
        let expected_out = br#"<?xml version="1.0"?><ok></ok>"#;
        let out = xslt_transform(&doc, ok_tnode, &octets, &probe).unwrap();
        assert_eq!(out, expected_out);
        let used = 1_000_000 - probe.remaining().unwrap();
        assert_eq!(used, 23_222);
        let exact_xslt = Meter::new(TransformBudget::new(23_222));
        assert_eq!(
            xslt_transform(&doc, ok_tnode, &octets, &exact_xslt).unwrap(),
            expected_out,
        );
        assert_eq!(exact_xslt.remaining(), Some(0));

        // max_stylesheet_requests(0) rejects even a single xsl:include with ResourceLimit.
        let inc_doc = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:include href='ext.xsl'/></xsl:stylesheet></Transform>",
        )
        .unwrap();
        let inc_tnode = inc_doc.document_element().unwrap().as_node();
        let inc_err = xslt_transform(
            &doc,
            inc_tnode,
            &octets,
            &Meter::new(TransformBudget::unlimited()),
        )
        .unwrap_err();
        assert_eq!(inc_err.category(), crate::ErrorCategory::ResourceLimit);

        // max_stylesheet_tree_bytes caps compilation_work with `.min(...)` at 32 MiB.
        // An invalid first template makes the `.max(...)` mutant fail fast with a non-ResourceLimit error.
        let mut big_sheet = String::from(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='///'/>",
        );
        let pattern = "a|".repeat(4_999) + "a";
        for _ in 0..80 {
            big_sheet.push_str("<xsl:template match='");
            big_sheet.push_str(&pattern);
            big_sheet.push_str("'/>");
        }
        big_sheet.push_str("</xsl:stylesheet></Transform>");
        let big_doc = parse_unbounded_doc(&big_sheet);
        let big_tnode = big_doc.document_element().unwrap().as_node();
        let big_err = xslt_transform(
            &doc,
            big_tnode,
            &octets,
            &Meter::new(TransformBudget::unlimited()),
        )
        .unwrap_err();
        assert_eq!(big_err.category(), crate::ErrorCategory::ResourceLimit);

        // Runtime XSLT errors (e.g., xsl:message terminate='yes') propagate instead of panicking.
        let term_doc = Document::parse_str_internal(
            "<Transform><xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:template match='/'><xsl:message terminate='yes'>boom</xsl:message></xsl:template></xsl:stylesheet></Transform>",
        )
        .unwrap();
        let term_tnode = term_doc.document_element().unwrap().as_node();
        xslt_transform(
            &doc,
            term_tnode,
            &octets,
            &Meter::new(TransformBudget::unlimited()),
        )
        .unwrap_err();
    }

    #[cfg(feature = "dsig-xslt")]
    #[test]
    fn subtree_xml_and_serialization_chargers_enforce_exact_budgets() {
        // charge_serialized_node: 32 + (local_name(1) + ns(5) + text(3)) * 12 = 140.
        let attr_doc = Document::parse_str_internal("<e xmlns:p='urn:p' p:k='val'/>").unwrap();
        let attr_node = attr_doc
            .document_element()
            .unwrap()
            .as_node()
            .attribute_nodes()
            .next()
            .unwrap();
        let node_exact = Meter::new(TransformBudget::new(140));
        super::charge_serialized_node(attr_node, &node_exact).unwrap();
        assert_eq!(node_exact.remaining(), Some(0));
        let node_short = Meter::new(TransformBudget::new(139));
        assert_eq!(
            super::charge_serialized_node(attr_node, &node_short)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );

        // charge_serialized_namespace: 32 + prefix.len()*12 + uri.len()*12.
        let ns_31 = Meter::new(TransformBudget::new(31));
        assert_eq!(
            super::charge_serialized_namespace(Some("ab"), "urn:x", &ns_31)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        let ns_55 = Meter::new(TransformBudget::new(55));
        assert_eq!(
            super::charge_serialized_namespace(Some("ab"), "urn:x", &ns_55)
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        let ns_exact = Meter::new(TransformBudget::new(116));
        super::charge_serialized_namespace(Some("ab"), "urn:x", &ns_exact).unwrap();
        assert_eq!(ns_exact.remaining(), Some(0));
        let ns_none_exact = Meter::new(TransformBudget::new(92));
        super::charge_serialized_namespace(None, "urn:x", &ns_none_exact).unwrap();
        assert_eq!(ns_none_exact.remaining(), Some(0));

        // subtree_xml charges node, attributes, namespaces, descendants, ancestor hops, and ancestor namespaces.
        let sub_doc = Document::parse_str_internal(
            "<root xmlns:a='urn:a'><child xmlns:b='urn:b' k='v'>t</child></root>",
        )
        .unwrap();
        let child = sub_doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        // child(32+5*12=92) + k='v'(32+1*12+1*12=56) + xmlns:b='urn:b'(32+1*12+5*12=104)
        // + 't'(32+1*12=44) + ancestor root(1) + xmlns:a='urn:a'(104) + ancestor doc(1) = 402.
        let exact_sub = 402u64;
        for budget in [0, 91, 92, 147, 148, 251, 252, 295, 296, 297, 400, 401] {
            let meter = Meter::new(TransformBudget::new(budget));
            assert_eq!(
                super::subtree_xml(child, &meter).unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit,
                "budget {budget} must exhaust before subtree_xml completes",
            );
        }
        let sub_ok = Meter::new(TransformBudget::new(exact_sub));
        let serialized = super::subtree_xml(child, &sub_ok).unwrap();
        assert!(serialized.contains("<child"));
        assert_eq!(sub_ok.remaining(), Some(0));
    }
}
