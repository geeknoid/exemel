//! The [`Atom`] handle and well-known namespace constants.

use crate::nonmax::NonMaxU32;

/// A small integer identifier for a string in one interner.
///
/// Use an atom only with the [`Interner`](crate::model::Interner) that created it.
/// The same atom value can refer to different strings in different interners.
/// To compare names from separate documents, resolve each name with its own interner.
///
/// See the [interning example](crate::model::Interner) for creating and resolving atoms.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Atom(NonMaxU32);

impl Atom {
    /// The raw index of this atom.
    #[must_use]
    pub(crate) const fn index(self) -> u32 {
        self.0.get()
    }

    /// Create an atom from a raw interner index.
    pub(super) const fn from_index(index: u32) -> Self {
        Self(NonMaxU32::from_index(index))
    }
}

/// Reserved names with the same atom values in every [`Interner`](crate::model::Interner).
///
/// See the [interning example](crate::model::Interner) for the string-to-atom mapping.
impl Atom {
    /// The empty string `""`.
    pub(crate) const EMPTY: Self = Self::from_index(0);
    /// The `xml` prefix.
    pub(crate) const XML: Self = Self::from_index(1);
    /// The `xmlns` prefix.
    pub(crate) const XMLNS: Self = Self::from_index(2);
    /// The XML namespace URI.
    pub(crate) const XML_NS_URI: Self = Self::from_index(3);
    /// The xmlns namespace URI.
    pub(crate) const XMLNS_NS_URI: Self = Self::from_index(4);
}

/// The reserved XML namespace URI (`xml:` prefix).
pub(crate) const XML_NS_URI: &str = "http://www.w3.org/XML/1998/namespace";
/// The reserved xmlns namespace URI.
pub(crate) const XMLNS_NS_URI: &str = "http://www.w3.org/2000/xmlns/";
