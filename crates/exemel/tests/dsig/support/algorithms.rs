//! Algorithm URIs shared by several test files.

use exemel::dsig::{CanonicalizationMethod, DigestMethod, SignatureMethod};

pub(crate) const C14N_1_0: &str = CanonicalizationMethod::C14n10.as_str();
pub(crate) const C14N_1_0_COMMENTS: &str = CanonicalizationMethod::C14n10Comments.as_str();
pub(crate) const C14N_1_1: &str = CanonicalizationMethod::C14n11.as_str();
pub(crate) const C14N_1_1_COMMENTS: &str = CanonicalizationMethod::C14n11Comments.as_str();
pub(crate) const C14N_EXCLUSIVE: &str = CanonicalizationMethod::Exclusive.as_str();
pub(crate) const C14N_EXCLUSIVE_COMMENTS: &str = CanonicalizationMethod::ExclusiveComments.as_str();
pub(crate) const DIGEST_SHA256: &str = DigestMethod::Sha256.as_str();
pub(crate) const SIGNATURE_ECDSA_SHA256: &str = SignatureMethod::EcdsaSha256.as_str();
pub(crate) const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
pub(crate) const HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
