//! Choose how to process document type definitions (DTDs).

/// How the reader treats a `<!DOCTYPE>` declaration and its DTD.
///
/// A DTD (document type definition) declares entities, default attribute values, ID attributes,
/// and the allowed structure of elements. The policy controls whether a document can contain a
/// DTD and which DTD rules the reader applies. Select it with
/// [`ReaderOptions::with_dtd`](crate::stream::ReaderOptions::with_dtd).
///
/// In every mode, the reader never fetches an external DTD, entity, or URI on its own. If the
/// reader makes resource requests, it asks the caller for the external subset (the DTD part
/// in another file) and for external entities. The caller decides what to load.
///
/// [`ReaderOptions::hardened`](crate::stream::ReaderOptions::hardened) selects
/// [`DtdPolicy::Prohibit`] for untrusted input.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::stream::{DtdPolicy, ReaderOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<!DOCTYPE list [<!ELEMENT list (item)*>]><list><note/></list>"#;
/// let read = |policy| {
///     let options = ReaderOptions::new().with_dtd(policy);
///     let mut reader = StringEventReader::from_str_with_options(xml, &options);
///     let mut failure = None;
///     while let Some(event) = reader.next_event() {
///         failure = event.err().or(failure);
///     }
///     failure
/// };
///
/// assert_eq!(ReaderOptions::new().dtd(), DtdPolicy::Parse);
/// assert!(read(DtdPolicy::Parse).is_none());
/// assert!(read(DtdPolicy::Validate).is_some());
/// let prohibited = read(DtdPolicy::Prohibit).ok_or("the reader accepted the DTD")?;
/// assert!(prohibited.is_dtd_prohibited());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DtdPolicy {
    /// Read the DTD for entities, ID attributes, and default attribute values.
    ///
    /// This is the default. The reader reads the internal subset. It also reads the external
    /// subset if the caller answers the resource request for it. It does not check the
    /// document against the element and attribute declarations.
    #[default]
    Parse,
    /// Reject any document that contains a `<!DOCTYPE>` declaration.
    ///
    /// The error is [`Error::dtd_prohibited`](crate::Error::dtd_prohibited).
    Prohibit,
    /// Read the DTD and reject a document that breaks an XML validity rule.
    ///
    /// The reader reads the internal subset. It also reads the external subset if the caller
    /// answers the resource request for it. The reader enforces the validity rules for the root
    /// element type, element content models, attribute declarations, and `ID` and `IDREF`
    /// references.
    Validate,
}

#[cfg(all(
    feature = "xinclude",
    any(test, feature = "readwrite-dom", feature = "readonly-dom")
))]
impl DtdPolicy {
    /// Returns the stricter of `self` and `other` (`Prohibit > Validate > Parse`).
    pub(crate) const fn restrict_with(self, other: Self) -> Self {
        match (self, other) {
            (Self::Prohibit, _) | (_, Self::Prohibit) => Self::Prohibit,
            (Self::Validate, _) | (_, Self::Validate) => Self::Validate,
            (Self::Parse, Self::Parse) => Self::Parse,
        }
    }
}

#[cfg(all(test, feature = "xinclude"))]
mod tests {
    use super::DtdPolicy;

    #[test]
    fn restrict_with_picks_the_stricter_policy() {
        assert_eq!(
            DtdPolicy::Parse.restrict_with(DtdPolicy::Parse),
            DtdPolicy::Parse
        );
        assert_eq!(
            DtdPolicy::Validate.restrict_with(DtdPolicy::Parse),
            DtdPolicy::Validate
        );
        assert_eq!(
            DtdPolicy::Parse.restrict_with(DtdPolicy::Validate),
            DtdPolicy::Validate
        );
        assert_eq!(
            DtdPolicy::Validate.restrict_with(DtdPolicy::Validate),
            DtdPolicy::Validate
        );
        assert_eq!(
            DtdPolicy::Prohibit.restrict_with(DtdPolicy::Validate),
            DtdPolicy::Prohibit
        );
        assert_eq!(
            DtdPolicy::Validate.restrict_with(DtdPolicy::Prohibit),
            DtdPolicy::Prohibit
        );
    }
}
