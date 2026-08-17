use super::DefaultNavigator;
use crate::dom::NodeSource;
use alloc::borrow::Cow;
#[cfg(any(feature = "xsd", feature = "schematron"))]
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::iter::{FusedIterator, successors};

use crate::NodeKind;
use crate::serialization::{FromXmlValue, ParseValueError};

use super::node_index::NodeIndex;
use super::node_name::validate_name;
use super::{AttributeRef, ElementRef, Navigator, NodeAccessError, NodeHandle};

/// A shared reference to one node of a document.
///
/// A `NodeRef` can point at any kind of node: the document node, an element, an attribute, a text
/// node, and so on. It is small and `Copy`. It borrows the document, so the document cannot change
/// while the reference is alive.
///
/// Use the methods of this type to move through the tree and to read names and text. Use
/// [`Self::as_element`], [`Self::as_text`], and the other `as_*` methods to get a typed reference
/// with methods for one kind of node. To keep a node across an edit, store its [`Self::handle`],
/// and turn the handle back into a reference later.
///
/// Navigation methods return nodes from the same document. Two `NodeRef` values are equal if they
/// point at the same node of the same document.
///
/// The type parameter `S` is the type of the document, any [`Navigator`]. If you leave it out, it
/// is `Document` with the `readwrite-dom` feature, and `dyn Navigator` without that feature.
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
///     "<shelf><book>Dune</book><book>Emma</book></shelf>",
/// ))?;
/// let shelf = doc.document_element().ok_or("missing shelf")?;
///
/// // Walk the children and read their text.
/// let titles: Vec<String> = shelf
///     .as_node().child_elements()
///     .map(|book| book.as_node().string_value().into_owned())
///     .collect();
/// assert_eq!(titles, ["Dune", "Emma"]);
///
/// // Move up from a text node to its element.
/// let text = shelf.as_node().descendants().find(|node| node.as_text().is_some()).ok_or("no text")?;
/// assert_eq!(text.parent().and_then(|node| node.local_name()), Some("book"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// A reference cannot be built from a document and an unchecked handle:
///
/// ```compile_fail,E0624
/// use exemel::dom::{Document, NodeRef};
/// let doc = Document::new().unwrap();
/// let node = NodeRef::new(&doc, doc.root().handle());
/// ```
///
/// With `readwrite-dom`, a live reference prevents an edit of its document:
///
/// ```compile_fail,E0502
/// use exemel::dom::Document;
/// let mut doc = Document::new().unwrap();
/// let root = doc.root();
/// doc.create_text("new");
/// println!("{:?}", root.kind());
/// ```
/// Generic containers need no navigation bound until they navigate:
///
/// ```
/// use exemel::dom::NodeRef;
///
/// struct Pending<'a, S: ?Sized> {
///     node: Option<NodeRef<'a, S>>,
/// }
///
/// struct NotANavigator;
/// let pending = Pending::<NotANavigator> { node: None };
/// assert!(pending.node.is_none());
/// ```
pub struct NodeRef<'a, S: ?Sized = DefaultNavigator<'a>> {
    doc: &'a S,
    id: NodeIndex,
}

impl<S: ?Sized> Copy for NodeRef<'_, S> {}

impl<S: ?Sized> Clone for NodeRef<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: ?Sized> AsRef<Self> for NodeRef<'_, S> {
    fn as_ref(&self) -> &Self {
        self
    }
}

impl<S: Navigator + ?Sized> PartialEq for NodeRef<'_, S> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.ensure_same_source(*other).is_ok()
    }
}

impl<S: Navigator + ?Sized> Eq for NodeRef<'_, S> {}

impl<S: Navigator + ?Sized> Hash for NodeRef<'_, S> {
    // #[gamma::skip(fn_value.unit, stmt.delete_call, tag="equivalent", reason="A constant hash is valid for node identity: equality still compares complete retained handles, so hash collections resolve collisions without merging distinct nodes.")]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.handle().hash(state);
    }
}

impl<S: Navigator + ?Sized> fmt::Debug for NodeRef<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeRef")
            .field("position", &self.id)
            .field("kind", &self.kind())
            .finish()
    }
}

impl<'a, S: Navigator + ?Sized> NodeRef<'a, S> {
    #[cfg(any(feature = "xsd", feature = "schematron"))]
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "preserve caller-local diagnostic traversal and temporary storage"
    )]
    pub(crate) fn diagnostic_path_steps(self) -> Vec<String> {
        let mut steps = Vec::new();
        let mut current = Some(self);
        while let Some(node) = current {
            if node.kind() == NodeKind::Element
                && let Some(name) = node.local_name()
            {
                let mut index = 1;
                let mut sibling = node.prev_sibling();
                while let Some(previous) = sibling {
                    if (
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Dec13 83978a316d36: Child-axis siblings cannot be attributes or namespaces, and every other non-element kind has no local name to match.")]
                        previous.kind() == NodeKind::Element && previous.local_name() == Some(name)
                    ) && previous.namespace_uri() == node.namespace_uri()
                    {
                        index += 1;
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 76ea6f7b6975: The diagnostic path walk must advance through siblings and ancestors.")]
                    sibling = previous.prev_sibling();
                }
                let name = match node.namespace_uri() {
                    Some(namespace) => format!("Q{{{namespace}}}{name}"),
                    None => name.into(),
                };
                steps.push(format!("{name}[{index}]"));
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec13 d2eba24c934c: The diagnostic path walk must advance through siblings and ancestors.")]
            current = node.parent();
        }
        steps.reverse();
        steps
    }

    pub(crate) fn entity_origin(self) -> Option<&'a str> {
        self.doc.storage_entity_origin(self.position())
    }

    pub(crate) fn detached_entity_origin(self) -> Option<String> {
        use alloc::string::ToString as _;
        if let Some(origin) = self.entity_origin() {
            return Some(origin.to_string());
        }
        let mut bases = Vec::new();
        for node in self.ancestors() {
            if let Some(base) = node.as_element().and_then(|element| {
                element.attribute_ns(Some("http://www.w3.org/XML/1998/namespace"), "base")
            }) {
                bases.push(base);
            }
            if let Some(origin) = node.entity_origin() {
                return Some(
                    bases
                        .into_iter()
                        .rev()
                        .fold(origin.to_string(), |base, next| {
                            crate::uri::resolve_reference(&base, &next)
                        }),
                );
            }
        }
        None
    }

    #[cfg(any(
        all(test, feature = "readwrite-dom"),
        feature = "readonly-dom",
        feature = "xpath",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    pub(crate) fn new(doc: &'a S, handle: NodeHandle) -> Self {
        Self::resolve(doc, handle).expect("retained identity belongs to source")
    }

    pub(crate) fn resolve(doc: &'a S, handle: NodeHandle) -> Result<Self, NodeAccessError> {
        let position = doc.storage_resolve(handle)?;
        if
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "All native, source and composed navigator domains admit fewer than u32::MAX positions; the storage_len check rejects the same positions.")]
        position >= doc.storage_len() ||
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "All navigator domains bound storage_len by u32::MAX, so the preceding length check already rejects the sentinel.")]
        position >= u32::MAX as usize
        {
            return Err(NodeAccessError::InvalidHandle);
        }
        Ok(Self::from_position(doc, position))
    }

    pub(crate) fn from_position(doc: &'a S, position: usize) -> Self {
        assert!(
            position < doc.storage_len() && position < u32::MAX as usize,
            "invalid source position"
        );
        Self {
            doc,
            id: NodeIndex::new(u32::try_from(position).expect("valid local position")),
        }
    }

    /// A reference to a position that the store's own links or index produced.
    ///
    /// Use only for stores that report checked names: their links always point inside the store.
    #[inline]
    pub(super) fn from_trusted_position(doc: &'a S, position: usize) -> Self {
        debug_assert!(
            position < doc.storage_len(),
            "a built-in store links outside itself"
        );
        #[expect(
            clippy::cast_possible_truncation,
            reason = "built-in stores link through 32-bit node indexes"
        )]
        let index = position as u32;
        Self::from_index(doc, NodeIndex::new(index))
    }

    pub(crate) fn from_index(doc: &'a S, id: NodeIndex) -> Self {
        Self { doc, id }
    }

    pub(crate) fn position(self) -> usize {
        self.id.get() as usize
    }

    /// The storage position in the compact form that work lists store.
    #[cfg(any(feature = "c14n", feature = "xslt"))]
    pub(crate) fn compact_position(self) -> u32 {
        self.id.get()
    }

    pub(super) fn local_index(self) -> NodeIndex {
        self.id
    }

    /// Returns the handle of this node.
    ///
    /// The handle borrows nothing. Keep it to find the node again after the reference ends, for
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><item/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let item = root.as_node().first_child().ok_or("missing item")?;
    /// let handle = item.handle();
    /// assert_eq!(doc.resolve(handle)?, item);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn handle(self) -> NodeHandle {
        self.doc.storage_handle(self.position())
    }

    /// Returns the document that this node belongs to.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// assert!(std::ptr::eq(root.as_node().document(), &doc));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn document(self) -> &'a S {
        self.doc
    }

    /// Returns the kind of this node.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root>text<!--note--></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let kinds: Vec<NodeKind> = root.as_node().children().map(|node| node.kind()).collect();
    /// assert_eq!(kinds, [NodeKind::Text, NodeKind::Comment]);
    /// assert_eq!(doc.root().as_node().kind(), NodeKind::Document);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn kind(self) -> NodeKind {
        self.doc.storage_kind(self.position())
    }

    /// Returns `true` if this node is an element.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root>text<child/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let flags: Vec<bool> = root.as_node().children().map(|node| node.is_element()).collect();
    /// assert_eq!(flags, [false, true]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn is_element(self) -> bool {
        self.kind() == NodeKind::Element
    }

    /// Returns this node as an [`ElementRef`], or `None` if it is not an element.
    ///
    /// An [`ElementRef`] has the methods for element names, attributes, and namespaces. A custom
    /// [`NodeProvider`](super::NodeProvider) can report an element without a valid name. This
    /// method also returns `None` for such a node.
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
    /// let xml = r#"<root>text<item id="1"/></root>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let mut children = root.as_node().children();
    /// let text = children.next().ok_or("missing text")?;
    /// let item = children.next().ok_or("missing item")?;
    /// assert!(text.as_element().is_none());
    /// let item = item.as_element().ok_or("not an element")?;
    /// assert_eq!(item.attribute("id").as_deref(), Some("1"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn as_element(self) -> Option<ElementRef<'a, S>> {
        if self.kind() != NodeKind::Element {
            return None;
        }
        self.checked_name()?;
        Some(ElementRef::from_validated(self))
    }

    /// Returns this node as an [`AttributeRef`], or `None` if it is not an attribute.
    ///
    /// Like [`Self::as_element`], this method also returns `None` for an attribute without a valid
    /// name from a custom [`NodeProvider`](super::NodeProvider).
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<root lang="en"/>"#))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let node = root.attributes().next().ok_or("missing attribute")?.as_node();
    /// let attribute = node.as_attribute().ok_or("not an attribute")?;
    /// assert_eq!(attribute.value(), "en");
    /// assert!(root.as_node().as_attribute().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn as_attribute(self) -> Option<AttributeRef<'a, S>> {
        if self.kind() != NodeKind::Attribute {
            return None;
        }
        self.checked_name()?;
        Some(AttributeRef::from_validated(self))
    }

    /// Validate name metadata only for sources whose builders did not already check every name.
    #[inline]
    fn checked_name(self) -> Option<()> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This helper is called only after Element/Attribute kind checks. Stores reporting checked names guarantee matching lexical/expanded local atoms and in-range name atoms, so validate_name returns Some(()) with only four bounded metadata checks; unchecked stores already take that branch.")]
        self.doc.storage_has_checked_names() {
            debug_assert!(
                validate_name(self).is_some(),
                "a built-in store holds inconsistent name metadata"
            );
            Some(())
        } else {
            validate_name(self)
        }
    }

    /// Returns the local name of an element or an attribute.
    ///
    /// The local name is the part after the prefix and the colon. Other kinds of nodes return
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
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<b:book xmlns:b="urn:books">text</b:book>"#,
    /// ))?;
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    /// assert_eq!(book.local_name(), Some("book"));
    /// assert_eq!(book.first_child().and_then(|text| text.local_name()), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn local_name(self) -> Option<&'a str> {
        self.doc.storage_local_name(self.position())
    }

    /// Returns the namespace URI of an element or an attribute.
    ///
    /// The result is `None` if the name has no namespace, or if the node is not an element or an
    /// attribute.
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
    ///     r#"<b:book xmlns:b="urn:books"><title/></b:book>"#,
    /// ))?;
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    /// assert_eq!(book.namespace_uri(), Some("urn:books"));
    /// let title = book.first_child().ok_or("missing title")?;
    /// assert_eq!(title.namespace_uri(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_uri(self) -> Option<&'a str> {
        self.doc.storage_namespace_uri(self.position())
    }

    /// Returns the text value of this node, as `XPath` defines it.
    ///
    /// For an element or the document node, the value joins all descendant text and CDATA in
    /// document order. For an attribute, it is the attribute value. For a text, CDATA, comment, or
    /// processing-instruction node, it is the content of the node.
    ///
    /// Use [`ElementRef::direct_text`] to leave out the text of nested elements. Use
    /// [`Self::node_text`] to read only the content of a text-like node. If the value is one stored
    /// run of text, the result borrows it. If the value joins several runs, the result is an owned
    /// `String`.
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
    /// let doc = Document::parse(StringEventReader::from_str("<p>Hello <b>big</b> world</p>"))?;
    /// let p = doc.document_element().ok_or("missing p")?;
    /// assert_eq!(p.as_node().string_value(), "Hello big world");
    /// assert_eq!(p.direct_text(), "Hello  world");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn string_value(self) -> Cow<'a, str> {
        self.doc.storage_string_value(self.position())
    }

    /// Returns the text value of this node, converted to `T`.
    ///
    /// The method reads [`Self::string_value`] and converts it with [`FromXmlValue`]. Integer,
    /// float, and `bool` conversions ignore leading and trailing whitespace.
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
    /// let xml = "<order><count> 3 </count></order>";
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let order = doc.document_element().ok_or("missing order")?;
    /// let count = order.as_node().first_child().ok_or("missing count")?;
    /// assert_eq!(count.value_as::<u32>()?, 3);
    /// assert!(count.value_as::<bool>().is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`ParseValueError`] if the text is not a valid value of type `T`.
    pub fn value_as<T: FromXmlValue>(self) -> Result<T, ParseValueError> {
        T::parse_xml_value(&self.string_value())
    }

    /// Returns the parent of this node.
    ///
    /// The parent of an attribute or a namespace node is the element that holds it. The document
    /// node and detached nodes have no parent.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<root id="1"><child/></root>"#))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let child = root.as_node().first_child().ok_or("missing child")?;
    /// assert_eq!(child.parent(), Some(root.as_node()));
    ///
    /// let attribute = root.attributes().next().ok_or("missing attribute")?;
    /// assert_eq!(attribute.as_node().parent(), Some(root.as_node()));
    /// assert_eq!(doc.root().as_node().parent(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn parent(self) -> Option<Self> {
        self.doc
            .storage_parent(self.position())
            .map(|position| Self::from_position(self.doc, position))
    }

    /// Returns the first child of this node.
    ///
    /// Children are elements, text, CDATA, comments, processing instructions, and the document
    /// type. Attributes and namespace nodes are not children.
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
    /// let xml = r#"<root a="1"><first/><second/></root>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let first = root.as_node().first_child().ok_or("missing child")?;
    /// assert_eq!(first.local_name(), Some("first"));
    /// assert!(first.first_child().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn first_child(self) -> Option<Self> {
        self.doc
            .storage_first_child(self.position())
            .map(|position| Self::from_position(self.doc, position))
    }

    /// Returns the next child of the same parent.
    ///
    /// Attributes and namespace nodes have no siblings.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let a = root.as_node().first_child().ok_or("missing a")?;
    /// let b = a.next_sibling().ok_or("missing b")?;
    /// assert_eq!(b.local_name(), Some("b"));
    /// assert!(b.next_sibling().is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn next_sibling(self) -> Option<Self> {
        self.doc
            .storage_next_sibling(self.position())
            .map(|position| Self::from_position(self.doc, position))
    }

    /// Returns the previous child of the same parent.
    ///
    /// Attributes and namespace nodes have no siblings.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let b = root.as_node().children().last().ok_or("missing b")?;
    /// assert_eq!(b.prev_sibling().and_then(|a| a.local_name()), Some("a"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn prev_sibling(self) -> Option<Self> {
        self.doc
            .storage_prev_sibling(self.position())
            .map(|position| Self::from_position(self.doc, position))
    }

    /// Returns an iterator over the children of this node, in document order.
    ///
    /// The iterator includes text, comments, and the other content nodes. It does not include
    /// attributes or namespace nodes. Use [`Self::child_elements`] for elements only.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root>a<b/><!--c--></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let kinds: Vec<NodeKind> = root.as_node().children().map(|node| node.kind()).collect();
    /// assert_eq!(kinds, [NodeKind::Text, NodeKind::Element, NodeKind::Comment]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn children(self) -> impl FusedIterator<Item = Self> + fmt::Debug + 'a {
        successors(self.first_child(), |node| node.next_sibling())
    }

    pub(crate) fn attribute_nodes(self) -> impl Iterator<Item = Self> + 'a {
        successors(
            self.doc.storage_first_attribute(self.position()),
            move |&position| self.doc.storage_next_attribute(position),
        )
        .map(move |position| Self::from_position(self.doc, position))
    }

    pub(crate) fn namespace_nodes(self) -> impl Iterator<Item = Self> + 'a {
        successors(
            self.doc.storage_first_namespace(self.position()),
            move |&position| self.doc.storage_next_namespace(position),
        )
        .map(move |position| Self::from_position(self.doc, position))
    }

    /// Returns an iterator over the child elements of this node, in document order.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root>text<a/><b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let names: Vec<&str> = root.as_node().child_elements().map(|child| child.local_name()).collect();
    /// assert_eq!(names, ["a", "b"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn child_elements(self) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        self.children().filter_map(Self::as_element)
    }

    /// Returns an iterator over the child elements with this local name and no namespace.
    ///
    /// An element in a namespace does not match, also if its local name is the same. Use
    /// [`Self::child_elements_expanded`] to match a namespace URI and a local name.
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
    ///     r#"<root xmlns:x="urn:x"><item>1</item><other/><item>2</item><x:item/></root>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let values: Vec<String> = root
    ///     .as_node().child_elements_named("item")
    ///     .map(|item| item.as_node().string_value().into_owned())
    ///     .collect();
    /// assert_eq!(values, ["1", "2"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn child_elements_named(
        self,
        name: impl AsRef<str>,
    ) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        let wanted = self.doc.interner().get(name.as_ref());
        self.child_elements().filter(move |element| {
            element
                .as_node()
                .raw_expanded_name()
                .is_some_and(|name| name.namespace.is_none() && Some(name.local) == wanted)
        })
    }

    /// Returns an iterator over the child elements with this namespace URI and local name.
    ///
    /// The prefix in the document does not matter. Only the namespace URI and the local name must
    /// match.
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
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     r#"<root xmlns:a="urn:x" xmlns:b="urn:x"><a:item/><b:item/><item/></root>"#,
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let name = ExpandedName::new(Some("urn:x"), "item");
    /// assert_eq!(root.as_node().child_elements_expanded(name).count(), 2);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn child_elements_expanded(
        self,
        name: crate::public_names::ExpandedName<'a>,
    ) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        self.child_elements()
            .filter(move |element| element.expanded_name() == name)
    }

    /// Returns an iterator over the descendants of this node, in document order.
    ///
    /// The iterator visits children, their children, and so on, in the order of the document text.
    /// It does not include this node, attributes, or namespace nodes.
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
    /// let doc = Document::parse(StringEventReader::from_str("<a><b><c/></b><d/></a>"))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let names: Vec<&str> = a.as_node().descendants().filter_map(|node| node.local_name()).collect();
    /// assert_eq!(names, ["b", "c", "d"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn descendants(self) -> impl FusedIterator<Item = Self> + fmt::Debug + 'a {
        super::node_descendants::NodeDescendants::new(self)
    }

    #[cfg(feature = "xpath")]
    pub(crate) fn indexed_descendant_elements(
        self,
        local: crate::Atom,
        include_self: bool,
    ) -> Option<impl ExactSizeIterator<Item = Self> + DoubleEndedIterator + Clone + 'a> {
        self.doc
            .storage_descendant_elements_named(self.position(), local, include_self)
            .map(|nodes| nodes.map(move |position| Self::from_position(self.doc, position)))
    }

    /// Returns an iterator over the descendant elements with this local name and no namespace.
    ///
    /// The order is document order, and this node is not included. An element in a namespace does
    /// not match.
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
    ///     "<library><shelf><book>A</book></shelf><book>B</book></library>",
    /// ))?;
    /// let library = doc.document_element().ok_or("missing library")?;
    /// let titles: Vec<String> = library
    ///     .as_node().descendant_elements_named("book")
    ///     .map(|book| book.as_node().string_value().into_owned())
    ///     .collect();
    /// assert_eq!(titles, ["A", "B"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn descendant_elements_named(
        self,
        name: impl AsRef<str>,
    ) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        let wanted = self.doc.interner().get(name.as_ref());
        self.descendants()
            .filter_map(Self::as_element)
            .filter(move |element| {
                element
                    .as_node()
                    .raw_expanded_name()
                    .is_some_and(|name| name.namespace.is_none() && Some(name.local) == wanted)
            })
    }

    /// Returns an iterator over the ancestors of this node, nearest first.
    ///
    /// The iterator starts at the parent and ends at the root of the tree. For an attached node,
    /// the last item is the document node.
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
    /// let doc = Document::parse(StringEventReader::from_str("<a><b><c/></b></a>"))?;
    /// let c = doc.root().as_node().descendants().find(|node| node.local_name() == Some("c")).ok_or("no c")?;
    /// let names: Vec<Option<&str>> = c.ancestors().map(|node| node.local_name()).collect();
    /// assert_eq!(names, [Some("b"), Some("a"), None]);
    /// assert_eq!(c.ancestors().last().map(|node| node.kind()), Some(NodeKind::Document));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn ancestors(self) -> impl FusedIterator<Item = Self> + fmt::Debug + 'a {
        successors(self.parent(), |node| node.parent())
    }

    /// Returns an iterator over the siblings after this node, in document order.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/><c/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let a = root.as_node().first_child().ok_or("missing a")?;
    /// let names: Vec<&str> = a.following_siblings().filter_map(|n| n.local_name()).collect();
    /// assert_eq!(names, ["b", "c"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn following_siblings(self) -> impl FusedIterator<Item = Self> + fmt::Debug + 'a {
        successors(self.next_sibling(), |node| node.next_sibling())
    }

    /// Returns an iterator over the siblings before this node, nearest first.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/><b/><c/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let c = root.as_node().children().last().ok_or("missing c")?;
    /// let names: Vec<&str> = c.preceding_siblings().filter_map(|n| n.local_name()).collect();
    /// assert_eq!(names, ["b", "a"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn preceding_siblings(self) -> impl FusedIterator<Item = Self> + fmt::Debug + 'a {
        successors(self.prev_sibling(), |node| node.prev_sibling())
    }

    /// Returns an iterator over the sibling elements after this node, in document order.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/>text<b/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let a = root.as_node().first_child().ok_or("missing a")?;
    /// let names: Vec<&str> = a.following_sibling_elements().map(|e| e.local_name()).collect();
    /// assert_eq!(names, ["b"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn following_sibling_elements(self) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        self.following_siblings().filter_map(Self::as_element)
    }

    /// Returns an iterator over the sibling elements before this node, nearest first.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><a/>text<b/><c/></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let c = root.as_node().children().last().ok_or("missing c")?;
    /// let names: Vec<&str> = c.preceding_sibling_elements().map(|e| e.local_name()).collect();
    /// assert_eq!(names, ["b", "a"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    pub fn preceding_sibling_elements(self) -> impl Iterator<Item = ElementRef<'a, S>> + 'a {
        self.preceding_siblings().filter_map(Self::as_element)
    }

    pub(super) fn direct_character_data(self) -> Cow<'a, str> {
        self.doc.storage_direct_text(self.position())
    }

    /// Returns the name of an element or an attribute as written, with its prefix.
    ///
    /// Other kinds of nodes return `None`.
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
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    /// assert_eq!(book.qname(), Some(QName::prefixed("b", "book")));
    /// assert_eq!(doc.root().as_node().qname(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn qname(self) -> Option<crate::public_names::QName<'a>> {
        let name = self.raw_qname()?;
        let names = self.doc.interner();
        Some(crate::public_names::QName {
            prefix: name.prefix.map(|atom| names.resolve(atom)),
            local: names.resolve(name.local),
        })
    }

    pub(crate) fn raw_qname(self) -> Option<crate::QName> {
        self.doc.storage_qname(self.position())
    }

    /// Returns the name of an element or an attribute as written, as a new `String`.
    ///
    /// The text is `prefix:local`, or only the local name if there is no prefix. Other kinds of
    /// nodes return `None`.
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
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    /// assert_eq!(book.display_name().as_deref(), Some("b:book"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn display_name(self) -> Option<String> {
        self.doc.storage_display_name(self.position())
    }

    /// Returns the namespace URI and the local name of an element or an attribute.
    ///
    /// The prefix is not part of the result. Two names with different prefixes for the same
    /// namespace URI are equal. Other kinds of nodes return `None`.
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
    /// let book = doc.document_element().ok_or("missing book")?.as_node();
    /// assert_eq!(book.expanded_name(), Some(ExpandedName::new(Some("urn:books"), "book")));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn expanded_name(self) -> Option<crate::public_names::ExpandedName<'a>> {
        self.raw_expanded_name().map(|name| self.name_view(name))
    }

    fn name_view(self, name: crate::ExpandedName) -> crate::public_names::ExpandedName<'a> {
        let names = self.doc.interner();
        crate::public_names::ExpandedName {
            namespace: name.namespace.map(|atom| names.resolve(atom)),
            local: names.resolve(name.local),
        }
    }

    pub(crate) fn raw_expanded_name(self) -> Option<crate::ExpandedName> {
        self.doc.storage_expanded_name(self.position())
    }

    /// Returns the expanded name of this node, but only if the node is of the kind `kind`.
    ///
    /// This method saves a separate kind check in name tests. The result is `None` if the kind is
    /// different, or if the node has no name.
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
    /// use exemel::model::{ExpandedName, NodeKind};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<item/>"))?;
    /// let item = doc.document_element().ok_or("missing item")?.as_node();
    /// let name = item.expanded_name_of_kind(NodeKind::Element);
    /// assert_eq!(name, Some(ExpandedName::local("item")));
    /// assert_eq!(item.expanded_name_of_kind(NodeKind::Attribute), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn expanded_name_of_kind(
        self,
        kind: NodeKind,
    ) -> Option<crate::public_names::ExpandedName<'a>> {
        self.raw_expanded_name_of_kind(kind)
            .map(|name| self.name_view(name))
    }

    pub(crate) fn raw_expanded_name_of_kind(self, kind: NodeKind) -> Option<crate::ExpandedName> {
        self.doc
            .storage_expanded_name_of_kind(self.position(), kind)
    }

    /// Returns the content of a text, CDATA, comment, processing-instruction, or attribute node.
    ///
    /// Elements and the document node return `None`, also if they contain text. Use
    /// [`Self::string_value`] for the text inside an element. Native documents return borrowed
    /// text. A custom [`NodeProvider`](super::NodeProvider) can return owned text.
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
    /// use std::borrow::Cow;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<message>hello</message>"))?;
    /// let element = doc.document_element().ok_or("missing message")?;
    /// assert!(element.as_node().node_text().is_none());
    ///
    /// let text = element.as_node().first_child().ok_or("missing text")?;
    /// assert!(matches!(text.node_text(), Some(Cow::Borrowed("hello"))));
    /// assert_eq!(element.as_node().string_value(), "hello");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn node_text(self) -> Option<Cow<'a, str>> {
        match self.kind() {
            NodeKind::Text
            | NodeKind::CData
            | NodeKind::Comment
            | NodeKind::ProcessingInstruction
            | NodeKind::Attribute => Some(self.string_value()),
            _ => None,
        }
    }

    /// Returns the target of a processing instruction.
    ///
    /// The target is the name after `<?`. Other kinds of nodes return `None`.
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
    /// let doc = Document::parse(StringEventReader::from_str("<root><?render fast?></root>"))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let pi = root.as_node().first_child().ok_or("missing processing instruction")?;
    /// assert_eq!(pi.pi_target(), Some("render"));
    /// assert_eq!(pi.string_value(), "fast");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn pi_target(self) -> Option<&'a str> {
        self.doc.storage_pi_target(self.position())
    }

    /// Returns the prefix that a namespace node declares.
    ///
    /// The result is `Some("")` for a default namespace declaration (`xmlns="..."`). Other kinds of
    /// nodes return `None`.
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
    /// let mut prefixes: Vec<&str> = root
    ///     .namespaces()
    ///     .filter_map(|namespace| namespace.as_node().namespace_node_name())
    ///     .collect();
    /// prefixes.sort_unstable();
    /// assert_eq!(prefixes, ["", "a"]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_node_name(self) -> Option<&'a str> {
        self.doc.storage_namespace_node_name(self.position())
    }

    /// Returns the prefix and the namespace URI that a namespace node declares.
    ///
    /// The prefix is `None` for a default namespace declaration. Other kinds of nodes return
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<root xmlns:a="urn:a"/>"#))?;
    /// let root = doc.document_element().ok_or("missing root")?;
    /// let namespace = root.namespaces().next().ok_or("missing namespace")?.as_node();
    /// assert_eq!(namespace.namespace_binding(), Some((Some("a"), "urn:a")));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_binding(self) -> Option<(Option<&'a str>, &'a str)> {
        let (prefix, uri) = self.raw_namespace_binding()?;
        let names = self.doc.interner();
        Some((prefix.map(|atom| names.resolve(atom)), names.resolve(uri)))
    }

    pub(crate) fn raw_namespace_binding(self) -> Option<(Option<crate::Atom>, crate::Atom)> {
        self.doc.storage_namespace_binding(self.position())
    }

    /// Returns the namespace URI that `prefix` has at this node.
    ///
    /// The lookup starts at this element and goes up through its ancestors. For a node that is not
    /// an element, the lookup starts at the element that holds the node. Pass `None` to look up the
    /// default namespace. The result is `None` if the prefix has no binding.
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
    ///     r#"<root xmlns="urn:default" xmlns:a="urn:a"><child>text</child></root>"#,
    /// ))?;
    /// let text = doc.root().as_node().descendants().find(|node| node.as_text().is_some()).ok_or("no text")?;
    /// assert_eq!(text.namespace_for_prefix(Some("a")), Some("urn:a"));
    /// assert_eq!(text.namespace_for_prefix(None), Some("urn:default"));
    /// assert_eq!(text.namespace_for_prefix(Some("b")), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn namespace_for_prefix(self, prefix: Option<&str>) -> Option<&'a str> {
        self.doc.storage_resolve_prefix(self.position(), prefix)
    }

    /// Returns the name, public identifier, and system identifier of a document type node.
    ///
    /// Other kinds of nodes return `None`.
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
    /// use exemel::dom::{DocumentLoadOptions, LoadRequest};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0//EN" "xhtml1.dtd"><html/>"#;
    /// // The parser asks for the external DTD. This example does not load it.
    /// let doc = Document::parse_with_options(
    ///     StringEventReader::from_str(xml),
    ///     &DocumentLoadOptions::default(),
    ///     Some(&mut |request| {
    ///         if let LoadRequest::Resource(request) = request {
    ///             request.unavailable();
    ///         }
    ///         Ok(())
    ///     }),
    /// )?;
    /// let doctype = doc.root().as_node().first_child().ok_or("missing DOCTYPE")?;
    /// assert_eq!(
    ///     doctype.doctype_info(),
    ///     Some(("html", Some("-//W3C//DTD XHTML 1.0//EN"), Some("xhtml1.dtd"))),
    /// );
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn doctype_info(self) -> Option<(&'a str, Option<&'a str>, Option<&'a str>)> {
        self.doc.storage_doctype_info(self.position())
    }

    /// Returns the first element with the ID `id` in the tree that holds this node.
    ///
    /// An ID is the value of an `xml:id` attribute or of an attribute that the DTD declares as
    /// type `ID`. An attribute that `Document::declare_id_attribute` declares is also an ID. In
    /// the native documents, a plain `id` attribute is not an ID. For a detached node, the search
    /// covers only its detached subtree.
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
    ///     r#"<list><item xml:id="a">A</item><item xml:id="b">B</item></list>"#,
    /// ))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let b = list.as_node().element_by_id("b").ok_or("missing b")?;
    /// assert_eq!(b.as_node().string_value(), "B");
    /// assert!(list.as_node().element_by_id("c").is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn element_by_id(self, id: impl AsRef<str>) -> Option<ElementRef<'a, S>> {
        self.doc
            .storage_element_by_id_in(self.position(), id.as_ref())
            .and_then(|position| Self::from_position(self.doc, position).as_element())
    }
}
