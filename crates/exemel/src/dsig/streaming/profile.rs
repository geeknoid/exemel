use crate::dom::NodeSource;
use core::iter;

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use crate::c14n::CanonicalizationEngine;
use crate::dom::Navigator;
use crate::dsig::model::{self, err};
use crate::dsig::verify::c14n_options;
use crate::dsig::{DSIG_NS, SigningOptions};
use crate::{NodeKind, Result};
use alloc::vec;

/// References per signature (SECURITY.md documents it). Real signatures carry a few; each
/// reference holds its own digest stream, so this bounds per-session state.
pub(super) const MAX_REFERENCES: usize = 64;
/// Each separate metadata allowance (strings, canonical `SignedInfo`, signature bytes, returned
/// digests), as SECURITY.md documents. Real metadata is a few KiB.
pub(super) const MAX_METADATA: usize = 1024 * 1024;
/// Open payload elements (SECURITY.md documents it). It equals the depth limit of
/// `ReaderOptions::hardened`, which suits untrusted signed payloads.
pub(super) const MAX_DEPTH: usize = 256;
/// Distinct IDs and interned names per session (SECURITY.md documents it). It bounds the
/// ID table that duplicate-ID checks retain until the payload ends.
pub(super) const MAX_IDS: usize = 65_536;
/// Open-element context and ID string bytes (SECURITY.md documents it). It is larger than the
/// metadata allowance because payload depth and IDs, not the signature, drive this state.
pub(super) const MAX_CONTEXT: usize = 4 * 1024 * 1024;
/// Aggregate canonical output work (SECURITY.md documents it). High enough for multi-GiB payloads
/// with several references, while still ending a session that loops on output.
pub(super) const MAX_WORK: u64 = 64 * 1024 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct Reference {
    pub(super) uri: String,
    pub(super) algorithm: String,
    pub(super) canonicalization: CanonicalizationEngine,
    pub(super) expected: Vec<u8>,
}

pub(super) fn reference(
    uri: &str,
    algorithm: &str,
    canonicalization: &CanonicalizationEngine,
    expected: Vec<u8>,
) -> Result<Reference> {
    if algorithm.is_empty() {
        return Err(err("streaming reference requires a digest algorithm"));
    }
    if !uri.is_empty()
        && !uri.strip_prefix('#').is_some_and(|id| {
            !id.is_empty()
                && !id.contains(
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "contains tests character membership; permutation does not change the forbidden set")]
                    ['(', ')', '%', '#', ' ', '\t', '\r', '\n'],
                )
        })
    {
        return Err(crate::Error::unsupported_feature(crate::Position::START)
            .with_context("streaming signatures require an empty URI or a bare #id reference"));
    }
    if uri
        .len()
        .saturating_add(algorithm.len())
        .saturating_add(expected.len())
        > MAX_METADATA
    {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature reference metadata limit exceeded"));
    }
    let canonicalization = CanonicalizationEngine::builder()
        .mode(canonicalization.mode())
        .comments(false)
        .inclusive_prefixes(canonicalization.inclusive_prefixes())
        .output_chunk_size(canonicalization.output_chunk_size())
        .build();
    Ok(Reference {
        uri: uri.into(),
        algorithm: algorithm.into(),
        canonicalization,
        expected,
    })
}

pub(super) fn signing(options: &SigningOptions) -> Result<Vec<Reference>> {
    if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "signature_parent returns Some only for Placement::Under, which cannot be Placement::Detached; a parent already implies !detached_signature")]
    !options.detached_signature() || options.signature_parent().is_some() {
        return Err(err(
            "event signing requires explicit detached signature placement",
        ));
    }
    let (canonicalization, signature) = options.signed_info_methods()?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "CanonicalizationMethod is a closed enum whose as_str yields one of the six supported canonicalization URIs")]
    c14n_options(canonicalization.as_str())?;
    if signature.as_str().is_empty() || options.references().is_empty() {
        return Err(err(
            "invalid streaming signature algorithms or reference count",
        ));
    }
    crate::dsig::sign::validate_xml_chars(signature.as_str())?;
    if options.references().len() > MAX_REFERENCES {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature reference count limit exceeded"));
    }
    let mut size = signature.as_str().len();
    let references = options
        .references()
        .iter()
        .map(|r| {
            if r.enveloped() {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("event signing does not support enveloped transforms"));
            }
            crate::dsig::sign::validate_xml_chars(r.uri())?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            crate::dsig::sign::validate_xml_chars(r.digest_method().as_str())?;
            size = size
                .saturating_add(r.uri().len())
                .saturating_add(r.digest_method().as_str().len());
            reference(
                r.uri(),
                r.digest_method().as_str(),
                &
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "the reference canonicalization method is a closed enum whose URI is always supported")]
                c14n_options(r.canonicalization_method().as_str())?
                    .with_output_chunk_size(options.output_chunk_size()),
                Vec::new(),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    if options.key_info().is_some() {
        return Err(crate::Error::unsupported_feature(crate::Position::START)
            .with_context("event signing KeyInfo is not supported"));
    }
    if size > MAX_METADATA {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("event signing metadata exceeds the supported profile"));
    }
    let empty_digests = vec![Vec::new(); references.len()];
    if (
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "build_signed_info can fail only when signed_info_methods fails, which was checked above on these same immutable options")]
        crate::dsig::sign::build_signed_info(options, &empty_digests)?
    )
    .len()
        > MAX_METADATA
    {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming SignedInfo metadata limit exceeded"));
    }
    Ok(references)
}

pub(super) fn metadata<N: Navigator>(doc: &N) -> Result<super::SignatureForStreaming> {
    let mut size = 0usize;
    let mut count = 0usize;
    for node in crate::dom::NodeRef::from_position(doc, doc.storage_root()).descendants() {
        count += 1;
        size = size.saturating_add(node.node_text().map_or(0, |text| text.len()));
        size = size.saturating_add(node.local_name().map_or(0, str::len));
        for attribute in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
        {
            size = size.saturating_add(attribute.node_text().map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "NodeRef::node_text always returns Some(string_value) for an attribute, including an empty value.")]
                0,
                |text| text.len(),
            ));
            size = size.saturating_add(attribute.local_name().map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "XML attributes always have an expanded name, so their local_name is Some and this fallback is unreachable.")]
                0,
                str::len,
            ));
        }
        for (prefix, uri) in node
            .as_element()
            .into_iter()
            .flat_map(|element| element.namespaces().map(crate::dom::NamespaceRef::binding))
        {
            size = size.saturating_add(prefix.map_or(0, str::len));
            size = size.saturating_add(uri.len());
        }
        if count > 16_384 || size > MAX_METADATA {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("streaming signature metadata limit exceeded"));
        }
    }
    let mut roots = crate::dom::NodeRef::from_position(doc, doc.storage_root()).child_elements();
    let root = roots
        .next()
        .ok_or_else(|| err("standalone signature metadata is missing its root"))?;
    if roots.next().is_some() || !model::is_dsig(root.as_node(), "Signature") {
        return Err(err(
            "streaming verification requires standalone ds:Signature metadata, not the payload document",
        ));
    }
    check_shape(root.as_node())?;
    let parsed = model::parse(root.as_node())?;
    if parsed.references.len() > MAX_REFERENCES {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature reference count limit exceeded"));
    }
    let canon = c14n_options(&parsed.canon_method)?;
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This unobserved tree walk writes UTF-8 str sources into infallible Vec chunks, with no work meter or cancellation path; joining those chunks cannot fail.")]
    let signed_info = crate::dsig::verify::canonical_text(
        canon.signature_subtree(crate::dom::NodeRef::new(doc, parsed.signed_info)),
    )?
    .into_bytes();
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Preflight already bounds the base64 signature text by MAX_METADATA, so its decoded byte length is strictly smaller than that limit.")]
    if signed_info.len() > MAX_METADATA || {
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "A MAX_METADATA-byte decoded signature requires more than MAX_METADATA bytes of base64 text, which preflight rejects before parsing.")]
        parsed.value.len() > MAX_METADATA
    } {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming signature metadata limit exceeded"));
    }
    let references = parsed
        .references
        .into_iter()
        .map(|r| {
            debug_assert!(
                r.transforms.len() <= 1,
                "check_shape admits at most one Transform per Reference"
            );
            // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "check_shape has already limited every Reference to zero or one Transform, so first and last select the same optional value.")]
            let canonicalization = if let Some((algorithm, _)) = r.transforms.first() {
                c14n_options(algorithm)?
            } else {
                CanonicalizationEngine::builder().build()
            };
            reference(&r.uri, &r.digest_method, &canonicalization, r.digest_value)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(super::SignatureForStreaming {
        references,
        algorithm: parsed.sig_method.to_string(),
        hmac_output_length: parsed.hmac_output_length,
        signed_info,
        value: parsed.value,
    })
}

fn check_shape(root: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> Result<()> {
    for node in iter::once(root).chain(root.descendants()) {
        if node.kind() != NodeKind::Element {
            continue;
        }
        // The caller checked the root, and each parent below checks every child it admits.
        debug_assert_eq!(node.namespace_uri(), Some(DSIG_NS));
        let children: Vec<_> = node.child_elements().collect();
        let is = |index: usize, local| {
            children
                .get(index)
                .is_some_and(|child| model::is_dsig(child.as_node(), local))
        };
        let valid = match node.local_name() {
            Some("Signature") => {
                children.len() == 2 && is(0, "SignedInfo") && is(1, "SignatureValue")
            }
            Some("SignedInfo") => {
                children.len() >= 3
                    && is(0, "CanonicalizationMethod")
                    && is(1, "SignatureMethod")
                    && children[2..]
                        .iter()
                        .all(|child| model::is_dsig(child.as_node(), "Reference"))
            }
            Some("Reference") => {
                if is(0, "Transforms") {
                    children.len() == 3 && is(1, "DigestMethod") && is(2, "DigestValue")
                } else {
                    children.len() == 2 && is(0, "DigestMethod") && is(1, "DigestValue")
                }
            }
            Some("Transforms") => children.len() == 1 && is(0, "Transform"),
            Some("SignatureMethod") => {
                children.is_empty() || (children.len() == 1 && is(0, "HMACOutputLength"))
            }
            // The parent checks above admit only the leaf elements here: CanonicalizationMethod,
            // HMACOutputLength, DigestMethod, Transform, DigestValue, and SignatureValue.
            _ => children.is_empty(),
        };
        if !valid {
            return Err(
                crate::Error::unsupported_feature(crate::Position::START).with_context(
                    "unsupported streaming signature metadata structure or method parameters",
                ),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::dom::{Document, ElementRef, NodeRef};
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn signing_metadata_and_serialized_signed_info_have_distinct_exact_limits() {
        use crate::dsig::{CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod};
        let base = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::from_uri("s"),
        )
        .with_detached_signature()
        .with_references(vec![SignReference::new("", DigestMethod::Sha256)]);
        let baseline = crate::dsig::sign::build_signed_info(&base, &[Vec::new()])
            .unwrap()
            .len();
        for extra in [0, 1] {
            let signature = "s".repeat(MAX_METADATA - baseline + 1 + extra);
            let options = base
                .clone()
                .with_signature_method(SignatureMethod::from_uri(&signature));
            assert_eq!(
                crate::dsig::sign::build_signed_info(&options, &[Vec::new()])
                    .unwrap()
                    .len(),
                MAX_METADATA + extra
            );
            if extra == 0 {
                assert_eq!(signing(&options).unwrap().len(), 1);
            } else {
                assert_eq!(
                    signing(&options).unwrap_err().context(),
                    Some("streaming SignedInfo metadata limit exceeded")
                );
            }
        }
        let digest_length = base.references()[0].digest_method().as_str().len();
        let signature = "s".repeat(MAX_METADATA - digest_length);
        let options = base.with_signature_method(SignatureMethod::from_uri(&signature));
        assert_eq!(
            signing(&options).unwrap_err().context(),
            Some("streaming SignedInfo metadata limit exceeded")
        );
    }

    #[test]
    fn bare_reference_ids_reject_each_forbidden_character() {
        let engine = CanonicalizationEngine::builder().build();
        for uri in ["", "#payload", "#é", "#a-b"] {
            let reference = reference(uri, "urn:digest", &engine, Vec::new()).unwrap();
            assert_eq!(reference.uri, uri);
        }
        for character in ['(', ')', '%', '#', ' ', '\t', '\r', '\n'] {
            let uri = format!("#a{character}b");
            assert_eq!(
                reference(&uri, "urn:digest", &engine, Vec::new())
                    .unwrap_err()
                    .context(),
                Some("streaming signatures require an empty URI or a bare #id reference"),
            );
        }
    }

    #[test]
    fn signing_profile_rejects_empty_methods_and_unsupported_key_info() {
        use crate::dsig::{
            CanonicalizationMethod, DigestMethod, KeyInfo, SignReference, SignatureMethod,
        };
        let base = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::from_uri("urn:signature"),
        )
        .with_detached_signature()
        .with_references(vec![SignReference::new("", DigestMethod::Sha256)]);
        assert_eq!(signing(&base).unwrap().len(), 1);
        let invalid = base
            .clone()
            .with_signature_method(SignatureMethod::from_uri(""));
        assert_eq!(
            signing(&invalid).unwrap_err().context(),
            Some("invalid streaming signature algorithms or reference count")
        );
        let key_info = base.clone().with_key_info(Some(KeyInfo::new()));
        assert_eq!(
            signing(&key_info).unwrap_err().context(),
            Some("event signing KeyInfo is not supported")
        );
        let unplaced = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::from_uri("urn:signature"),
        )
        .with_references(base.references().to_vec());
        assert_eq!(
            signing(&unplaced).unwrap_err().context(),
            Some("event signing requires explicit detached signature placement")
        );
    }

    fn shape_xml(info: &str, value: &str) -> String {
        format!("<Signature xmlns='{DSIG_NS}'>{info}{value}</Signature>")
    }

    fn info_xml(reference: &str) -> String {
        format!("<SignedInfo><CanonicalizationMethod/><SignatureMethod/>{reference}</SignedInfo>")
    }

    fn shape(xml: &str) -> Result<()> {
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let root = NodeRef::from_position(&document, document.storage_root())
            .child_elements()
            .next()
            .unwrap();
        check_shape(root.as_node())
    }

    #[test]
    fn metadata_shape_checks_each_ordered_slot_and_reference_arity() {
        let plain = "<Reference><DigestMethod/><DigestValue/></Reference>";
        let transformed = "<Reference><Transforms><Transform/></Transforms><DigestMethod/><DigestValue/></Reference>";
        for reference in [plain, transformed] {
            shape(&shape_xml(&info_xml(reference), "<SignatureValue/>")).unwrap();
        }
        shape(&shape_xml(
            &info_xml(plain).replace(
                "<SignatureMethod/>",
                "<SignatureMethod><HMACOutputLength/></SignatureMethod>",
            ),
            "<SignatureValue/>",
        ))
        .unwrap();
        let mut malformed = vec![
            shape_xml("<DigestMethod/>", "<SignatureValue/>"),
            shape_xml(&info_xml(plain), "<DigestValue/>"),
            shape_xml(
                &info_xml(plain).replace("<CanonicalizationMethod/>", "<DigestMethod/>"),
                "<SignatureValue/>",
            ),
            shape_xml(
                &info_xml(plain).replace("<SignatureMethod/>", "<DigestMethod/>"),
                "<SignatureValue/>",
            ),
            shape_xml(&info_xml("<DigestValue/>"), "<SignatureValue/>"),
            shape_xml(
                &info_xml(plain).replace(
                    "<SignatureMethod/>",
                    "<SignatureMethod><DigestValue/></SignatureMethod>",
                ),
                "<SignatureValue/>",
            ),
        ];
        for reference in [
            "<Reference><SignatureMethod/><DigestValue/></Reference>",
            "<Reference><DigestMethod/><SignatureValue/></Reference>",
            "<Reference><DigestMethod/><DigestValue/><SignatureValue/></Reference>",
            "<Reference><Transforms><Transform/></Transforms><SignatureMethod/><DigestValue/></Reference>",
            "<Reference><Transforms><Transform/></Transforms><DigestMethod/><SignatureValue/></Reference>",
            "<Reference><Transforms><Transform/></Transforms><DigestMethod/><DigestValue/><SignatureValue/></Reference>",
            "<Reference><Transforms><DigestMethod/></Transforms><DigestMethod/><DigestValue/></Reference>",
        ] {
            malformed.push(shape_xml(&info_xml(reference), "<SignatureValue/>"));
        }
        for xml in malformed {
            assert_eq!(
                shape(&xml).unwrap_err().context(),
                Some("unsupported streaming signature metadata structure or method parameters"),
                "{xml}"
            );
        }
    }

    #[test]
    fn metadata_reports_unsupported_signed_info_canonicalization() {
        let xml = metadata_xml("urn:unsupported");
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            metadata(&document).unwrap_err().category(),
            crate::ErrorCategory::UnsupportedFeature
        );
    }

    fn metadata_xml(canonicalization: &str) -> String {
        format!(
            "<Signature xmlns='{DSIG_NS}'><SignedInfo>\
             <CanonicalizationMethod Algorithm='{canonicalization}'/>\
             <SignatureMethod Algorithm='http://www.w3.org/2001/04/xmldsig-more#rsa-sha256'/>\
             <Reference URI=''><DigestMethod Algorithm='http://www.w3.org/2001/04/xmlenc#sha256'/><DigestValue>AQ==</DigestValue></Reference>\
             </SignedInfo><SignatureValue>AQ==</SignatureValue></Signature>"
        )
    }

    #[test]
    fn default_namespace_metadata_fits_exactly_at_the_byte_limit() {
        let canonicalization = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
        let xml = metadata_xml(canonicalization);
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let element_names = [
            "Signature",
            "SignedInfo",
            "CanonicalizationMethod",
            "SignatureMethod",
            "Reference",
            "DigestMethod",
            "DigestValue",
            "SignatureValue",
        ];
        let namespace_bytes: usize = NodeRef::from_position(&document, document.storage_root())
            .descendants()
            .filter_map(NodeRef::as_element)
            .flat_map(ElementRef::namespaces)
            .map(|namespace| {
                let (prefix, uri) = namespace.binding();
                prefix.unwrap_or("").len() + uri.len()
            })
            .sum();
        let fixed_bytes = element_names.iter().map(|name| name.len()).sum::<usize>()
            + 3 * "Algorithm".len()
            + "URI".len()
            + canonicalization.len()
            + "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256".len()
            + "http://www.w3.org/2001/04/xmlenc#sha256".len()
            + 2 * "AQ==".len()
            + namespace_bytes;
        for extra in [0, 1] {
            let value = format!(
                "<SignatureValue>AQ=={}",
                " ".repeat(MAX_METADATA - fixed_bytes + extra)
            );
            let padded = xml.replacen("<SignatureValue>AQ==", &value, 1);
            let document = Document::parse(StringEventReader::from_str(&padded)).unwrap();
            if extra == 0 {
                assert_eq!(metadata(&document).unwrap().value, [1]);
            } else {
                assert_eq!(
                    metadata(&document).unwrap_err().context(),
                    Some("streaming signature metadata limit exceeded")
                );
            }
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn standalone_metadata_rejects_an_additional_document_root() {
        let xml = metadata_xml("http://www.w3.org/TR/2001/REC-xml-c14n-20010315");
        let mut document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let _ = metadata(&document).unwrap();
        document.append_element("other").unwrap();
        assert_eq!(
            metadata(&document).unwrap_err().context(),
            Some(
                "streaming verification requires standalone ds:Signature metadata, not the payload document"
            )
        );
    }

    #[test]
    fn per_reference_metadata_exact_one_over_and_empty_algorithm() {
        let canonicalization = CanonicalizationEngine::builder().build();
        for extra in [0, 1] {
            let expected = vec![0; 1024 * 1024 - 1 + extra];
            let result = reference("", "a", &canonicalization, expected);
            if extra == 0 {
                assert_eq!(result.unwrap().expected.len(), 1024 * 1024 - 1);
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("streaming signature reference metadata limit exceeded")
                );
            }
        }
        assert_eq!(
            reference("", "", &canonicalization, Vec::new())
                .unwrap_err()
                .context(),
            Some("streaming reference requires a digest algorithm")
        );
    }

    #[test]
    fn signing_rejects_forbidden_xml_chars_in_signature_method_and_reference_uri() {
        let bad_sig = SigningOptions::new(
            crate::dsig::CanonicalizationMethod::Exclusive,
            crate::dsig::SignatureMethod::from_uri("urn:sig\0bad"),
        )
        .with_references(vec![crate::dsig::SignReference::new(
            "",
            crate::dsig::DigestMethod::Sha256,
        )])
        .with_detached_signature();
        assert_eq!(
            signing(&bad_sig).unwrap_err().context(),
            Some("signing metadata contains characters forbidden in XML 1.0")
        );

        let bad_uri = SigningOptions::new(
            crate::dsig::CanonicalizationMethod::Exclusive,
            crate::dsig::SignatureMethod::RsaSha256,
        )
        .with_references(vec![crate::dsig::SignReference::new(
            "#bad\x01id",
            crate::dsig::DigestMethod::Sha256,
        )])
        .with_detached_signature();
        assert_eq!(
            signing(&bad_uri).unwrap_err().context(),
            Some("signing metadata contains characters forbidden in XML 1.0")
        );
    }
}
