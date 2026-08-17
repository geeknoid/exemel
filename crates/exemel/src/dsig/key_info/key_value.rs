use super::{DsaKeyValue, RsaKeyValue};

/// A public key in the signature, as a `ds:KeyValue` element (section 4.4.2).
///
/// # Examples
///
/// ```
/// use exemel::dsig::{KeyInfo, KeyValue, RsaKeyValue};
///
/// let mut key_info = KeyInfo::new();
/// key_info.push_key_value(KeyValue::Rsa(RsaKeyValue::new([0xc5, 0x3d], [0x01, 0x00, 0x01])));
/// assert!(!key_info.is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeyValue {
    /// A `ds:RSAKeyValue`.
    Rsa(RsaKeyValue),
    /// A `ds:DSAKeyValue`.
    Dsa(DsaKeyValue),
}
