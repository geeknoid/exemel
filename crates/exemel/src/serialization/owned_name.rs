use alloc::string::String;
use core::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
};

use crate::XmlName;

/// An XML name that owns its text, for captured content or content with a name that you choose.
///
/// Equality, ordering, and hashing use only the namespace URI and the local name.
/// The name keeps the prefix only for output. `Display` writes the name in the same way as [`XmlName`].
/// So two equal names can display differently.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::OwnedName;
///
/// let prefixed = OwnedName::new(XmlName {
///     local: "item",
///     namespace: Some("urn:shop"),
///     prefix: Some("s"),
/// });
/// let unprefixed = OwnedName::new(XmlName {
///     local: "item",
///     namespace: Some("urn:shop"),
///     prefix: None,
/// });
/// assert_eq!(prefixed, unprefixed);
/// assert_eq!(prefixed.as_name().prefix, Some("s"));
/// assert_eq!(prefixed.to_string(), "s:item");
/// assert_eq!(unprefixed.to_string(), "item");
/// ```
#[derive(Clone, Debug)]
pub struct OwnedName {
    local: String,
    namespace: Option<String>,
    prefix: Option<String>,
}

impl PartialEq for OwnedName {
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.local == other.local
    }
}
impl Eq for OwnedName {}
impl PartialOrd for OwnedName {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for OwnedName {
    fn cmp(&self, other: &Self) -> Ordering {
        (&self.namespace, &self.local).cmp(&(&other.namespace, &other.local))
    }
}
impl Hash for OwnedName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.namespace.hash(state);
        self.local.hash(state);
    }
}
impl fmt::Display for OwnedName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.as_name(), f)
    }
}

impl OwnedName {
    /// Creates an owned copy of a name.
    ///
    /// The method does not check the name. Mapping output checks it before use.
    #[must_use]
    pub fn new(name: XmlName<'_>) -> Self {
        Self {
            local: String::from(name.local),
            namespace: name.namespace.map(String::from),
            prefix: name.prefix.map(String::from),
        }
    }
    /// Returns the name as an [`XmlName`] that borrows from this value.
    #[must_use]
    pub fn as_name(&self) -> XmlName<'_> {
        XmlName {
            local: &self.local,
            namespace: self.namespace.as_deref(),
            prefix: self.prefix.as_deref(),
        }
    }
}
