use alloc::string::String;

/// A `dsig11:KeyInfoReference` element from XML Signature 1.1.
///
/// The URI is only metadata.
/// The library never fetches it, and it never uses it to select a trusted key.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{KeyInfo, KeyInfoReference};
///
/// let reference = KeyInfoReference::new("#signer-key");
/// assert_eq!(reference.uri(), "#signer-key");
/// let mut key_info = KeyInfo::new();
/// key_info.push_key_info_reference(reference);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyInfoReference {
    /// The reference URI.
    uri: String,
}

impl KeyInfoReference {
    /// Creates a `KeyInfoReference` from its `URI` attribute.
    #[must_use]
    pub fn new(uri: impl AsRef<str>) -> Self {
        Self {
            uri: uri.as_ref().into(),
        }
    }

    /// Returns the reference URI.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }
}
