//! Reader type `AttributeDefaultDecl`.

use crate::Atom;
use alloc::borrow::Cow;

/// A default attribute declaration from an internal-subset ATTLIST.
///
/// After reading a DTD, you can inspect declared defaults and ID types.
/// Public declaration views expose borrowed names:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<!DOCTYPE item [
///   <!ATTLIST item id ID #IMPLIED color CDATA "blue">
/// ]><item id="x"/>"#;
/// let mut reader = StringEventReader::from_str(xml);
/// while let Some(event) = reader.next_event() {
///     event?;
/// }
/// let default = reader.attribute_defaults().next().expect("color default");
/// assert_eq!(default.attribute(), "color");
/// assert_eq!(default.value(), "blue");
/// let id = reader.declared_id_attributes().next().expect("ID declaration");
/// assert_eq!(id.attribute(), "id");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct AttributeDefaultDecl<'a> {
    element: Atom,
    attribute: Atom,
    value: Cow<'a, str>,
    fixed: bool,
    is_id: bool,
}

impl<'a> AttributeDefaultDecl<'a> {
    pub(crate) fn into_value(self) -> Cow<'a, str> {
        self.value
    }
    pub(super) fn new(
        element: Atom,
        attribute: Atom,
        value: &'a str,
        fixed: bool,
        is_id: bool,
    ) -> Self {
        Self {
            element,
            attribute,
            value: Cow::Borrowed(value),
            fixed,
            is_id,
        }
    }

    /// The element local-name atom, resolved with the reader's interner.
    #[must_use]
    pub(crate) const fn element(&self) -> Atom {
        self.element
    }

    /// The attribute local-name atom, resolved with the reader's interner.
    #[must_use]
    pub(crate) const fn attribute(&self) -> Atom {
        self.attribute
    }

    /// Whether the declaration used `#FIXED`.
    #[must_use]
    pub(crate) const fn is_fixed(&self) -> bool {
        self.fixed
    }

    /// Whether the attribute type was `ID`.
    #[must_use]
    pub(crate) const fn is_id(&self) -> bool {
        self.is_id
    }
}
