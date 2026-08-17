use core::fmt;

use crate::public_names::{ExpandedName, QName};

/// An XML name with a local name, a namespace URI, and a prefix, all borrowed.
///
/// Events and the Rust type mapping use this type. A reader puts one in each element and
/// attribute event, and a writer reads it back. A mapping session can borrow these strings until
/// the session ends.
///
/// The value must describe a legal name. `local` and `prefix` must be XML local names (names
/// without a colon), and a prefix needs a namespace URI. Construction does not check the strings.
/// A writer rejects an event with an illegal name.
///
/// Equality includes the prefix. To ignore the prefix, compare [`Self::expanded_name`] values
/// or call [`Self::matches`]. To compare only the written names, compare [`Self::qname`] values.
/// `Display` writes the name as [`Self::qname`] does, without the namespace URI.
///
/// ```
/// use exemel::model::XmlName;
///
/// let plain = XmlName::new("item");
/// let qualified = XmlName {
///     local: "item",
///     namespace: Some("urn:catalog"),
///     prefix: Some("c"),
/// };
/// assert_eq!(plain.local, qualified.local);
/// assert!(qualified.matches(Some("urn:catalog"), "item"));
/// assert_eq!(qualified.to_string(), "c:item");
/// assert_eq!(qualified.expanded_name().to_string(), "{urn:catalog}item");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct XmlName<'a> {
    /// The local name, without a prefix.
    pub local: &'a str,
    /// The namespace URI, or `None` for no namespace.
    pub namespace: Option<&'a str>,
    /// The namespace prefix, or `None` for an unprefixed name.
    pub prefix: Option<&'a str>,
}

impl<'a> XmlName<'a> {
    /// Creates a name without a prefix and in no namespace.
    ///
    /// To set the other fields, use a struct literal or the `From<ExpandedName>` conversion.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{ExpandedName, XmlName};
    ///
    /// assert_eq!(XmlName::new("item").namespace, None);
    ///
    /// let name = XmlName::from(ExpandedName::new(Some("urn:catalog"), "item"));
    /// assert_eq!(name.namespace, Some("urn:catalog"));
    /// assert_eq!(name.prefix, None);
    /// ```
    #[must_use]
    pub const fn new(local: &'a str) -> Self {
        Self {
            local,
            namespace: None,
            prefix: None,
        }
    }

    /// Returns the qualified name as the document writes it, without the namespace URI.
    #[must_use]
    pub const fn qname(self) -> QName<'a> {
        QName {
            prefix: self.prefix,
            local: self.local,
        }
    }

    /// Returns the expanded name, without the prefix.
    #[must_use]
    pub const fn expanded_name(self) -> ExpandedName<'a> {
        ExpandedName {
            namespace: self.namespace,
            local: self.local,
        }
    }

    /// Returns whether the name has this namespace URI and local name, whatever its prefix.
    ///
    /// Pass `None` as the namespace for a name in no namespace.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    ///
    /// let name = XmlName { local: "item", namespace: Some("urn:catalog"), prefix: Some("c") };
    /// assert!(name.matches(Some("urn:catalog"), "item"));
    /// assert!(!name.matches(None, "item"));
    /// ```
    #[must_use]
    pub fn matches(self, namespace: Option<&str>, local: impl AsRef<str>) -> bool {
        self.local == local.as_ref() && self.namespace == namespace
    }
}

impl fmt::Display for XmlName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.qname(), f)
    }
}

impl<'a> From<ExpandedName<'a>> for XmlName<'a> {
    /// Creates a name without a prefix. The conversion does not check the strings.
    fn from(name: ExpandedName<'a>) -> Self {
        Self {
            local: name.local,
            namespace: name.namespace,
            prefix: None,
        }
    }
}
