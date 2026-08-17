#[cfg(feature = "readwrite-dom")]
use alloc::string::String;

use super::{Context, Error, Limits};
use crate::dom::{ElementRef, Navigator};
#[cfg(feature = "readwrite-dom")]
use crate::{
    XmlName,
    dom::{Document, ElementMut, NodeMut},
};

/// A Rust type that the library can write as an element of an editable document or as XML text.
///
/// With the `derive` feature, write `#[derive(ToXmlElement)]` on a struct or an enum.
/// Implement the trait by hand only when you need a custom XML shape.
///
/// Pick the method that fits your output:
///
/// - [`Self::to_xml_element_string`] returns the element as a `String`, without an XML declaration.
/// - [`Self::to_xml_document`] returns a new editable [`Document`] with the value as its root element.
/// - [`Self::append_xml_element`] adds the value as a child element of a node in an existing document.
/// - [`Self::write_xml_element`] appends the element text to a `String` that you own.
///
/// Each method takes the element name as an [`XmlName`] that you supply at run time.
/// For [`Self::to_xml_element_string`] and [`Self::to_xml_document`], each `ROOT_*` constant that is not `None` overrides the matching part of that name.
/// The other parts come from the name that you supply.
/// The append and write methods use the supplied name without overrides.
/// An appended element borrows its parent node, not the Rust value.
///
/// # Examples
///
/// The name can have a namespace and a prefix:
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlElement, ToXmlElement};
///
/// let local = String::from("total");
/// let namespace = String::from("urn:invoice");
/// let name = XmlName {
///     local: &local,
///     namespace: Some(&namespace),
///     prefix: Some("i"),
/// };
/// let xml = 42u32.to_xml_element_string(name)?;
/// assert!(xml.contains("<i:total"));
/// assert!(xml.contains("urn:invoice"));
/// assert_eq!(u32::from_xml(&xml)?, 42);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[cfg(feature = "readwrite-dom")]
pub trait ToXmlElement {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// The local name that replaces the supplied root local name, or `None` to keep it.
    ///
    /// The derive sets it from a container `rename`.
    const ROOT_LOCAL: Option<&'static str> = None;
    /// The namespace URI that replaces the supplied root namespace, or `None` to keep it.
    const ROOT_NAMESPACE: Option<&'static str> = None;
    /// The namespace prefix that replaces the supplied root prefix, or `None` to keep it.
    const ROOT_PREFIX: Option<&'static str> = None;

    /// Creates a new editable document with the value as its root element, with the default [`Limits`].
    ///
    /// The `ROOT_*` constants override parts of `root`, as the trait documentation describes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlElement;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let document = vec![3_u32, 4].to_xml_document(XmlName::new("scores"))?;
    /// let root = document.document_element().ok_or("missing root")?;
    /// assert_eq!(root.local_name(), "scores");
    /// assert!(document.to_xml_string()?.ends_with("<scores><item>3</item><item>4</item></scores>"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first document, conversion, or limit error.
    fn to_xml_document(&self, root: XmlName<'_>) -> Result<Document, Error> {
        self.to_xml_document_with_limits(root, Limits::default())
    }

    /// Creates a new editable document with the value as its root element, with the limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the first document, conversion, or limit error.
    fn to_xml_document_with_limits(
        &self,
        root: XmlName<'_>,
        limits: Limits,
    ) -> Result<Document, Error> {
        let mut doc = Document::new()?;
        self.append_xml_element_with_context(
            &mut doc.root_mut().into_node(),
            XmlName {
                local: Self::ROOT_LOCAL.unwrap_or(root.local),
                namespace: Self::ROOT_NAMESPACE.or(root.namespace),
                prefix: Self::ROOT_PREFIX.or(root.prefix),
            },
            &mut Context::new(limits),
        )?;
        Ok(doc)
    }

    /// Appends the value as the last child element of `parent`, with the default [`Limits`].
    ///
    /// The method uses `name` as it is. The `ROOT_*` overrides do not apply.
    /// The returned element borrows `parent`, so you can continue to edit the new element.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlElement;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut document = Document::parse(StringEventReader::from_str("<order/>"))?;
    /// let order = document.document_element_handle().ok_or("missing order")?.as_node();
    /// 5_u32.append_xml_element(&mut document.edit(order)?, XmlName::new("quantity"))?;
    /// assert!(document.to_xml_string()?.ends_with("<order><quantity>5</quantity></order>"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first document, conversion, or limit error.
    /// The method does not remove the content that it appended before the error.
    fn append_xml_element<'a>(
        &self,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
    ) -> Result<ElementMut<'a>, Error> {
        self.append_xml_element_with_context(parent, name, &mut Context::new(Limits::default()))
    }

    /// Appends the value as the last child element of `parent`, with the limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the first document, conversion, or limit error.
    /// The method does not remove the content that it appended before the error.
    fn append_xml_element_with_limits<'a>(
        &self,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        limits: Limits,
    ) -> Result<ElementMut<'a>, Error> {
        self.append_xml_element_with_context(parent, name, &mut Context::new(limits))
    }

    /// Appends the value as the last child element of `parent`, as part of a larger mapping.
    ///
    /// A manual implementation must supply this method. The other append and document methods call it.
    /// The [`Context`] carries the limits of the whole mapping.
    /// An implementation must call [`Context::enter_element`] and check collection lengths before it allocates.
    ///
    /// # Errors
    ///
    /// Returns a document, conversion, or limit error, with the path of the failed field.
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<ElementMut<'a>, Error>;

    /// Writes the value as one element to a new `String`, with the default [`Limits`].
    ///
    /// The output has no XML declaration. The method builds no document tree.
    /// The `ROOT_*` constants override parts of `root`, as the trait documentation describes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlElement;
    ///
    /// let xml = "Fish & Chips".to_xml_element_string(XmlName::new("dish"))?;
    /// assert_eq!(xml, "<dish>Fish &amp; Chips</dish>");
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first formatting, name, or limit error.
    fn to_xml_element_string(&self, root: XmlName<'_>) -> Result<String, Error> {
        self.to_xml_element_string_with_limits(root, Limits::default())
    }

    /// Writes the value as one element to a new `String`, with the limits that you supply.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::{Error, Limit, Limits, ToXmlElement};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let limits = Limits::default().with_scalar_bytes(4);
    /// let result = "too long".to_xml_element_string_with_limits(XmlName::new("code"), limits);
    /// let error = result.err().ok_or("the limit did not stop the text")?;
    /// assert!(matches!(error.cause(), Error::LimitExceeded { limit: Limit::ScalarBytes, .. }));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first formatting, name, or limit error.
    fn to_xml_element_string_with_limits(
        &self,
        root: XmlName<'_>,
        limits: Limits,
    ) -> Result<String, Error> {
        let mut out = String::new();
        self.write_xml_element_with_context(
            XmlName {
                local: Self::ROOT_LOCAL.unwrap_or(root.local),
                namespace: Self::ROOT_NAMESPACE.or(root.namespace),
                prefix: Self::ROOT_PREFIX.or(root.prefix),
            },
            &mut out,
            &mut Context::new(limits),
        )?;
        Ok(out)
    }

    /// Appends the element text to the end of `out`, with the default [`Limits`].
    ///
    /// The method uses `name` as it is. The `ROOT_*` overrides do not apply.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlElement;
    ///
    /// let mut out = String::from("<point>");
    /// 3_i32.write_xml_element(XmlName::new("x"), &mut out)?;
    /// (-1_i32).write_xml_element(XmlName::new("y"), &mut out)?;
    /// out.push_str("</point>");
    /// assert_eq!(out, "<point><x>3</x><y>-1</y></point>");
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first formatting, name, or limit error.
    /// The method does not remove the text that it appended before the error.
    fn write_xml_element(&self, name: XmlName<'_>, out: &mut String) -> Result<(), Error> {
        self.write_xml_element_with_context(name, out, &mut Context::new(Limits::default()))
    }

    /// Appends the element text to the end of `out`, with the limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns the first formatting, name, or limit error.
    /// The method does not remove the text that it appended before the error.
    fn write_xml_element_with_limits(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        limits: Limits,
    ) -> Result<(), Error> {
        self.write_xml_element_with_context(name, out, &mut Context::new(limits))
    }

    /// Appends the element text to the end of `out`, as part of a larger mapping.
    ///
    /// A manual implementation must supply this method. The other string methods call it.
    /// Use [`Context::write_text`] and [`Context::write_attribute`] to escape text.
    ///
    /// # Errors
    ///
    /// Returns a formatting, name, or limit error, with the path of the failed field.
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error>;
}

/// A Rust type that the library can read from XML text or from an element of a document.
///
/// With the `derive` feature, write `#[derive(FromXmlElement)]` on a struct or an enum.
/// Implement the trait by hand only when you need a custom XML shape.
///
/// Pick the method that fits your input:
///
/// - `from_xml` parses a complete UTF-8 string into a temporary document, then reads its root element.
/// - [`Self::from_xml_element`] reads an element of a document that you already have.
/// - [`Self::from_xml_element_with_context`] reads an element as part of a larger mapping.
///
/// The `from_xml` methods need the `readwrite-dom` or `readonly-dom` feature.
/// With `readwrite-dom`, they parse into an editable document. Otherwise, they parse into a read-only document.
/// Only the `from_xml` methods check the root name against [`Self::ROOT_LOCAL`] and [`Self::ROOT_NAMESPACE`].
/// [`Self::from_xml_element`] does not copy the document and does not check the root name.
/// The result owns its values. For fields that borrow from the document, use [`FromXmlElementBorrowed`](super::FromXmlElementBorrowed).
///
/// # Examples
///
/// A manual implementation reads two attributes.
/// It calls [`Context::enter_element`] and [`Context::leave_element`], so the depth limit applies:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))] {
/// use exemel::dom::{ElementRef, Navigator};
/// use exemel::serialization::{Context, Error, FromXmlElement};
///
/// #[derive(Debug, PartialEq)]
/// struct Size {
///     width: u32,
///     height: u32,
/// }
///
/// impl FromXmlElement for Size {
///     const ROOT_LOCAL: Option<&'static str> = Some("size");
///
///     fn from_xml_element_with_context<S: Navigator + ?Sized>(
///         elem: ElementRef<'_, S>,
///         context: &mut Context,
///     ) -> Result<Self, Error> {
///         context.enter_element()?;
///         let number = |name: &str| -> Result<u32, Error> {
///             let text = elem.attribute(name).ok_or_else(|| Error::MissingField(name.into()))?;
///             text.parse().map_err(Error::custom)
///         };
///         let size = number("width").and_then(|width| Ok(Size { width, height: number("height")? }));
///         context.leave_element();
///         size
///     }
/// }
///
/// assert_eq!(Size::from_xml(r#"<size width="640" height="480"/>"#)?, Size { width: 640, height: 480 });
/// assert!(Size::from_xml(r#"<size width="640"/>"#).is_err());
/// assert!(Size::from_xml(r#"<area width="1" height="1"/>"#).is_err());
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait FromXmlElement: Sized {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// The local name that the root element must have, or `None` to accept any name.
    ///
    /// Only the `from_xml` methods check it. The derive sets it from a container `rename`.
    const ROOT_LOCAL: Option<&'static str> = None;
    /// The namespace URI that the root element must have, or `None` to accept any namespace.
    ///
    /// Only the `from_xml` methods check it.
    const ROOT_NAMESPACE: Option<&'static str> = None;

    /// Parses a complete UTF-8 document and reads its root element, with the default [`Limits`].
    ///
    /// The method uses the default reader options.
    /// For untrusted input, use [`Self::from_xml_with_reader_options`] with hardened options.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlElement;
    ///
    /// let ports = Vec::<u16>::from_xml("<ports><item>80</item><item>443</item></ports>")?;
    /// assert_eq!(ports, [80, 443]);
    /// assert!(u16::from_xml("<port>http</port>").is_err());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the parser error unchanged in [`Error::Parse`].
    /// Also returns a mapping or limit error, or an error if the root name does not match.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn from_xml(xml: impl AsRef<str>) -> Result<Self, Error> {
        Self::from_xml_with_limits(xml, Limits::default())
    }

    /// Parses a complete UTF-8 document and reads its root element, with the limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns a parser, root name, conversion, or limit error.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn from_xml_with_limits(xml: impl AsRef<str>, limits: Limits) -> Result<Self, Error> {
        Self::from_xml_with_reader_options(xml, &crate::stream::ReaderOptions::default(), limits)
    }

    /// Parses a complete UTF-8 document with the reader options and limits that you supply.
    ///
    /// For untrusted input, use [`crate::stream::ReaderOptions::hardened`]. It prohibits DTDs.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{FromXmlElement, Limits};
    /// use exemel::stream::ReaderOptions;
    ///
    /// let hardened = ReaderOptions::hardened();
    /// let limits = Limits::default();
    /// assert_eq!(u8::from_xml_with_reader_options("<n>5</n>", &hardened, limits)?, 5);
    /// let with_dtd = "<!DOCTYPE n [<!ENTITY five '5'>]><n>&five;</n>";
    /// assert!(u8::from_xml_with_reader_options(with_dtd, &hardened, limits).is_err());
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the parser error unchanged in [`Error::Parse`].
    /// Also returns a root name, conversion, or limit error.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn from_xml_with_reader_options(
        xml: impl AsRef<str>,
        options: &crate::stream::ReaderOptions,
        limits: Limits,
    ) -> Result<Self, Error> {
        options.check_normalized()?;
        #[cfg(feature = "readwrite-dom")]
        let doc = if *options == crate::stream::ReaderOptions::default() {
            Document::parse_str_internal(xml.as_ref())?
        } else {
            Document::parse(
                crate::stream::adapters::StringEventReader::from_str_with_options(
                    xml.as_ref(),
                    options,
                ),
            )?
        };
        #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
        let doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str_with_options(
                xml.as_ref(),
                options,
            ),
        )?;
        let elem = doc
            .document_element()
            .expect("non-recovery XML parse produces a document element");
        if Self::ROOT_LOCAL.is_some_and(|local| local != elem.local_name())
            || Self::ROOT_NAMESPACE.is_some_and(|namespace| elem.namespace_uri() != Some(namespace))
        {
            return Err(Error::mapping("unexpected root element"));
        }
        Self::from_xml_element_with_context(elem, &mut Context::new(limits))
    }

    /// Reads a value from one element of a document, with the default [`Limits`].
    ///
    /// The element can belong to an editable document, a read-only document, or another [`Navigator`].
    /// The method does not copy the document, and it does not check the element name.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::serialization::FromXmlElement;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let document = Document::parse(StringEventReader::from_str("<order><qty>3</qty></order>"))?;
    /// let order = document.document_element().ok_or("missing order")?;
    /// let qty = order.as_node().child_elements().next().ok_or("missing qty")?;
    /// assert_eq!(u32::from_xml_element(qty)?, 3);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping or limit error.
    fn from_xml_element<S: Navigator + ?Sized>(elem: ElementRef<'_, S>) -> Result<Self, Error> {
        Self::from_xml_element_with_context(elem, &mut Context::new(Limits::default()))
    }

    /// Reads a value from one element of a document, with the limits that you supply.
    ///
    /// # Errors
    ///
    /// Returns a mapping or limit error.
    fn from_xml_element_with_limits<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        limits: Limits,
    ) -> Result<Self, Error> {
        Self::from_xml_element_with_context(elem, &mut Context::new(limits))
    }

    /// Reads a value from one element, as part of a larger mapping.
    ///
    /// A manual implementation must supply this method. The other methods of the trait call it.
    /// The [`Context`] carries the limits of the whole mapping.
    ///
    /// # Errors
    ///
    /// Returns a mapping or limit error, with the path of the failed field.
    fn from_xml_element_with_context<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error>;
}

#[cfg(all(test, feature = "std", feature = "readwrite-dom"))]
mod tests {
    use super::FromXmlElement;
    use crate::dom::campaign_work::{Work, observe};
    use crate::serialization::Limits;
    use crate::stream::ReaderOptions;

    #[test]
    fn default_reader_options_use_the_native_simple_parser() {
        let limits = Limits::default();
        let (value, work) = observe(|| {
            u32::from_xml_with_reader_options("<r>1</r>", &ReaderOptions::default(), limits)
        });
        assert_eq!(value.expect("default reader options"), 1);
        assert!(
            work.get(&Work::DocumentSimpleFastPath)
                .is_some_and(|&amount| amount > 0)
        );

        let (value, work) = observe(|| {
            u32::from_xml_with_reader_options(
                "<r>1</r>",
                &ReaderOptions::default().with_max_depth(1),
                limits,
            )
        });
        assert_eq!(value.expect("explicit reader options"), 1);
        assert!(
            work.get(&Work::DocumentSimpleFastPath)
                .is_none_or(|&amount| amount == 0)
        );
    }
}
