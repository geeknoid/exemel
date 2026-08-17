use super::DefaultNavigator;
use crate::dom::NodeSource;
use alloc::borrow::Cow;
use alloc::string::String;
use core::borrow::Borrow;
use core::fmt;
use core::hash::{Hash, Hasher};

use crate::NodeKind;
use crate::public_names::{ExpandedName, QName};
use crate::serialization::{FromXmlValue, ParseValueError};

use super::attribute_refs::AttributeRefs;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use super::node_name::validate_name;
use super::typed_node_refs::reference_conversions;
use super::{
    AttributeRef, ElementHandle, Events, NamespaceRef, Navigator, NodeAccessError, NodeRef,
};

/// A shared reference to one element of a document.
///
/// An `ElementRef` is a [`NodeRef`] that is known to be an element. It adds the methods for element
/// names, attributes, and namespaces. It dereferences to [`NodeRef`], so all navigation methods of
/// [`NodeRef`] also work on it. Get one from `document_element`, from [`NodeRef::as_element`], or
/// from [`NodeRef::child_elements`] and the other element iterators.
///
/// An element has two kinds of names. The qualified name is the name as written, with its prefix,
/// such as `b:book`. The expanded name is the namespace URI and the local name, without the prefix.
/// Two documents can use different prefixes for the same namespace. So compare expanded names, and
/// look up attributes by namespace URI.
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
///     r#"<b:book xmlns:b="urn:books" id="local" b:id="namespaced"/>"#,
/// ))?;
/// let book = doc.document_element().ok_or("missing book")?;
/// assert_eq!(book.local_name(), "book");
/// assert_eq!(book.display_name(), "b:book");
/// assert_eq!(book.namespace_uri(), Some("urn:books"));
/// assert_eq!(book.attribute("id").as_deref(), Some("local"));
/// assert_eq!(book.attribute_ns(Some("urn:books"), "id").as_deref(), Some("namespaced"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// An element lookup does not return an attribute reference:
///
/// ```compile_fail,E0308
/// use exemel::dom::{AttributeRef, Document};
/// let doc = Document::new().unwrap();
/// let attribute: Option<AttributeRef<'_>> = doc.element_by_id("id");
/// ```
///
/// An attribute reference cannot go where an element reference is expected:
///
/// ```compile_fail,E0308
/// use exemel::dom::{AttributeRef, ElementRef};
/// fn element_name(element: ElementRef<'_>) -> &str { element.local_name() }
/// fn wrong(attribute: AttributeRef<'_>) { element_name(attribute); }
/// ```
///
/// Attribute and namespace methods are only on elements, not on other nodes or on attributes:
///
/// ```compile_fail,E0599
/// use exemel::dom::NodeRef;
/// fn wrong(node: NodeRef<'_>) { node.first_attribute(); }
/// ```
///
/// ```compile_fail,E0599
/// use exemel::dom::AttributeRef;
/// fn wrong(attribute: AttributeRef<'_>) { attribute.default_namespace(); }
/// ```
pub struct ElementRef<'a, S: ?Sized = DefaultNavigator<'a>> {
    node: NodeRef<'a, S>,
}

reference_conversions!(ElementRef, as_element, Element);

impl<S: ?Sized> Copy for ElementRef<'_, S> {}

impl<S: ?Sized> Clone for ElementRef<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Navigator + ?Sized> PartialEq for ElementRef<'_, S> {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl<S: Navigator + ?Sized> Eq for ElementRef<'_, S> {}

impl<S: Navigator + ?Sized> Hash for ElementRef<'_, S> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state);
    }
}

impl<S: Navigator + ?Sized> fmt::Debug for ElementRef<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ElementRef").field(&self.node).finish()
    }
}

impl<'a, S: Navigator + ?Sized> ElementRef<'a, S> {
    /// Returns a reader of the XML events for this element and its descendants.
    ///
    /// The events start with the start tag of this element and end with its end tag. There are no
    /// document start and end events. The first start tag declares the namespaces from the
    /// ancestors that the subtree needs, so the events make sense without the rest of the document.
    /// Event text borrows the document. See [`Events`] for the details.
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
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<root xmlns:a="urn:a"><a:item>1</a:item></root>"#,
    /// ))?;
    /// let item = doc.root().as_node().descendants().find_map(|node| node.as_element()).ok_or("no root")?;
    /// let item = item.as_node().child_elements().next().ok_or("missing item")?;
    ///
    /// let mut events = item.events();
    /// let first = events.next().ok_or("missing event")??;
    /// let EventKind::StartElement { name, namespaces, .. } = first.kind() else {
    ///     return Err("expected a start tag".into());
    /// };
    /// assert_eq!(name.local, "item");
    /// // The subtree declares the prefix `a` that it uses.
    /// assert_eq!(namespaces.iter().map(|binding| binding.uri).collect::<Vec<_>>(), ["urn:a"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn events(self) -> Events<'a, S> {
        Events::new(self.node)
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn new(node: NodeRef<'a, S>) -> Self {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 e6f4bdd1421a: This private constructor receives only stored element nodes from checked native DOM accessors; their names have already been validated.")]
        validate_name(node).expect("stored element has a valid name");
        Self::from_validated(node)
    }

    pub(super) fn from_validated(node: NodeRef<'a, S>) -> Self {
        Self { node }
    }

    /// Returns this element as a [`NodeRef`].
    ///
    /// The deref to [`NodeRef`] gives the same methods. Use this method when you need a value of
    /// type [`NodeRef`], for example to compare it with other nodes.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><child/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().first_child().ok_or("missing child")?;
    /// assert_eq!(child.parent(), Some(root.as_node()));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn as_node(self) -> NodeRef<'a, S> {
        self.node
    }

    /// Returns the [`ElementHandle`] of this element.
    ///
    /// The handle borrows nothing. Keep it to find the element again after the reference ends, for
    /// example across an edit.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><child/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let handle = root.as_node().child_elements().next().ok_or("missing child")?.handle();
    /// assert_eq!(doc.resolve_element(handle)?.local_name(), "child");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn handle(self) -> ElementHandle {
        ElementHandle::new(self.node.handle())
    }

    /// Returns the local name of this element, without a prefix.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<b:book xmlns:b="urn:books"/>"#))?;
    /// let book = doc.document_element().ok_or("missing book")?;
    /// assert_eq!(book.local_name(), "book");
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

    /// Returns the name of this element as written, with its prefix.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<b:book xmlns:b="urn:books"/>"#))?;
    /// let book = doc.document_element().ok_or("missing book")?;
    /// assert_eq!(book.qname(), QName::prefixed("b", "book"));
    /// assert_eq!(book.qname().to_string(), "b:book");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if the document removes the name of the element while this reference exists. Native
    /// documents never do this. A custom [`NodeProvider`](super::NodeProvider) can.
    #[must_use]
    pub fn qname(self) -> QName<'a> {
        self.node.qname().expect("element has a validated name")
    }

    pub(crate) fn raw_qname(self) -> crate::QName {
        self.node.raw_qname().expect("element has a validated name")
    }

    /// Returns the namespace URI and the local name of this element.
    ///
    /// The prefix is not part of the result, so the same name with another prefix is equal.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<b:book xmlns:b="urn:books"/>"#))?;
    /// let book = doc.document_element().ok_or("missing book")?;
    /// assert_eq!(book.expanded_name(), ExpandedName::new(Some("urn:books"), "book"));
    /// assert_eq!(book.expanded_name().to_string(), "{urn:books}book");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Panics
    ///
    /// Panics if the document removes the name of the element while this reference exists. Native
    /// documents never do this. A custom [`NodeProvider`](super::NodeProvider) can.
    #[must_use]
    pub fn expanded_name(self) -> ExpandedName<'a> {
        self.node
            .expanded_name()
            .expect("element has a validated name")
    }

    pub(crate) fn raw_expanded_name(self) -> crate::ExpandedName {
        self.node
            .raw_expanded_name()
            .expect("element has a validated name")
    }

    /// Returns the name of this element as written, as a new `String`.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<b:book xmlns:b="urn:books"/>"#))?;
    /// let book = doc.document_element().ok_or("missing book")?;
    /// assert_eq!(book.display_name(), "b:book");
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

    /// Returns the namespace URI of this element, or `None` if the element has no namespace.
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
    /// let xml = r#"<root xmlns="urn:a"><b xmlns=""/></root>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// assert_eq!(root.namespace_uri(), Some("urn:a"));
    /// let b = root.as_node().child_elements().next().ok_or("missing b")?;
    /// assert_eq!(b.namespace_uri(), None);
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

    /// Returns an iterator over the attributes of this element.
    ///
    /// The order is the order in the document. Namespace declarations (`xmlns` attributes) are not
    /// attributes. Use [`Self::namespaces`] for them.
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
    ///     r#"<item xmlns:a="urn:a" id="7" a:lang="en"/>"#,
    /// ))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let pairs: Vec<(String, String)> = item
    ///     .attributes()
    ///     .map(|attribute| (attribute.display_name(), attribute.value().into_owned()))
    ///     .collect();
    /// assert_eq!(pairs, [("id".into(), "7".into()), ("a:lang".into(), "en".into())]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn attributes(self) -> impl Iterator<Item = AttributeRef<'a, S>> + 'a {
        AttributeRefs::new(self.node)
    }

    /// Returns the first attribute of this element, or `None` if it has no attributes.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<item id="7" kind="a"/>"#))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.first_attribute().map(|attribute| attribute.local_name()), Some("id"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn first_attribute(self) -> Option<AttributeRef<'a, S>> {
        self.attributes().next()
    }

    /// Returns the number of attributes of this element.
    ///
    /// Namespace declarations do not count.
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
    /// let xml = r#"<item xmlns:a="urn:a" id="7" a:x="1"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.attribute_count(), 2);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn attribute_count(self) -> usize {
        self.node
            .document()
            .storage_attribute_count(self.node.position())
    }

    /// Returns the value of the `xml:lang` attribute of this element.
    ///
    /// This method reads only this element. It does not look at the ancestors, so an inherited
    /// language returns `None`.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<doc xml:lang="en"><p/></doc>"#))?;
    /// let root = doc.document_element().ok_or("missing doc")?;
    /// assert_eq!(root.xml_lang().as_deref(), Some("en"));
    /// let p = root.as_node().child_elements().next().ok_or("missing p")?;
    /// assert_eq!(p.xml_lang(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn xml_lang(self) -> Option<Cow<'a, str>> {
        self.attribute_ns(Some(crate::XML_NS_URI), "lang")
    }

    /// Returns the first namespace declaration on this element.
    ///
    /// The result is `None` if the element declares no namespaces. Namespaces declared on ancestors
    /// do not count.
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
    /// let xml = r#"<root xmlns:a="urn:a"><child/></root>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// assert_eq!(root.first_namespace().map(|ns| ns.uri()), Some("urn:a"));
    /// let child = root.as_node().child_elements().next().ok_or("missing child")?;
    /// assert!(child.first_namespace().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn first_namespace(self) -> Option<NamespaceRef<'a, S>> {
        self.namespaces().next()
    }

    /// Returns an iterator over the namespace bindings that are in effect at this element.
    ///
    /// A binding is in effect if this element or an ancestor declares it. If several elements bind
    /// the same prefix, only the nearest binding is in the result. The result includes the `xml`
    /// prefix, which every document binds. A nearest `xmlns=""` hides the default namespace of the
    /// ancestors. In XML 1.1, a nearest `xmlns:p=""` hides the binding of `p` in the same way.
    /// These undeclarations bind no namespace, so they are not in the result.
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
    ///     r#"<root xmlns:a="urn:a" xmlns:b="urn:b"><child xmlns:a="urn:new"/></root>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().child_elements().next().ok_or("missing child")?;
    /// let mut bindings: Vec<(Option<&str>, &str)> =
    ///     child.namespaces_in_scope().map(|ns| ns.binding()).collect();
    /// bindings.sort_unstable();
    /// assert_eq!(
    ///     bindings,
    ///     [
    ///         (Some("a"), "urn:new"),
    ///         (Some("b"), "urn:b"),
    ///         (Some("xml"), "http://www.w3.org/XML/1998/namespace"),
    ///     ],
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn namespaces_in_scope(self) -> impl Iterator<Item = NamespaceRef<'a, S>> + 'a {
        self.raw_namespaces_in_scope()
            .filter(|&namespace| !is_undeclaration(namespace))
    }

    /// [`Self::namespaces_in_scope`], plus the nearest `xmlns=""` while namespace nodes are not
    /// materialized.
    pub(crate) fn raw_namespaces_in_scope(self) -> impl Iterator<Item = NamespaceRef<'a, S>> + 'a {
        let doc = self.node.document();
        doc.storage_namespaces_in_scope(self.node.position())
            .into_iter()
            .filter_map(move |position| NodeRef::from_position(doc, position).as_namespace())
            .filter(|&namespace| namespace.prefix().is_none() || !is_undeclaration(namespace))
    }

    /// Calls `visit` for each namespace binding that is in effect at this element.
    ///
    /// This method visits the same bindings as [`Self::namespaces_in_scope`], in the same order. It
    /// does not collect the bindings first, so it can save an allocation.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:a="urn:a"/>"#))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let mut count = 0;
    /// root.for_each_namespace_in_scope(|_| count += 1);
    /// assert_eq!(count, root.namespaces_in_scope().count());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn for_each_namespace_in_scope(self, mut visit: impl FnMut(NamespaceRef<'a, S>)) {
        let doc = self.node.document();
        doc.storage_for_each_namespace_in_scope(self.node.position(), &mut |position| {
            if let Some(namespace) = NodeRef::from_position(doc, position).as_namespace()
                && !is_undeclaration(namespace)
            {
                visit(namespace);
            }
        });
    }

    /// Returns the namespace URI that `prefix` has at this element.
    ///
    /// Pass `None` to look up the default namespace. The lookup uses the declarations on this
    /// element and its ancestors. The result is `None` if the prefix has no binding. An XML 1.1
    /// `xmlns:p=""` undeclaration removes the binding of `p`, so the result for `p` is then `None`.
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
    ///     r#"<root xmlns="urn:default" xmlns:a="urn:a"><child/></root>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().child_elements().next().ok_or("missing child")?;
    /// assert_eq!(child.namespace_for_prefix(Some("a")), Some("urn:a"));
    /// assert_eq!(child.namespace_for_prefix(None), Some("urn:default"));
    /// assert_eq!(child.namespace_for_prefix(Some("b")), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_for_prefix(self, prefix: Option<&str>) -> Option<&'a str> {
        self.node
            .document()
            .storage_resolve_prefix(self.node.position(), prefix)
    }

    /// Returns a prefix that is bound to `uri` at this element.
    ///
    /// The result is `Some("")` if the default namespace is `uri`. If several prefixes are bound to
    /// `uri`, the method returns the first one in the order of [`Self::namespaces_in_scope`]. The
    /// XML namespace always has the prefix `xml`. The result is `None` if no prefix is bound to
    /// `uri`.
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
    ///     r#"<root xmlns="urn:default" xmlns:a="urn:a"/>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// assert_eq!(root.prefix_for_namespace("urn:a"), Some("a"));
    /// assert_eq!(root.prefix_for_namespace("urn:default"), Some(""));
    /// assert_eq!(root.prefix_for_namespace("urn:other"), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn prefix_for_namespace(self, uri: impl AsRef<str>) -> Option<&'a str> {
        let uri = uri.as_ref();
        let mut prefix = None;
        self.for_each_namespace_in_scope(|namespace| {
            if prefix.is_none() && namespace.uri() == uri {
                prefix = Some(namespace.prefix().unwrap_or(""));
            }
        });
        prefix.or_else(|| (uri == crate::XML_NS_URI).then_some("xml"))
    }

    /// Returns the default namespace URI at this element.
    ///
    /// The result is `None` if no default namespace is in effect. This method is the same as
    /// `namespace_for_prefix(None)`.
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
    /// let xml = r#"<root xmlns="urn:a"><child/></root>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().child_elements().next().ok_or("missing child")?;
    /// assert_eq!(child.default_namespace(), Some("urn:a"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn default_namespace(self) -> Option<&'a str> {
        self.namespace_for_prefix(None)
    }

    /// Returns an iterator over the namespace declarations on this element.
    ///
    /// The iterator includes only the `xmlns` and `xmlns:prefix` attributes of this element. Use
    /// [`Self::namespaces_in_scope`] to include the declarations of the ancestors.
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
    ///     r#"<root xmlns="urn:default" xmlns:a="urn:a"><child xmlns:b="urn:b"/></root>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().child_elements().next().ok_or("missing child")?;
    /// let declared: Vec<_> = child.namespaces().map(|ns| ns.binding()).collect();
    /// assert_eq!(declared, [(Some("b"), "urn:b")]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn namespaces(self) -> impl Iterator<Item = NamespaceRef<'a, S>> + 'a {
        self.node
            .namespace_nodes()
            .filter_map(NodeRef::as_namespace)
    }

    /// Returns the value of the attribute with this local name and no namespace.
    ///
    /// An attribute with a prefix is in a namespace, so this method does not find it. Use
    /// [`Self::attribute_ns`] for those attributes. The result is `None` if the attribute is not
    /// there.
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
    ///     r#"<item xmlns:a="urn:a" id="7" a:note="x"/>"#,
    /// ))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.attribute("id").as_deref(), Some("7"));
    /// assert_eq!(item.attribute("note"), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn attribute(self, local: impl AsRef<str>) -> Option<Cow<'a, str>> {
        self.attribute_ns(None, local)
    }

    /// Returns the value of the attribute with this namespace URI and local name.
    ///
    /// Pass `None` as `uri` for an attribute without a namespace. The prefix in the document does
    /// not matter. The result is `None` if the attribute is not there.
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
    ///     r#"<item xmlns:a="urn:a" a:note="x" note="y"/>"#,
    /// ))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// assert_eq!(item.attribute_ns(Some("urn:a"), "note").as_deref(), Some("x"));
    /// assert_eq!(item.attribute_ns(None, "note").as_deref(), Some("y"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn attribute_ns(self, uri: Option<&str>, local: impl AsRef<str>) -> Option<Cow<'a, str>> {
        let doc = self.node.document();
        doc.storage_find_attribute(self.node.position(), uri, local.as_ref())
            .map(|position| NodeRef::from_position(doc, position).string_value())
    }

    /// Returns the value of the attribute with this local name and no namespace, converted to `T`.
    ///
    /// The result has three cases:
    ///
    /// - `None` if the attribute is not there.
    /// - `Some(Ok(value))` if the conversion works.
    /// - `Some(Err(error))` if the value is not a valid `T`.
    ///
    /// Use `.transpose()?` to turn a conversion error into an error and keep a missing attribute as
    /// `None`.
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
    /// let xml = r#"<item count="3" flag="maybe"/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.document_element().ok_or("missing item")?;
    /// let count: Option<u32> = item.attribute_as("count").transpose()?;
    /// assert_eq!(count, Some(3));
    /// assert!(item.attribute_as::<u32>("missing").is_none());
    /// assert!(matches!(item.attribute_as::<bool>("flag"), Some(Err(_))));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `Some(Err(_))` if [`FromXmlValue::parse_xml_value`] rejects the value. A missing
    /// attribute returns `None`, not an error.
    #[must_use]
    pub fn attribute_as<T: FromXmlValue>(
        self,
        local: impl AsRef<str>,
    ) -> Option<Result<T, ParseValueError>> {
        self.attribute(local)
            .map(|value| T::parse_xml_value(&value))
    }

    /// Returns the concatenated text and CDATA children of this element.
    ///
    /// Text inside nested elements is excluded.
    /// Use [`NodeRef::string_value`] to include the text of all descendants. If the text is one
    /// stored run, the result borrows it. Otherwise the result is an owned `String`.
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
    ///     "<message>Hello <name>Ada</name>!</message>",
    /// ))?;
    /// let message = doc.document_element().ok_or("missing message")?;
    /// assert_eq!(message.direct_text(), "Hello !");
    /// assert_eq!(message.as_node().string_value(), "Hello Ada!");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn direct_text(self) -> Cow<'a, str> {
        self.node.direct_character_data()
    }
}

/// Whether `namespace` is an `xmlns=""` or XML 1.1 `xmlns:p=""` undeclaration rather than a binding.
fn is_undeclaration<S: Navigator + ?Sized>(namespace: NamespaceRef<'_, S>) -> bool {
    namespace.uri().is_empty()
}
