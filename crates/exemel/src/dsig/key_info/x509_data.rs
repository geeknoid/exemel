use alloc::string::String;
use alloc::vec;
use core::slice;

use alloc::vec::Vec;

use super::X509Digest;

/// One entry of a `ds:X509Data` element (section 4.4.4).
///
/// One `X509Data` can hold several entries.
/// Section 4.4.4 says that all of them describe the same certificate or key.
/// [`X509Data`] keeps them in one group.
/// It does not put separate entries in the enclosing [`KeyInfo`](crate::dsig::KeyInfo).
///
/// # Examples
///
/// ```
/// use exemel::dsig::{X509Data, X509DataItem};
///
/// let data = X509Data::new(vec![X509DataItem::IssuerSerial {
///     issuer_name: "CN=Example CA".into(),
///     serial_number: "4096".into(),
/// }]);
/// assert_eq!(data.items().len(), 1);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum X509DataItem {
    /// A `ds:X509IssuerSerial`: the distinguished name of the issuer and the certificate serial number.
    IssuerSerial {
        /// The distinguished name of the issuer (`ds:X509IssuerName`).
        issuer_name: String,
        /// The certificate serial number, as a decimal string (`ds:X509SerialNumber`).
        serial_number: String,
    },
    /// A `ds:X509SKI`: the decoded subject key identifier.
    SubjectKeyIdentifier(Vec<u8>),
    /// A `ds:X509SubjectName`: the distinguished name of the subject.
    SubjectName(String),
    /// A `ds:X509Certificate`: a decoded X.509 certificate in DER encoding.
    Certificate(Vec<u8>),
    /// A `ds:X509CRL`: a decoded certificate revocation list in DER encoding.
    Crl(Vec<u8>),
    /// A `dsig11:X509Digest`: a digest of a certificate (XML Signature 1.1).
    Digest(X509Digest),
}

/// A `ds:X509Data` element: one or more pieces of X.509 data that identify one key (section 4.4.4).
///
/// The constructors store metadata.
/// They do not examine certificates, revocation, or trust.
/// The default value is empty.
/// Signing rejects an empty group, and an issuer serial number that is not an XML Schema integer.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{KeyInfo, X509Data, X509DataItem};
///
/// let data = X509Data::new(vec![X509DataItem::SubjectName("CN=Signer".into())]);
/// assert!(matches!(data.iter().next(), Some(X509DataItem::SubjectName(_))));
/// let mut key_info = KeyInfo::new();
/// key_info.push_x509_data(data);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct X509Data {
    /// The entries, in document order.
    items: Vec<X509DataItem>,
}

impl AsRef<[X509DataItem]> for X509Data {
    fn as_ref(&self) -> &[X509DataItem] {
        self.items()
    }
}

impl FromIterator<X509DataItem> for X509Data {
    fn from_iter<T: IntoIterator<Item = X509DataItem>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().collect(),
        }
    }
}

impl Extend<X509DataItem> for X509Data {
    fn extend<T: IntoIterator<Item = X509DataItem>>(&mut self, iter: T) {
        self.items.extend(iter);
    }
}

impl<'a> IntoIterator for &'a X509Data {
    type Item = &'a X509DataItem;
    type IntoIter = slice::Iter<'a, X509DataItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut X509Data {
    type Item = &'a mut X509DataItem;
    type IntoIter = slice::IterMut<'a, X509DataItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for X509Data {
    type Item = X509DataItem;
    type IntoIter = vec::IntoIter<X509DataItem>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl X509Data {
    /// Creates an `X509Data` from its entries.
    #[must_use]
    pub fn new(items: impl Into<Vec<X509DataItem>>) -> Self {
        Self {
            items: items.into(),
        }
    }

    /// Returns the entries, in document order.
    #[must_use]
    pub fn items(&self) -> &[X509DataItem] {
        &self.items
    }

    /// Returns an iterator over the entries, in document order.
    pub fn iter(&self) -> slice::Iter<'_, X509DataItem> {
        self.items.iter()
    }

    /// Returns a mutable iterator over the entries in document order.
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, X509DataItem> {
        self.items.iter_mut()
    }
}
