use alloc::string::String;
use alloc::vec::Vec;

/// A `ds:RetrievalMethod`: a pointer to key information in a different location (section 4.4.3).
///
/// The library never fetches the `uri`.
/// This value describes a reference, and it gives no permission to load it.
/// Apply your resource-access and key-trust policies before you use it.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{KeyInfo, RetrievalMethod};
///
/// let method = RetrievalMethod::new("#cert")
///     .with_type_uri("http://www.w3.org/2000/09/xmldsig#X509Data");
/// assert_eq!(method.uri(), "#cert");
/// assert_eq!(method.type_uri(), Some("http://www.w3.org/2000/09/xmldsig#X509Data"));
/// assert!(method.transforms().is_empty());
/// let mut key_info = KeyInfo::new();
/// key_info.push_retrieval_method(method);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RetrievalMethod {
    /// The `URI` attribute naming where the key information is.
    uri: String,
    /// The `Type` attribute, which identifies the data at the URI.
    type_uri: Option<String>,
    /// The `Algorithm` URIs of the `ds:Transforms` to apply to the retrieved data, in order.
    transforms: Vec<String>,
}

impl RetrievalMethod {
    /// Creates a `RetrievalMethod` from its `URI`, with no `Type` and no transforms.
    #[must_use]
    pub fn new(uri: impl AsRef<str>) -> Self {
        Self {
            uri: uri.as_ref().into(),
            type_uri: None,
            transforms: Vec::new(),
        }
    }

    /// Returns the reference URI.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Returns the `Type` URI, if it is present.
    #[must_use]
    pub fn type_uri(&self) -> Option<&str> {
        self.type_uri.as_deref()
    }

    /// Returns the transform algorithm URIs, in order.
    #[must_use]
    pub fn transforms(&self) -> &[String] {
        &self.transforms
    }

    /// Sets the `Type` URI.
    #[must_use]
    pub fn with_type_uri(mut self, type_uri: impl AsRef<str>) -> Self {
        self.type_uri = Some(type_uri.as_ref().into());
        self
    }

    /// Sets the transform algorithm URIs, and keeps their order and duplicates.
    ///
    /// The method moves owned strings and copies borrowed strings.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dsig::RetrievalMethod;
    ///
    /// let method = RetrievalMethod::new("#key").with_transforms(["urn:example:decode"]);
    /// assert_eq!(method.uri(), "#key");
    /// assert_eq!(method.transforms(), &["urn:example:decode"]);
    /// ```
    #[must_use]
    pub fn with_transforms(
        mut self,
        transforms: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.transforms = transforms.into_iter().map(Into::into).collect();
        self
    }
}
