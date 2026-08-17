use super::DefaultNavigator;
use alloc::borrow::Cow;
use alloc::string::String;
use core::borrow::Borrow;
use core::fmt;
use core::hash::{Hash, Hasher};

use super::NodeSource;
#[cfg(feature = "readwrite-dom")]
use super::node_name::validate_name;
use super::typed_node_refs::reference_conversions;
use super::{AttributeHandle, ElementRef, Navigator, NodeAccessError, NodeRef};
use crate::NodeKind;
use crate::public_names::{ExpandedName, QName};

/// A shared reference to one attribute of an element.
///
/// An `AttributeRef` is a [`NodeRef`] that is known to be an attribute. It adds the methods for the
/// attribute name, value, and owner element. It dereferences to [`NodeRef`]. Get one from
/// [`ElementRef::attributes`] or [`NodeRef::as_attribute`]. Namespace declarations (`xmlns`
/// attributes) are namespace nodes, not attributes.
///
/// An attribute without a prefix has no namespace. The default namespace of the element does not
/// apply to it. Use [`Self::handle`] to keep the attribute after the reference ends.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     r#"<book xmlns="urn:books" xmlns:x="urn:x" lang="en" x:id="b1"/>"#,
/// ))?;
/// let book = doc.document_element().ok_or("missing book")?;
/// let attributes: Vec<_> = book.attributes().collect();
/// assert_eq!(attributes.len(), 2);
///
/// // The default namespace does not apply to `lang`.
/// assert_eq!(attributes[0].local_name(), "lang");
/// assert_eq!(attributes[0].namespace_uri(), None);
/// assert_eq!(attributes[0].value(), "en");
///
/// assert_eq!(attributes[1].qname().prefix, Some("x"));
/// assert_eq!(attributes[1].namespace_uri(), Some("urn:x"));
/// assert_eq!(attributes[1].owner().map(|owner| owner.local_name()), Some("book"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
pub struct AttributeRef<'a, S: ?Sized = DefaultNavigator<'a>> {
    node: NodeRef<'a, S>,
}

reference_conversions!(AttributeRef, as_attribute, Attribute);

impl<S: ?Sized> Copy for AttributeRef<'_, S> {}

impl<S: ?Sized> Clone for AttributeRef<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Navigator + ?Sized> PartialEq for AttributeRef<'_, S> {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl<S: Navigator + ?Sized> Eq for AttributeRef<'_, S> {}

impl<S: Navigator + ?Sized> Hash for AttributeRef<'_, S> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state);
    }
}

impl<S: Navigator + ?Sized> fmt::Debug for AttributeRef<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("AttributeRef").field(&self.node).finish()
    }
}

impl<'a, S: Navigator + ?Sized> AttributeRef<'a, S> {
    #[cfg(feature = "readwrite-dom")]
    pub(crate) fn new(node: NodeRef<'a, S>) -> Self {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 77094bbdcfb3: This private constructor receives only stored attribute nodes from checked native DOM accessors; their names have already been validated.")]
        validate_name(node).expect("stored attribute has a valid name");
        Self::from_validated(node)
    }

    pub(super) fn from_validated(node: NodeRef<'a, S>) -> Self {
        Self { node }
    }

    /// Returns the [`AttributeHandle`] of this attribute.
    ///
    /// The handle borrows nothing. Keep it to find the attribute again after the reference ends.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<item id="7"/>"#))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let handle = item.first_attribute().ok_or("missing attribute")?.handle();
    /// assert_eq!(doc.resolve_attribute(handle)?.value(), "7");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn handle(self) -> AttributeHandle {
        AttributeHandle::new(self.node.handle())
    }

    /// Returns this attribute as a [`NodeRef`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::model::NodeKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<item id="7"/>"#))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let node = item.first_attribute().ok_or("missing attribute")?.as_node();
    /// assert_eq!(node.kind(), NodeKind::Attribute);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn as_node(self) -> NodeRef<'a, S> {
        self.node
    }

    /// Returns the local name of this attribute, without a prefix.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<item xmlns:x="urn:x" x:id="7"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.first_attribute().map(|a| a.local_name()), Some("id"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn local_name(self) -> &'a str {
        self.node
            .document()
            .interner()
            .resolve(self.raw_expanded_name().local)
    }

    /// Returns the name of this attribute as written, with its prefix.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::model::QName;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<item xmlns:x="urn:x" x:id="7"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let attribute = item.first_attribute().ok_or("missing attribute")?;
    /// assert_eq!(attribute.qname(), QName::prefixed("x", "id"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if the document removes the name of the attribute while this reference exists. Native
    /// documents never do this. A custom [`NodeProvider`](super::NodeProvider) can.
    #[must_use]
    pub fn qname(self) -> QName<'a> {
        self.node.qname().expect("attribute has a validated name")
    }

    pub(crate) fn raw_qname(self) -> crate::QName {
        self.node
            .raw_qname()
            .expect("attribute has a validated name")
    }

    /// Returns the namespace URI and the local name of this attribute.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::model::ExpandedName;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<item xmlns:x="urn:x" x:id="7"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let attribute = item.first_attribute().ok_or("missing attribute")?;
    /// assert_eq!(attribute.expanded_name(), ExpandedName::new(Some("urn:x"), "id"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if the document removes the name of the attribute while this reference exists. Native
    /// documents never do this. A custom [`NodeProvider`](super::NodeProvider) can.
    #[must_use]
    pub fn expanded_name(self) -> ExpandedName<'a> {
        self.node
            .expanded_name()
            .expect("attribute has a validated name")
    }

    pub(crate) fn raw_expanded_name(self) -> crate::ExpandedName {
        self.node
            .raw_expanded_name()
            .expect("attribute has a validated name")
    }

    /// Returns the name of this attribute as written, as a new `String`.
    ///
    /// The text is `prefix:local`, or only the local name if there is no prefix.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<item xmlns:x="urn:x" x:id="7"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.first_attribute().map(|a| a.display_name()).as_deref(), Some("x:id"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn display_name(self) -> String {
        self.raw_qname()
            .to_display_string(self.node.document().interner())
    }

    /// Returns the namespace URI of this attribute, or `None` if the attribute has no prefix.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<item xmlns="urn:default" xmlns:x="urn:x" x:id="7" kind="a"/>"#,
    /// ))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let uris: Vec<Option<&str>> = item.attributes().map(|a| a.namespace_uri()).collect();
    /// assert_eq!(uris, [Some("urn:x"), None]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_uri(self) -> Option<&'a str> {
        self.raw_expanded_name()
            .namespace
            .map(|atom| self.node.document().interner().resolve(atom))
    }

    /// Returns the value of this attribute.
    ///
    /// The value contains no character or entity references, because the parser replaces them.
    /// Native documents return borrowed text. A custom [`NodeProvider`](super::NodeProvider) can
    /// return owned text.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<item note="a &amp; b"/>"#))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.first_attribute().map(|a| a.value()).as_deref(), Some("a & b"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn value(self) -> Cow<'a, str> {
        self.node.string_value()
    }

    /// Returns the element that holds this attribute.
    ///
    /// The result is `None` for a detached attribute.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(r#"<item id="7"/>"#))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let attribute = item.first_attribute().ok_or("missing attribute")?;
    /// assert_eq!(attribute.owner(), Some(item));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn owner(self) -> Option<ElementRef<'a, S>> {
        self.node.parent().and_then(NodeRef::as_element)
    }
}
