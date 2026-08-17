use crate::dsig::DigestMethod;
use alloc::vec::Vec;

/// A `dsig11:X509Digest` value from a `ds:X509Data` element (XML Signature 1.1).
///
/// The value is a digest of a certificate.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{DigestMethod, X509Data, X509DataItem, X509Digest};
///
/// let digest = X509Digest::new(DigestMethod::Sha256, [0xab; 32]);
/// assert_eq!(digest.algorithm(), &DigestMethod::Sha256);
/// assert_eq!(digest.digest().len(), 32);
/// let data = X509Data::new(vec![X509DataItem::Digest(digest)]);
/// assert_eq!(data.items().len(), 1);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct X509Digest {
    /// The digest algorithm URI from the `Algorithm` attribute.
    algorithm: DigestMethod,
    /// The decoded digest bytes.
    digest: Vec<u8>,
}

impl X509Digest {
    /// Creates an `X509Digest` from an algorithm and digest bytes that you already computed.
    #[must_use]
    pub fn new(algorithm: DigestMethod, digest: impl Into<Vec<u8>>) -> Self {
        Self {
            algorithm,
            digest: digest.into(),
        }
    }

    /// Returns the digest algorithm.
    #[must_use]
    pub const fn algorithm(&self) -> &DigestMethod {
        &self.algorithm
    }

    /// Returns the decoded digest bytes.
    #[must_use]
    pub fn digest(&self) -> &[u8] {
        &self.digest
    }
}
