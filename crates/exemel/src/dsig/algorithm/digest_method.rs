use super::{DIGEST_SHA224, DIGEST_SHA256, DIGEST_SHA384, DIGEST_SHA512};
use alloc::string::String;
use core::fmt;

/// A digest algorithm that a signature reference can name.
///
/// A digest is a short, fixed-size cryptographic hash of content.
/// [`Self::from_uri`] recognizes the built-in algorithms and keeps other URIs as [`Self::Custom`].
/// For example, SHA-1 has no variant, so its URI becomes a `Custom` value.
/// This type names an algorithm.
/// It does not approve the algorithm or compute digests.
/// Apply the algorithm policy of your application before you answer cryptographic requests.
///
/// # Examples
///
/// ```
/// use exemel::dsig::DigestMethod;
///
/// let method = DigestMethod::from_uri("http://www.w3.org/2001/04/xmlenc#sha256");
/// assert_eq!(method, DigestMethod::Sha256);
/// assert_eq!(method.as_str(), "http://www.w3.org/2001/04/xmlenc#sha256");
/// let sha1 = DigestMethod::from_uri("http://www.w3.org/2000/09/xmldsig#sha1");
/// assert!(matches!(sha1, DigestMethod::Custom(_)));
/// assert_eq!(DigestMethod::from_uri("urn:example:digest").as_str(), "urn:example:digest");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DigestMethod {
    /// SHA-224.
    Sha224,
    /// SHA-256.
    Sha256,
    /// SHA-384.
    Sha384,
    /// SHA-512.
    Sha512,
    /// An algorithm that your code defines, identified by its URI.
    Custom(String),
}

impl DigestMethod {
    /// Returns the method for an algorithm URI, and keeps an unknown URI as [`Self::Custom`].
    #[must_use]
    pub fn from_uri(uri: impl AsRef<str>) -> Self {
        let uri = uri.as_ref();
        match uri {
            DIGEST_SHA224 => Self::Sha224,
            DIGEST_SHA256 => Self::Sha256,
            DIGEST_SHA384 => Self::Sha384,
            DIGEST_SHA512 => Self::Sha512,
            _ => Self::Custom(uri.into()),
        }
    }

    /// Returns the URI that the cryptographic request shows and that the signature contains.
    #[must_use]
    pub const fn as_str(&self) -> &str {
        match self {
            Self::Sha224 => DIGEST_SHA224,
            Self::Sha256 => DIGEST_SHA256,
            Self::Sha384 => DIGEST_SHA384,
            Self::Sha512 => DIGEST_SHA512,
            Self::Custom(uri) => uri.as_str(),
        }
    }
}

impl AsRef<str> for DigestMethod {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DigestMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
