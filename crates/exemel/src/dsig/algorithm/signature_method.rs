use super::{
    SIGNATURE_ECDSA_SHA1, SIGNATURE_ECDSA_SHA224, SIGNATURE_ECDSA_SHA256, SIGNATURE_ECDSA_SHA384,
    SIGNATURE_ECDSA_SHA512, SIGNATURE_RSA_SHA224, SIGNATURE_RSA_SHA256, SIGNATURE_RSA_SHA384,
    SIGNATURE_RSA_SHA512,
};
use alloc::string::String;
use core::fmt;

/// A signature algorithm that `SignedInfo` can name.
///
/// [`Self::from_uri`] recognizes the built-in algorithms and keeps other URIs as [`Self::Custom`].
/// For example, HMAC algorithms have no variant, so their URIs become `Custom` values.
/// A variant does not show that an algorithm is safe or approved.
/// Your application selects the trusted keys and the allowed algorithms.
///
/// # Examples
///
/// ```
/// use exemel::dsig::SignatureMethod;
///
/// let uri = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
/// assert_eq!(SignatureMethod::from_uri(uri), SignatureMethod::RsaSha256);
/// assert_eq!(SignatureMethod::RsaSha256.as_str(), uri);
/// let custom = SignatureMethod::from_uri("urn:example:signature");
/// assert_eq!(custom, SignatureMethod::Custom("urn:example:signature".into()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SignatureMethod {
    /// RSA with SHA-224.
    RsaSha224,
    /// RSA with SHA-256.
    RsaSha256,
    /// RSA with SHA-384.
    RsaSha384,
    /// RSA with SHA-512.
    RsaSha512,
    /// ECDSA with SHA-1.
    EcdsaSha1,
    /// ECDSA with SHA-224.
    EcdsaSha224,
    /// ECDSA with SHA-256.
    EcdsaSha256,
    /// ECDSA with SHA-384.
    EcdsaSha384,
    /// ECDSA with SHA-512.
    EcdsaSha512,
    /// An algorithm that your code defines, identified by its URI.
    Custom(String),
}

impl SignatureMethod {
    /// Returns the method for an algorithm URI, and keeps an unknown URI as [`Self::Custom`].
    #[must_use]
    pub fn from_uri(uri: impl AsRef<str>) -> Self {
        let uri = uri.as_ref();
        match uri {
            SIGNATURE_RSA_SHA224 => Self::RsaSha224,
            SIGNATURE_RSA_SHA256 => Self::RsaSha256,
            SIGNATURE_RSA_SHA384 => Self::RsaSha384,
            SIGNATURE_RSA_SHA512 => Self::RsaSha512,
            SIGNATURE_ECDSA_SHA1 => Self::EcdsaSha1,
            SIGNATURE_ECDSA_SHA224 => Self::EcdsaSha224,
            SIGNATURE_ECDSA_SHA256 => Self::EcdsaSha256,
            SIGNATURE_ECDSA_SHA384 => Self::EcdsaSha384,
            SIGNATURE_ECDSA_SHA512 => Self::EcdsaSha512,
            _ => Self::Custom(uri.into()),
        }
    }

    /// Returns the URI that the cryptographic request shows and that the signature contains.
    #[must_use]
    pub const fn as_str(&self) -> &str {
        match self {
            Self::RsaSha224 => SIGNATURE_RSA_SHA224,
            Self::RsaSha256 => SIGNATURE_RSA_SHA256,
            Self::RsaSha384 => SIGNATURE_RSA_SHA384,
            Self::RsaSha512 => SIGNATURE_RSA_SHA512,
            Self::EcdsaSha1 => SIGNATURE_ECDSA_SHA1,
            Self::EcdsaSha224 => SIGNATURE_ECDSA_SHA224,
            Self::EcdsaSha256 => SIGNATURE_ECDSA_SHA256,
            Self::EcdsaSha384 => SIGNATURE_ECDSA_SHA384,
            Self::EcdsaSha512 => SIGNATURE_ECDSA_SHA512,
            Self::Custom(uri) => uri.as_str(),
        }
    }
}

impl AsRef<str> for SignatureMethod {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SignatureMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
