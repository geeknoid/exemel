use alloc::vec::Vec;

/// A `dsig11:DEREncodedKeyValue` element from XML Signature 1.1.
///
/// The element holds a public key in DER encoding.
/// DER is a standard binary encoding for keys and certificates.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{DerEncodedKeyValue, KeyInfo, KeyInfoItem};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut key_info = KeyInfo::new();
/// key_info.push_der_encoded_key_value(DerEncodedKeyValue::new([0x30, 0x00]));
/// let Some(KeyInfoItem::DerEncodedKeyValue(value)) = key_info.items().first() else {
///     return Err("expected a DER-encoded key value".into());
/// };
/// assert_eq!(value.der(), [0x30, 0x00]);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DerEncodedKeyValue {
    /// The decoded DER-encoded key bytes.
    der: Vec<u8>,
}

impl DerEncodedKeyValue {
    /// Creates a `DEREncodedKeyValue` from DER bytes.
    #[must_use]
    pub fn new(der: impl Into<Vec<u8>>) -> Self {
        Self { der: der.into() }
    }

    /// Returns the decoded DER bytes of the key.
    #[must_use]
    pub fn der(&self) -> &[u8] {
        &self.der
    }
}
