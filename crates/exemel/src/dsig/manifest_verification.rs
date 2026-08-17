use crate::dom::{Navigator, NavigatorExt, NodeHandle};
use alloc::vec;
use core::iter;
use core::slice;

use crate::{Error, NodeKind, Position, Result};
use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;

use crate::dsig::model::{
    MetadataBudget, check_reference_count, err, is_dsig, parse_reference_with_budget,
};
use crate::dsig::transform_budget::Meter;
use crate::dsig::verify::{SignedReference, Verification, check_references};
use crate::dsig::{SignatureStep, VerificationOptions};

/// The result of the check of one `ds:Reference` in a `ds:Manifest`.
///
/// A `ds:Manifest` is a list of references that a signature can cover as one element.
/// [`Verification::verify_manifest`] checks the list and returns one `ManifestReference` for each
/// reference.
/// The library does not fetch external URIs, so an external reference is unresolved.
///
/// # Examples
///
/// The second reference in this manifest points to a web address.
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
/// let xml = concat!(
///     "<doc><item Id='a'>x</item><ds:Manifest Id='m' ",
///     "xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:Reference URI='#a'>",
///     "<ds:DigestMethod Algorithm='http://www.w3.org/2000/09/xmldsig#sha1'/>",
///     "<ds:DigestValue>C+DguTflT5IUDvI3RzcIROh8n3Q=</ds:DigestValue></ds:Reference>",
///     "<ds:Reference URI='https://example.com/data.xml'>",
///     "<ds:DigestMethod Algorithm='http://www.w3.org/2000/09/xmldsig#sha1'/>",
///     "<ds:DigestValue>C+DguTflT5IUDvI3RzcIROh8n3Q=</ds:DigestValue></ds:Reference>",
///     "</ds:Manifest></doc>",
/// );
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#m", DigestMethod::from_uri(SHA1))]);
/// let mut crypto = Crypto::default();
/// crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
/// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
/// let manifest = doc.document_element().ok_or("no root")?.as_node().child_elements().nth(1);
/// let manifest = manifest.ok_or("no manifest")?.as_node();
/// let checked = crypto.drive(verdict.verify_manifest(manifest)?)?;
/// let [local, remote] = checked.references() else { return Err("two references".into()) };
/// assert!(local.resolved() && local.digest_matched() && local.covered().is_some());
/// assert_eq!(remote.uri(), "https://example.com/data.xml");
/// assert!(!remote.resolved() && !remote.digest_matched() && remote.covered().is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestReference {
    uri: String,
    digest_matched: bool,
    signed: Option<SignedReference>,
}

impl ManifestReference {
    /// Returns the `URI` attribute of the reference, with no changes.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Returns `true` if the computed digest of the reference matched its `DigestValue`.
    ///
    /// The value is also `false` for a reference that did not resolve.
    /// Use [`resolved`](ManifestReference::resolved) to tell an unresolved reference from a digest that
    /// did not match.
    #[must_use]
    pub const fn digest_matched(&self) -> bool {
        self.digest_matched
    }

    /// Returns `true` if the reference resolved to content in the document.
    ///
    /// The library never fetches external URIs.
    /// It reports them as unresolved, not as failed.
    /// Your application decides where to get external resources.
    #[must_use]
    pub const fn resolved(&self) -> bool {
        self.signed.is_some()
    }

    /// Returns the content that the reference covers, if it resolved and its digest matched.
    #[must_use]
    pub fn covered(&self) -> Option<&SignedReference> {
        self.signed.as_ref().filter(|_| self.digest_matched)
    }
}

/// The results of the checks of all `ds:Reference` elements in one `ds:Manifest`.
///
/// A signature that covers a manifest authenticates only the text of the manifest.
/// It does not show that the content that the manifest references is unchanged.
/// [`Verification::verify_manifest`] makes that second check and returns this type.
/// The type gives no combined verdict, because your application selects which references must match.
///
/// # Examples
///
/// The signature covers only the manifest, so a change to the item keeps the signature valid.
/// The manifest check finds the change.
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
/// let xml = concat!(
///     "<doc><item Id='a'>x</item><ds:Manifest Id='m' ",
///     "xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:Reference URI='#a'>",
///     "<ds:DigestMethod Algorithm='http://www.w3.org/2000/09/xmldsig#sha1'/>",
///     "<ds:DigestValue>C+DguTflT5IUDvI3RzcIROh8n3Q=</ds:DigestValue>",
///     "</ds:Reference></ds:Manifest></doc>",
/// );
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
/// let method = SignatureMethod::from_uri(HMAC_SHA1);
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
///     .with_references(vec![SignReference::new("#m", DigestMethod::from_uri(SHA1))]);
/// let mut crypto = Crypto::default();
/// crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
/// let changed = doc.to_xml_string()?.replace(">x</item>", ">y</item>");
/// let doc = Document::parse(StringEventReader::from_str(&changed))?;
/// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
/// assert!(verdict.is_valid());
/// let manifest = doc.document_element().ok_or("no root")?.as_node().child_elements().nth(1);
/// let manifest = manifest.ok_or("no manifest")?.as_node();
/// let checked = crypto.drive(verdict.verify_manifest(manifest)?)?;
/// assert_eq!(checked.manifest(), manifest.handle());
/// assert!(!checked.all_matched());
/// assert!(checked.iter().all(|reference| !reference.digest_matched()));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestVerification {
    manifest: NodeHandle,
    references: Vec<ManifestReference>,
}

impl AsRef<[ManifestReference]> for ManifestVerification {
    fn as_ref(&self) -> &[ManifestReference] {
        self.references()
    }
}

impl<'a> IntoIterator for &'a ManifestVerification {
    type Item = &'a ManifestReference;
    type IntoIter = slice::Iter<'a, ManifestReference>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for ManifestVerification {
    type Item = ManifestReference;
    type IntoIter = vec::IntoIter<ManifestReference>;

    fn into_iter(self) -> Self::IntoIter {
        self.references.into_iter()
    }
}

impl ManifestVerification {
    /// Returns the handle of the `ds:Manifest` element that was checked.
    #[must_use]
    pub const fn manifest(&self) -> NodeHandle {
        self.manifest
    }

    /// Returns the result for each reference, in document order.
    ///
    /// The type gives no combined verdict.
    /// Section 5.1 of the XML Signature specification lets the application select which references must
    /// match.
    /// [`all_matched`](ManifestVerification::all_matched) supports the usual case.
    /// That rule is a policy choice, not a requirement of the specification.
    #[must_use]
    pub fn references(&self) -> &[ManifestReference] {
        &self.references
    }

    /// Returns an iterator over the result for each reference, in document order.
    pub fn iter(&self) -> slice::Iter<'_, ManifestReference> {
        self.references.iter()
    }

    /// Returns `true` if there is at least one reference and every reference resolved and matched.
    ///
    /// This rule is the strictest policy that an application can select.
    #[must_use]
    pub fn all_matched(&self) -> bool {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "ManifestVerification has private fields and is only built via authenticated_manifest_references, which rejects empty manifests before constructing it")]
        !self.references.is_empty()
            && self.references.iter().all(|r| {
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "ManifestReference has private fields and is built only by copying CheckedReference; both checking engines construct signed=None only with digest_matched=false, so digest_matched implies resolved")]
                r.resolved() && r.digest_matched()
            })
    }
}

impl Verification {
    /// Checks the `ds:Reference` elements in the `ds:Manifest` element `manifest`.
    ///
    /// This check is a second step after core validation, not a part of it.
    /// Section 5.1 of the XML Signature specification defines it.
    /// A signature that covers a manifest authenticates only the text of the manifest.
    /// It does not show that the referenced content still matches.
    /// The [XML signature documentation](crate::dsig) explains the two steps.
    ///
    /// `manifest` must come from the navigator that you used for the original verification.
    /// A handle from a different store does not identify signed nodes.
    /// The method sends one digest request for each reference that resolves.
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
    /// let xml = concat!(
    ///     "<doc><item Id='a'>x</item><ds:Manifest Id='m' ",
    ///     "xmlns:ds='http://www.w3.org/2000/09/xmldsig#'><ds:Reference URI='#a'>",
    ///     "<ds:DigestMethod Algorithm='http://www.w3.org/2000/09/xmldsig#sha1'/>",
    ///     "<ds:DigestValue>C+DguTflT5IUDvI3RzcIROh8n3Q=</ds:DigestValue>",
    ///     "</ds:Reference></ds:Manifest></doc>",
    /// );
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element_handle().map(ElementHandle::as_node).ok_or("no root")?;
    /// let method = SignatureMethod::from_uri(HMAC_SHA1);
    /// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, method)
    ///     .with_references(vec![SignReference::new("#m", DigestMethod::from_uri(SHA1))]);
    /// let mut crypto = Crypto::default();
    /// crypto.drive(dsig::sign_and_insert(&mut doc, root, options)?)?;
    /// let verdict = crypto.drive(dsig::verify_first(&doc)?)?;
    /// let manifest = doc.document_element().ok_or("no root")?.as_node().child_elements().nth(1);
    /// let manifest = manifest.ok_or("no manifest")?.as_node();
    /// let checked = crypto.drive(verdict.verify_manifest(manifest)?)?;
    /// assert!(checked.all_matched());
    /// assert_eq!(checked.references()[0].uri(), "#a");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - This verification is not valid.
    /// - `manifest` is not a `ds:Manifest` element, or the signature does not cover it.
    /// - The signature does not fully authenticate the content of the manifest or its namespace context.
    /// - A `ds:Reference` in the manifest is malformed.
    /// - Your code reports a cryptographic failure.
    ///
    /// The digests in an element that is not signed come from the attacker.
    /// A check of them gives a result with no authentication.
    /// For this reason, the method refuses a manifest that the signature covers only in part.
    /// That rule includes transform namespace contexts that canonicalization did not authenticate.
    pub fn verify_manifest<'a>(
        &self,
        manifest: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
    ) -> Result<SignatureStep<'a, ManifestVerification>> {
        self.verify_manifest_with_options(manifest, &VerificationOptions::default())
    }

    /// Checks a manifest like [`verify_manifest`](Verification::verify_manifest), with the limits in `options`.
    ///
    /// The references of the manifest share one [`TransformBudget`](crate::dsig::TransformBudget).
    /// The [`verify_with_options`](crate::dsig::verify_with_options) example shows a budget that runs
    /// out.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`verify_manifest`](Verification::verify_manifest), and an error if the
    /// transforms of the manifest go over the transform budget in `options`.
    pub fn verify_manifest_with_options<'a>(
        &self,
        manifest: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
        options: &VerificationOptions,
    ) -> Result<SignatureStep<'a, ManifestVerification>> {
        let doc = manifest.document();
        let meter = Meter::configured(*options, None);
        let parsed_references = self.authenticated_manifest_references(manifest, &meter)?;
        with_signature(doc, self.signature(), |signature| {
            check_references(signature, parsed_references, meter, move |checked| {
                Ok(SignatureStep::Complete(manifest_result(
                    manifest.handle(),
                    checked,
                )))
            })
        })
    }

    /// Checks a manifest like [`Self::verify_manifest`], with incremental reference digests.
    ///
    /// The same coverage rules as [`Self::verify_manifest`] apply.
    /// Supported reference chains use the incremental requests that
    /// [`verify_incremental`](crate::dsig::verify_incremental) describes.
    /// Other chains request complete digests.
    /// The operation borrows the source and `memory` while it waits for an answer.
    /// Release your digest contexts on completion, failure, or cancellation.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::verify_manifest`].
    /// An error can also occur after a digest context starts.
    pub fn verify_manifest_incremental<'a>(
        &self,
        manifest: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<SignatureStep<'a, ManifestVerification>> {
        self.verify_manifest_incremental_with_options(
            manifest,
            &VerificationOptions::default(),
            memory,
        )
    }

    /// Checks a manifest like [`Self::verify_manifest_incremental`], with the limits in `options`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::verify_manifest_with_options`].
    /// An error can also occur after a digest context starts.
    pub fn verify_manifest_incremental_with_options<'a>(
        &self,
        manifest: crate::dom::NodeRef<'a, impl Navigator + ?Sized>,
        options: &VerificationOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<SignatureStep<'a, ManifestVerification>> {
        let doc = manifest.document();
        let options = *options;
        let output_chunk_size = options.output_chunk_size();
        let meter = Meter::configured(options, None);
        let references = self.authenticated_manifest_references(manifest, &meter)?;
        with_signature(doc, self.signature(), |signature| {
            super::navigator_crypto::start(move |exchange| async move {
                let exchange = exchange.with_output_chunk_size(output_chunk_size);
                let checked = super::verify::check_references_incremental(
                    signature,
                    references,
                    meter,
                    &super::model::IdIndex::new(),
                    &mut 0,
                    memory,
                    &exchange,
                )
                .await?;
                Ok(manifest_result(manifest.handle(), checked))
            })
        })
    }

    fn authenticated_manifest_references(
        &self,
        manifest: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
        meter: &Meter,
    ) -> Result<Vec<super::model::Reference>> {
        if !self.is_valid() {
            return Err(err(
                "cannot verify a Manifest through a signature that did not verify",
            ));
        }
        if !is_dsig(manifest, "Manifest") {
            return Err(err("node is not a ds:Manifest element"));
        }
        meter.charge(self.references().len() as u64)?;
        if !self.covers(manifest.handle()) {
            return Err(err("the Manifest is not covered by this signature"));
        }
        for node in iter::once(manifest).chain(manifest.descendants()) {
            meter.charge(1)?;
            match node.kind() {
                NodeKind::Element => {
                    meter.charge((self.references().len() as u64).saturating_mul(2))?;
                    if (
                        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "valid coverage records add complete_namespaces only after adding the same element to nodes; namespace authentication therefore implies node coverage, with the same unchanged-edit guard")]
                        !self.covers(node.handle())
                            || !self.authenticates_namespace_context(node.handle())
                    ) || node
                        .as_element()
                        .into_iter()
                        .flat_map(|element| {
                            element.attributes().map(crate::dom::AttributeRef::as_node)
                        })
                        .try_fold(false, |uncovered, attribute| {
                            meter.charge(self.references().len() as u64)?;
                            Ok::<_, crate::Error>(uncovered || !self.covers(attribute.handle()))
                        })?
                    {
                        return Err(err(
                            "the Manifest content or namespace context is not fully authenticated",
                        ));
                    }
                }
                NodeKind::Text | NodeKind::CData => {
                    meter.charge(self.references().len() as u64)?;
                    if !self.covers(node.handle()) {
                        return Err(err(
                            "the Manifest content or namespace context is not fully authenticated",
                        ));
                    }
                }
                _ => {}
            }
        }

        let mut budget = MetadataBudget::new(Some(meter));
        let mut references = Vec::new();
        for child in manifest.child_elements() {
            if !is_dsig(child.as_node(), "Reference") {
                return Err(Error::unsupported_feature(Position::START)
                    .with_context("Manifest may contain only ds:Reference elements"));
            }
            check_reference_count(references.len())?;
            meter.charge(1)?;
            references.push(parse_reference_with_budget(child.as_node(), &mut budget)?);
        }
        if references.is_empty() {
            return Err(err("Manifest has no Reference"));
        }
        Ok(references)
    }
}

fn with_signature<'a, N: Navigator + ?Sized, T>(
    doc: &'a N,
    signature: NodeHandle,
    action: impl FnOnce(crate::dom::NodeRef<'a, N>) -> Result<T>,
) -> Result<T> {
    doc.node(signature)
        .map_err(crate::Error::from)
        .and_then(action)
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod admission_tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn manifest_signature_admission_preserves_foreign_handle_errors_before_crypto_start() {
        let source = crate::dom::Document::parse_str_internal("<Signature/>").expect("source");
        let other = crate::dom::Document::parse_str_internal("<Signature/>").expect("other source");
        let signature = source
            .document_element_handle()
            .expect("signature")
            .as_node();
        let entered = Cell::new(false);
        let error = with_signature(&other, signature, |_| {
            entered.set(true);
            Ok(())
        })
        .expect_err("signature handle is not admitted by the current navigator");
        assert_eq!(
            error,
            crate::Error::from(crate::dom::NodeAccessError::InvalidHandle)
        );
        assert!(
            !entered.get(),
            "no reference or crypto request may start before signature admission"
        );
        let name =
            with_signature(&source, signature, |node| Ok(node.local_name())).expect("same source");
        assert_eq!(name, Some("Signature"));
    }

    fn dummy_verify(doc: &crate::dom::Document) -> Verification {
        let mut step = crate::dsig::verify_first(doc).expect("verify_first");
        loop {
            match step {
                crate::dsig::SignatureStep::Complete(v) => return v,
                crate::dsig::SignatureStep::Crypto(req) => {
                    step = match req {
                        crate::dsig::CryptoRequest::Digest(r) => {
                            r.provide(alloc::vec![1u8]).expect("digest provide")
                        }
                        crate::dsig::CryptoRequest::Verify(r) => {
                            r.provide(true).expect("verify provide")
                        }
                        _ => unreachable!("unexpected crypto request in verify_first"),
                    };
                }
            }
        }
    }

    #[test]
    fn authenticated_manifest_references_charges_exact_budget_at_every_step() {
        let xml = concat!(
            r##"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"##,
            r##"<item Id="x">ok</item>"##,
            r##"<ds:Manifest Id="m">"##,
            r##"<ds:Reference URI="#x">"##,
            r##"<ds:DigestMethod Algorithm="urn:d"/>"##,
            r##"<ds:DigestValue>AQ==</ds:DigestValue>"##,
            r##"</ds:Reference>"##,
            r##"</ds:Manifest>"##,
            r##"<ds:Signature>"##,
            r##"<ds:SignedInfo>"##,
            r##"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"##,
            r##"<ds:SignatureMethod Algorithm="urn:s"/>"##,
            r##"<ds:Reference URI="#m">"##,
            r##"<ds:DigestMethod Algorithm="urn:d"/>"##,
            r##"<ds:DigestValue>AQ==</ds:DigestValue>"##,
            r##"</ds:Reference>"##,
            r##"</ds:SignedInfo>"##,
            r##"<ds:SignatureValue>Ag==</ds:SignatureValue>"##,
            r##"</ds:Signature>"##,
            r##"</doc>"##,
        );
        let doc = crate::dom::Document::parse_str_internal(xml).expect("valid xml");
        let verification = dummy_verify(&doc);
        assert!(verification.is_valid());
        let manifest = doc
            .document_element()
            .expect("doc")
            .as_node()
            .child_elements()
            .find(|el| el.local_name() == "Manifest")
            .expect("manifest")
            .as_node();

        // Measure exact total work charged with a large budget, then verify every smaller
        // budget fails with ResourceLimit (killing every `?` and charge-formula mutant).
        let probe = Meter::new(crate::dsig::TransformBudget::new(10_000));
        let refs = verification
            .authenticated_manifest_references(manifest, &probe)
            .expect("large budget must succeed");
        assert_eq!(refs.len(), 1);
        let exact = 10_000 - probe.remaining().expect("finite budget");
        assert_eq!(exact, 30);

        for budget in 0..exact {
            let meter = Meter::new(crate::dsig::TransformBudget::new(budget));
            let error = verification
                .authenticated_manifest_references(manifest, &meter)
                .err()
                .expect("budget below exact charge must fail");
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        }

        let exact_meter = Meter::new(crate::dsig::TransformBudget::new(exact));
        let refs = verification
            .authenticated_manifest_references(manifest, &exact_meter)
            .expect("exact budget must succeed");
        assert_eq!(refs.len(), 1);
        assert_eq!(exact_meter.remaining(), Some(0));
    }

    #[test]
    fn authenticated_manifest_references_rejects_uncovered_first_attribute_before_covered_attribute()
     {
        let xml = concat!(
            r##"<doc xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"##,
            r##"<item Id="x">ok</item>"##,
            r##"<ds:Manifest Id="m">"##,
            r##"<ds:Reference a="1" URI="#x">"##,
            r##"<ds:DigestMethod Algorithm="urn:d"/>"##,
            r##"<ds:DigestValue>AQ==</ds:DigestValue>"##,
            r##"</ds:Reference>"##,
            r##"</ds:Manifest>"##,
            r##"<ds:Signature>"##,
            r##"<ds:SignedInfo>"##,
            r##"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315"/>"##,
            r##"<ds:SignatureMethod Algorithm="urn:s"/>"##,
            r##"<ds:Reference URI="#m">"##,
            r##"<ds:Transforms>"##,
            r##"<ds:Transform Algorithm="http://www.w3.org/TR/1999/REC-xpath-19991116">"##,
            r##"<ds:XPath>not(name() = "a")</ds:XPath>"##,
            r##"</ds:Transform>"##,
            r##"</ds:Transforms>"##,
            r##"<ds:DigestMethod Algorithm="urn:d"/>"##,
            r##"<ds:DigestValue>AQ==</ds:DigestValue>"##,
            r##"</ds:Reference>"##,
            r##"</ds:SignedInfo>"##,
            r##"<ds:SignatureValue>Ag==</ds:SignatureValue>"##,
            r##"</ds:Signature>"##,
            r##"</doc>"##,
        );
        let doc = crate::dom::Document::parse_str_internal(xml).expect("valid xml");
        let verification = dummy_verify(&doc);
        assert!(verification.is_valid());
        let manifest = doc
            .document_element()
            .expect("doc")
            .as_node()
            .child_elements()
            .find(|el| el.local_name() == "Manifest")
            .expect("manifest");
        let reference = manifest
            .as_node()
            .child_elements()
            .next()
            .expect("Reference");
        let attrs: alloc::vec::Vec<_> = reference.attributes().collect();
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].local_name(), "a");
        assert!(!verification.covers(attrs[0].as_node().handle()));
        assert_eq!(attrs[1].local_name(), "URI");
        assert!(verification.covers(attrs[1].as_node().handle()));

        let error = verification
            .authenticated_manifest_references(
                manifest.as_node(),
                &Meter::new(crate::dsig::TransformBudget::unlimited()),
            )
            .err()
            .expect("uncovered first attribute must still fail when later attributes are covered");
        assert_eq!(
            error.context(),
            Some("the Manifest content or namespace context is not fully authenticated")
        );
    }
}

fn manifest_result(
    manifest: NodeHandle,
    checked: Vec<super::verify::CheckedReference>,
) -> ManifestVerification {
    ManifestVerification {
        manifest,
        references: checked
            .into_iter()
            .map(|reference| ManifestReference {
                uri: reference.uri.into(),
                digest_matched: reference.digest_matched,
                signed: reference.signed,
            })
            .collect(),
    }
}
