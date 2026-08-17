use super::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1, C14N_1_1_COMMENTS, C14N_EXCLUSIVE,
    C14N_EXCLUSIVE_COMMENTS,
};
use crate::c14n::CanonicalizationMode;
use crate::{Error, Position};
use core::fmt;

/// A canonicalization algorithm that a signature can name.
///
/// Canonicalization puts XML into a standard byte form before a digest or a signature.
/// A method combines a [`CanonicalizationMode`] with a comment rule.
/// It does not hold extra parameters, such as an inclusive prefix list.
/// `CanonicalizationMethod::try_from` reads the six supported algorithm URIs, and [`Self::as_str`]
/// gives the URI back.
///
/// # Examples
///
/// ```
/// use exemel::c14n::CanonicalizationMode;
/// use exemel::dsig::CanonicalizationMethod;
///
/// let method = CanonicalizationMethod::from_mode(CanonicalizationMode::Exclusive).with_comments(true);
/// assert_eq!(method, CanonicalizationMethod::ExclusiveComments);
/// assert!(method.comments());
/// assert_eq!(method.mode(), CanonicalizationMode::Exclusive);
/// assert_eq!(CanonicalizationMethod::try_from(method.as_str())?, method);
/// assert!(CanonicalizationMethod::try_from("urn:example:c14n").is_err());
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanonicalizationMethod {
    /// Inclusive Canonical XML 1.0.
    C14n10,
    /// Inclusive Canonical XML 1.0 with comments.
    C14n10Comments,
    /// Inclusive Canonical XML 1.1.
    C14n11,
    /// Inclusive Canonical XML 1.1 with comments.
    C14n11Comments,
    /// Exclusive Canonical XML 1.0.
    Exclusive,
    /// Exclusive Canonical XML 1.0 with comments.
    ExclusiveComments,
}

impl CanonicalizationMethod {
    /// Returns the method for a canonicalization mode, without comments.
    ///
    /// Use [`Self::with_comments`] to select the method that keeps comments.
    #[must_use]
    pub const fn from_mode(mode: CanonicalizationMode) -> Self {
        match mode {
            CanonicalizationMode::InclusiveXml10 => Self::C14n10,
            CanonicalizationMode::InclusiveXml11 => Self::C14n11,
            CanonicalizationMode::Exclusive => Self::Exclusive,
        }
    }

    /// Returns the method with the same mode that keeps comments or removes them.
    #[must_use]
    pub const fn with_comments(self, comments: bool) -> Self {
        match (self.mode(), comments) {
            (CanonicalizationMode::InclusiveXml10, false) => Self::C14n10,
            (CanonicalizationMode::InclusiveXml10, true) => Self::C14n10Comments,
            (CanonicalizationMode::InclusiveXml11, false) => Self::C14n11,
            (CanonicalizationMode::InclusiveXml11, true) => Self::C14n11Comments,
            (CanonicalizationMode::Exclusive, false) => Self::Exclusive,
            (CanonicalizationMode::Exclusive, true) => Self::ExclusiveComments,
        }
    }

    /// Returns the canonicalization mode, without the comment rule.
    #[must_use]
    pub const fn mode(self) -> CanonicalizationMode {
        match self {
            Self::C14n10 | Self::C14n10Comments => CanonicalizationMode::InclusiveXml10,
            Self::C14n11 | Self::C14n11Comments => CanonicalizationMode::InclusiveXml11,
            Self::Exclusive | Self::ExclusiveComments => CanonicalizationMode::Exclusive,
        }
    }

    /// Returns `true` if this method keeps comments.
    #[must_use]
    pub const fn comments(self) -> bool {
        matches!(
            self,
            Self::C14n10Comments | Self::C14n11Comments | Self::ExclusiveComments
        )
    }

    /// Returns the algorithm URI that the signature contains.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::C14n10 => C14N_1_0,
            Self::C14n10Comments => C14N_1_0_COMMENTS,
            Self::C14n11 => C14N_1_1,
            Self::C14n11Comments => C14N_1_1_COMMENTS,
            Self::Exclusive => C14N_EXCLUSIVE,
            Self::ExclusiveComments => C14N_EXCLUSIVE_COMMENTS,
        }
    }
}

impl TryFrom<&str> for CanonicalizationMethod {
    type Error = Error;

    /// Returns the method for a supported canonicalization algorithm URI.
    ///
    /// # Errors
    ///
    /// Returns an error if the URI is not one of the six supported algorithms.
    fn try_from(uri: &str) -> Result<Self, Self::Error> {
        match uri {
            C14N_1_0 => Ok(Self::C14n10),
            C14N_1_0_COMMENTS => Ok(Self::C14n10Comments),
            C14N_1_1 => Ok(Self::C14n11),
            C14N_1_1_COMMENTS => Ok(Self::C14n11Comments),
            C14N_EXCLUSIVE => Ok(Self::Exclusive),
            C14N_EXCLUSIVE_COMMENTS => Ok(Self::ExclusiveComments),
            _ => Err(Error::unsupported_feature(Position::START)
                .with_context("unsupported canonicalization algorithm")),
        }
    }
}

impl AsRef<str> for CanonicalizationMethod {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CanonicalizationMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
