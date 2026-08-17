use alloc::vec::Vec;

/// An RSA public key, as a `ds:RSAKeyValue` element (section 4.4.2.2).
///
/// Both fields hold the raw big-endian bytes of the `CryptoBinary` values, after base64 decoding.
///
/// # Examples
///
/// ```
/// use exemel::dsig::RsaKeyValue;
///
/// let key = RsaKeyValue::new([0xc5, 0x3d], [0x01, 0x00, 0x01]);
/// assert_eq!(key.modulus(), [0xc5, 0x3d]);
/// assert_eq!(key.exponent(), [0x01, 0x00, 0x01]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RsaKeyValue {
    /// The modulus (`ds:Modulus`).
    modulus: Vec<u8>,
    /// The public exponent (`ds:Exponent`).
    exponent: Vec<u8>,
}

impl RsaKeyValue {
    /// Creates an `RSAKeyValue` from its modulus and exponent.
    #[must_use]
    pub fn new(modulus: impl Into<Vec<u8>>, exponent: impl Into<Vec<u8>>) -> Self {
        Self {
            modulus: modulus.into(),
            exponent: exponent.into(),
        }
    }

    /// Returns the decoded modulus bytes.
    #[must_use]
    pub fn modulus(&self) -> &[u8] {
        &self.modulus
    }

    /// Returns the decoded public exponent bytes.
    #[must_use]
    pub fn exponent(&self) -> &[u8] {
        &self.exponent
    }
}
