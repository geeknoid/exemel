//! XML Signature namespace and algorithm identifiers.

mod canonicalization_method;
mod digest_method;
mod signature_method;

pub use canonicalization_method::CanonicalizationMethod;
pub use digest_method::DigestMethod;
pub use signature_method::SignatureMethod;

use compact_str::CompactString;

/// The `XML-DSig` namespace URI.
pub(super) const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
/// The XML Signature 1.1 namespace URI for 1.1-only `KeyInfo` child elements.
pub(super) const DSIG11_NS: &str = "http://www.w3.org/2009/xmldsig11#";
/// The Exclusive XML Canonicalization 1.0 namespace URI, which is also the namespace of the
/// `ec:InclusiveNamespaces` parameter element.
pub(super) const EXC_C14N_NS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";

/// The Canonical XML 1.0 (inclusive, without comments) algorithm URI.
pub(crate) const C14N_1_0: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
/// Canonical XML 1.0 with comments.
pub(crate) const C14N_1_0_COMMENTS: &str =
    "http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments";
/// The Canonical XML 1.1 (inclusive, without comments) algorithm URI.
pub(crate) const C14N_1_1: &str = "http://www.w3.org/2006/12/xml-c14n11";
/// Canonical XML 1.1 with comments.
pub(crate) const C14N_1_1_COMMENTS: &str = "http://www.w3.org/2006/12/xml-c14n11#WithComments";
/// The Exclusive XML Canonicalization 1.0 (without comments) algorithm URI.
pub(crate) const C14N_EXCLUSIVE: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
/// Exclusive XML Canonicalization 1.0 with comments.
pub(crate) const C14N_EXCLUSIVE_COMMENTS: &str =
    "http://www.w3.org/2001/10/xml-exc-c14n#WithComments";
/// The enveloped-signature transform algorithm URI.
pub(super) const TRANSFORM_ENVELOPED: &str =
    "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
/// The `XPath` filtering transform algorithm URI (XML-DSig Core §6.6.3).
pub(super) const TRANSFORM_XPATH: &str = "http://www.w3.org/TR/1999/REC-xpath-19991116";
/// The XSLT transform algorithm URI (XML-DSig Core §6.6.5, optional).
pub(super) const TRANSFORM_XSLT: &str = "http://www.w3.org/TR/1999/REC-xslt-19991116";

/// The base64 transform algorithm URI (XML Signature §6.6.2).
/// The transform base64-decodes its input node-set's string value, or an octet stream, into the bytes to digest.
pub(super) const TRANSFORM_BASE64: &str = "http://www.w3.org/2000/09/xmldsig#base64";

/// SHA-224 digest method algorithm URI.
const DIGEST_SHA224: &str = "http://www.w3.org/2001/04/xmldsig-more#sha224";
/// SHA-256 digest method algorithm URI.
const DIGEST_SHA256: &str = "http://www.w3.org/2001/04/xmlenc#sha256";
/// SHA-384 digest method algorithm URI.
const DIGEST_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#sha384";
/// SHA-512 digest method algorithm URI.
const DIGEST_SHA512: &str = "http://www.w3.org/2001/04/xmlenc#sha512";

/// The digest algorithm `uri` as request text. A built-in URI needs no copy, and a short one is
/// held inline.
// #[gamma::skip(match_arm.never_matches, tag="equivalent", reason="For each standard URI the fallback copies exactly the same string as const_new; only CompactString backing ownership changes, not the digest algorithm passed to the caller.")]
pub(super) fn digest_name(uri: &str) -> CompactString {
    match uri {
        DIGEST_SHA224 => CompactString::const_new(DIGEST_SHA224),
        DIGEST_SHA256 => CompactString::const_new(DIGEST_SHA256),
        DIGEST_SHA384 => CompactString::const_new(DIGEST_SHA384),
        DIGEST_SHA512 => CompactString::const_new(DIGEST_SHA512),
        _ => CompactString::from(uri),
    }
}

/// RSA with SHA-224 signature method algorithm URI.
const SIGNATURE_RSA_SHA224: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha224";
/// RSA with SHA-256 signature method algorithm URI.
const SIGNATURE_RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
/// RSA with SHA-384 signature method algorithm URI.
const SIGNATURE_RSA_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha384";
/// RSA with SHA-512 signature method algorithm URI.
const SIGNATURE_RSA_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512";

/// ECDSA with SHA-1 signature method algorithm URI.
const SIGNATURE_ECDSA_SHA1: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha1";
/// ECDSA with SHA-224 signature method algorithm URI.
const SIGNATURE_ECDSA_SHA224: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha224";
/// ECDSA with SHA-256 signature method algorithm URI.
const SIGNATURE_ECDSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha256";
/// ECDSA with SHA-384 signature method algorithm URI.
const SIGNATURE_ECDSA_SHA384: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha384";
/// ECDSA with SHA-512 signature method algorithm URI.
const SIGNATURE_ECDSA_SHA512: &str = "http://www.w3.org/2001/04/xmldsig-more#ecdsa-sha512";

/// Returns the full output length in bits of the HMAC signature method `uri`.
///
/// Returns `None` if `uri` is not an HMAC method that XML Signature 1.1 §6.3 defines.
pub(super) fn hmac_output_bits(uri: &str) -> Option<u32> {
    match uri {
        "http://www.w3.org/2000/09/xmldsig#hmac-sha1" => Some(160),
        "http://www.w3.org/2001/04/xmldsig-more#hmac-sha224" => Some(224),
        "http://www.w3.org/2001/04/xmldsig-more#hmac-sha256" => Some(256),
        "http://www.w3.org/2001/04/xmldsig-more#hmac-sha384" => Some(384),
        "http://www.w3.org/2001/04/xmldsig-more#hmac-sha512" => Some(512),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_methods_preserve_every_standard_uri() {
        for (method, uri) in [
            (CanonicalizationMethod::C14n10, C14N_1_0),
            (CanonicalizationMethod::C14n10Comments, C14N_1_0_COMMENTS),
            (CanonicalizationMethod::C14n11, C14N_1_1),
            (CanonicalizationMethod::C14n11Comments, C14N_1_1_COMMENTS),
            (CanonicalizationMethod::Exclusive, C14N_EXCLUSIVE),
            (
                CanonicalizationMethod::ExclusiveComments,
                C14N_EXCLUSIVE_COMMENTS,
            ),
        ] {
            assert_eq!(method.as_str(), uri);
            assert_eq!(CanonicalizationMethod::try_from(uri).ok(), Some(method));
        }
        for (method, uri) in [
            (DigestMethod::Sha224, DIGEST_SHA224),
            (DigestMethod::Sha256, DIGEST_SHA256),
            (DigestMethod::Sha384, DIGEST_SHA384),
            (DigestMethod::Sha512, DIGEST_SHA512),
        ] {
            assert_eq!(method.as_str(), uri);
            assert_eq!(DigestMethod::from_uri(uri), method);
            assert_eq!(DigestMethod::from_uri(uri), method);
        }
        for (method, uri) in [
            (SignatureMethod::RsaSha224, SIGNATURE_RSA_SHA224),
            (SignatureMethod::RsaSha256, SIGNATURE_RSA_SHA256),
            (SignatureMethod::RsaSha384, SIGNATURE_RSA_SHA384),
            (SignatureMethod::RsaSha512, SIGNATURE_RSA_SHA512),
            (SignatureMethod::EcdsaSha1, SIGNATURE_ECDSA_SHA1),
            (SignatureMethod::EcdsaSha224, SIGNATURE_ECDSA_SHA224),
            (SignatureMethod::EcdsaSha256, SIGNATURE_ECDSA_SHA256),
            (SignatureMethod::EcdsaSha384, SIGNATURE_ECDSA_SHA384),
            (SignatureMethod::EcdsaSha512, SIGNATURE_ECDSA_SHA512),
        ] {
            assert_eq!(method.as_str(), uri);
            assert_eq!(SignatureMethod::from_uri(uri), method);
            assert_eq!(SignatureMethod::from_uri(uri), method);
        }
        assert_eq!(
            DigestMethod::from_uri("urn:custom:digest").as_str(),
            "urn:custom:digest"
        );
        assert_eq!(
            SignatureMethod::from_uri("urn:custom:signature").as_str(),
            "urn:custom:signature"
        );
    }
}
