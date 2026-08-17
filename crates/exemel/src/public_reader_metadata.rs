use alloc::borrow::Cow;

use crate::Interner;
use crate::reader;

/// An attribute that the DTD declares with type `ID`, borrowed from its reader.
///
/// An ID attribute gives an element a name that is unique in the document. A DTD declares one
/// with a line such as `<!ATTLIST book code ID #REQUIRED>`. A reader collects these declarations
/// while it reads the DTD and returns them from its `declared_id_attributes` method. The document
/// models use them to find elements by ID.
///
/// # Examples
///
/// Read the ID declarations of a document:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<!DOCTYPE shelf [<!ATTLIST book code ID #REQUIRED>]><shelf/>"#;
/// let mut reader = StringEventReader::from_str(xml);
/// while let Some(event) = reader.next_event() {
///     event?;
/// }
/// let id = reader.declared_id_attributes().next().ok_or("missing ID declaration")?;
/// assert_eq!(id.element(), "book");
/// assert_eq!(id.attribute(), "code");
/// # Ok(())
/// # }
/// ```
///
/// Describe a declaration yourself:
///
/// ```
/// use exemel::model::DeclaredIdAttribute;
///
/// let id = DeclaredIdAttribute::new("b:book", "b:id");
/// assert_eq!(id.element(), "book");
/// assert_eq!(id.attribute(), "id");
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DeclaredIdAttribute<'a> {
    element: &'a str,
    attribute: &'a str,
    element_qname: &'a str,
    attribute_qname: &'a str,
}

impl<'a> DeclaredIdAttribute<'a> {
    /// Creates an ID declaration from the element and attribute names as the DTD writes them.
    ///
    /// The names can have a prefix, such as `b:book`. [`Self::element`] and [`Self::attribute`]
    /// return the part after the last colon.
    #[must_use]
    pub fn new(element: &'a str, attribute: &'a str) -> Self {
        Self {
            element: element.rsplit_once(':').map_or(element, |(_, local)| local),
            attribute: attribute
                .rsplit_once(':')
                .map_or(attribute, |(_, local)| local),
            element_qname: element,
            attribute_qname: attribute,
        }
    }

    pub(crate) fn from_raw(declaration: reader::DeclaredIdAttribute, names: &'a Interner) -> Self {
        Self {
            element: names.resolve(declaration.element()),
            attribute: names.resolve(declaration.attribute()),
            element_qname: names.resolve(declaration.element_qname()),
            attribute_qname: names.resolve(declaration.attribute_qname()),
        }
    }

    /// Returns the local name of the element.
    #[must_use]
    pub const fn element(&self) -> &'a str {
        self.element
    }

    /// Returns the local name of the attribute.
    #[must_use]
    pub const fn attribute(&self) -> &'a str {
        self.attribute
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) const fn element_qname(&self) -> &'a str {
        self.element_qname
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) const fn attribute_qname(&self) -> &'a str {
        self.attribute_qname
    }
}

/// A default attribute value that the DTD declares, borrowed from its reader.
///
/// A DTD can give an attribute a default value, such as `<!ATTLIST item color CDATA "blue">`.
/// When an element omits the attribute, the default applies. A `#FIXED` default is the only
/// value that the attribute can have. A reader collects these declarations while it reads the
/// DTD and returns them from its `attribute_defaults` method.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str(
///     r#"<!DOCTYPE item [<!ATTLIST item color CDATA "blue">]><item/>"#,
/// );
/// while let Some(event) = reader.next_event() {
///     event?;
/// }
/// let default = reader.attribute_defaults().next().ok_or("missing color default")?;
/// assert_eq!(default.element(), "item");
/// assert_eq!(default.attribute(), "color");
/// assert_eq!(default.value(), "blue");
/// assert!(!default.is_fixed());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct AttributeDefaultDecl<'a> {
    element: &'a str,
    attribute: &'a str,
    value: Cow<'a, str>,
    fixed: bool,
    is_id: bool,
}

impl<'a> AttributeDefaultDecl<'a> {
    /// Creates a default declaration that borrows its names and value.
    ///
    /// The new declaration is not `#FIXED` and does not have type `ID`. To change this, call
    /// [`Self::with_fixed`] and [`Self::with_id`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::AttributeDefaultDecl;
    ///
    /// let decl = AttributeDefaultDecl::new("item", "color", "blue").with_fixed(true);
    /// assert!(decl.is_fixed());
    /// assert!(!decl.is_id());
    /// ```
    #[must_use]
    pub const fn new(element: &'a str, attribute: &'a str, value: &'a str) -> Self {
        Self {
            element,
            attribute,
            value: Cow::Borrowed(value),
            fixed: false,
            is_id: false,
        }
    }

    /// Returns the declaration with the `#FIXED` flag set to `fixed`.
    #[must_use]
    pub const fn with_fixed(mut self, fixed: bool) -> Self {
        self.fixed = fixed;
        self
    }

    /// Returns the declaration with the `ID` type flag set to `is_id`.
    #[must_use]
    pub const fn with_id(mut self, is_id: bool) -> Self {
        self.is_id = is_id;
        self
    }

    pub(crate) fn from_raw(
        declaration: reader::AttributeDefaultDecl<'a>,
        names: &'a Interner,
    ) -> Self {
        Self {
            element: names.resolve(declaration.element()),
            attribute: names.resolve(declaration.attribute()),
            fixed: declaration.is_fixed(),
            is_id: declaration.is_id(),
            value: declaration.into_value(),
        }
    }

    /// Returns the local name of the element.
    #[must_use]
    pub const fn element(&self) -> &'a str {
        self.element
    }

    /// Returns the local name of the attribute.
    #[must_use]
    pub const fn attribute(&self) -> &'a str {
        self.attribute
    }

    /// Returns the default value after attribute-value normalization.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Returns whether the declaration uses `#FIXED`.
    #[must_use]
    pub const fn is_fixed(&self) -> bool {
        self.fixed
    }

    /// Returns whether the declaration has type `ID`.
    #[must_use]
    pub const fn is_id(&self) -> bool {
        self.is_id
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dec10_prefixed_id_declarations_preserve_qualified_and_local_names() {
        let id = super::DeclaredIdAttribute::new("px:book", "px:identifier");
        assert_eq!(id.element(), "book");
        assert_eq!(id.attribute(), "identifier");
        #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
        {
            assert_eq!(id.element_qname(), "px:book");
            assert_eq!(id.attribute_qname(), "px:identifier");
        }
    }
}
