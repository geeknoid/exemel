//! Borrowed views of XML events with string names and values.

use crate::{Declaration, DoctypeInfo, Interner, XmlName, XmlText};
use alloc::borrow::Cow;
use alloc::string::String;
use core::iter::FusedIterator;
use core::{
    fmt,
    hash::{Hash, Hasher},
};

/// One attribute of a start tag, with its namespace resolved and its value normalized.
///
/// Readers produce attributes through [`Attributes::iter`]. To build a start tag, collect
/// attributes in a slice and pass it to [`XmlEvent::with_attributes`].
///
/// ```
/// use exemel::model::{Attribute, Attributes, XmlName};
///
/// let list = [Attribute { name: XmlName::new("lang"), value: "en" }];
/// assert_eq!(Attributes::new(&list).get(None, "lang"), Some("en"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Attribute<'a> {
    /// The attribute name. An unprefixed attribute is in no namespace.
    pub name: XmlName<'a>,
    /// The attribute value after XML attribute-value normalization, with references expanded.
    pub value: &'a str,
}

/// A namespace declaration on a start tag, such as `xmlns:b="urn:books"`.
///
/// A declaration binds a prefix to a namespace URI for the element and its descendants. A
/// declaration without a prefix, `xmlns="..."`, sets the default namespace for unprefixed
/// element names.
///
/// ```
/// use exemel::model::{NamespaceBinding, Namespaces};
///
/// let list = [NamespaceBinding { prefix: Some("b"), uri: "urn:books" }];
/// let binding = Namespaces::new(&list).iter().next();
/// assert_eq!(binding.map(|binding| binding.uri), Some("urn:books"));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NamespaceBinding<'a> {
    /// The declared prefix, or `None` for the default namespace.
    pub prefix: Option<&'a str>,
    /// The namespace URI. An empty URI removes the binding.
    pub uri: &'a str,
}

/// A lazy borrowed view of the attributes on a start tag.
///
/// The view builds each [`Attribute`] only when you ask for it, so a reader event does not copy
/// its attributes. The list holds the attributes in source order. It does not hold namespace
/// declarations, which are in [`Namespaces`]. Two views are equal when they hold equal
/// attributes in the same order.
///
/// ```
/// use exemel::model::{Attribute, Attributes, XmlName};
///
/// let list = [
///     Attribute { name: XmlName::new("id"), value: "a1" },
///     Attribute { name: XmlName::new("lang"), value: "en" },
/// ];
/// let attributes = Attributes::new(&list);
/// assert_eq!(attributes.len(), 2);
/// assert_eq!(attributes.get(None, "lang"), Some("en"));
/// let values: Vec<_> = attributes.iter().map(|attribute| attribute.value).collect();
/// assert_eq!(values, ["a1", "en"]);
/// ```
#[derive(Clone, Copy)]
pub struct Attributes<'a>(AttributeStorage<'a>);

#[derive(Clone, Copy)]
enum AttributeStorage<'a> {
    Native(&'a [crate::Attribute<'a>], &'a Interner),
    Public(&'a [Attribute<'a>]),
}

impl fmt::Debug for Attributes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Compares resolved names and values in source order, whichever storage backs each side.
impl PartialEq for Attributes<'_> {
    fn eq(&self, other: &Self) -> bool {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Iterator::eq already checks equal element counts; the explicit length comparison is redundant.")]
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for Attributes<'_> {}

impl Default for Attributes<'_> {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Hash for Attributes<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len().hash(state);
        for value in *self {
            value.hash(state);
        }
    }
}

impl<'a> Attributes<'a> {
    /// Creates a view of attributes that you supply, without a copy.
    #[must_use]
    pub const fn new(attributes: &'a [Attribute<'a>]) -> Self {
        Self(AttributeStorage::Public(attributes))
    }

    /// Returns the number of attributes.
    #[must_use]
    pub fn len(self) -> usize {
        match self.0 {
            AttributeStorage::Native(values, _) => values.len(),
            AttributeStorage::Public(values) => values.len(),
        }
    }

    /// Returns whether the start tag has no attributes.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Returns the value of the attribute with this namespace URI and local name.
    ///
    /// The match ignores the prefix. Pass `None` as the namespace for an unprefixed attribute,
    /// because an unprefixed attribute is in no namespace. The value is not copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{Attribute, Attributes, XmlName};
    ///
    /// let list = [
    ///     Attribute { name: XmlName::new("lang"), value: "en" },
    ///     Attribute {
    ///         name: XmlName { local: "id", namespace: Some("urn:books"), prefix: Some("b") },
    ///         value: "7",
    ///     },
    /// ];
    /// let attributes = Attributes::new(&list);
    /// assert_eq!(attributes.get(Some("urn:books"), "id"), Some("7"));
    /// assert_eq!(attributes.get(None, "id"), None);
    /// assert_eq!(attributes.get(None, "lang"), Some("en"));
    /// ```
    #[must_use]
    pub fn get(self, namespace: Option<&str>, local: impl AsRef<str>) -> Option<&'a str> {
        let local = local.as_ref();
        match self.0 {
            AttributeStorage::Native(values, names) => {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Removing the empty-slice shortcut falls through to lookup and iter.find on an empty slice, still yielding None.")]
                values.is_empty() {
                    return None;
                }
                // Each string has one atom, so a name the interner lacks matches no attribute.
                let local = names.get(local)?;
                let namespace = match namespace {
                    Some(uri) => Some(names.get(uri)?),
                    None => None,
                };
                values
                    .iter()
                    .find(|value| {
                        value.name.local == local && value.expanded.namespace == namespace
                    })
                    .map(|value| value.value.as_str())
            }
            AttributeStorage::Public(values) => values
                .iter()
                .find(|attribute| attribute.name.matches(namespace, local))
                .map(|attribute| attribute.value),
        }
    }

    /// Returns an iterator that builds each attribute when it is needed, in source order.
    #[must_use]
    pub fn iter(self) -> AttributesIter<'a> {
        self.into_iter()
    }

    fn at(self, index: usize) -> Option<Attribute<'a>> {
        match self.0 {
            AttributeStorage::Native(values, names) => values.get(index).map(|value| Attribute {
                name: resolve(value.name, value.expanded, names),
                value: value.value.as_str(),
            }),
            AttributeStorage::Public(values) => values.get(index).copied(),
        }
    }
}

impl<'a> From<&'a [Attribute<'a>]> for Attributes<'a> {
    fn from(value: &'a [Attribute<'a>]) -> Self {
        Self::new(value)
    }
}

impl<'a> IntoIterator for Attributes<'a> {
    type Item = Attribute<'a>;
    type IntoIter = AttributesIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        AttributesIter {
            values: self,
            index: 0,
        }
    }
}

/// An iterator over the attributes of a start tag, in source order.
///
/// The `IntoIterator` implementation of [`Attributes`] returns this type. It knows its exact
/// length.
///
/// ```
/// use exemel::model::{Attribute, Attributes, XmlName};
///
/// let list = [
///     Attribute { name: XmlName::new("id"), value: "a1" },
///     Attribute { name: XmlName::new("lang"), value: "en" },
/// ];
/// let mut names = Vec::new();
/// for attribute in Attributes::new(&list) {
///     names.push(attribute.name.local);
/// }
/// assert_eq!(names, ["id", "lang"]);
/// assert_eq!(Attributes::new(&list).into_iter().len(), 2);
/// ```
#[derive(Clone, Debug)]
pub struct AttributesIter<'a> {
    values: Attributes<'a>,
    index: usize,
}

impl<'a> Iterator for AttributesIter<'a> {
    type Item = Attribute<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let value = self.values.at(self.index)?;
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Without the increment, the iterator returns the same attribute indefinitely.")]
        self.index += 1;
        Some(value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let count = self.values.len() - self.index;
        (count, Some(count))
    }
}

impl ExactSizeIterator for AttributesIter<'_> {}
impl FusedIterator for AttributesIter<'_> {}

/// A lazy borrowed view of the namespace declarations on a start tag.
///
/// The view builds each [`NamespaceBinding`] only when you ask for it. The list holds the
/// declarations in source order. Two views are equal when they hold equal declarations in the
/// same order.
///
/// ```
/// use exemel::model::{EventKind, NamespaceBinding, XmlEvent, XmlName};
///
/// let bindings = [NamespaceBinding { prefix: Some("b"), uri: "urn:books" }];
/// let event = XmlEvent::start_element(XmlName::new("library")).with_namespaces(&bindings)?;
/// let EventKind::StartElement { namespaces, .. } = event.kind() else {
///     unreachable!("constructed as a start tag");
/// };
/// assert_eq!(namespaces.len(), 1);
/// assert_eq!(namespaces.iter().next().and_then(|binding| binding.prefix), Some("b"));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Copy)]
pub struct Namespaces<'a>(NamespaceStorage<'a>);

#[derive(Clone, Copy)]
enum NamespaceStorage<'a> {
    Native(&'a [crate::NamespaceBinding], &'a Interner),
    Public(&'a [NamespaceBinding<'a>]),
}

impl fmt::Debug for Namespaces<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Compares resolved declarations in source order, whichever storage backs each side.
impl PartialEq for Namespaces<'_> {
    fn eq(&self, other: &Self) -> bool {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Iterator::eq already checks equal element counts; the explicit length comparison is redundant.")]
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for Namespaces<'_> {}

impl Default for Namespaces<'_> {
    fn default() -> Self {
        Self::new(&[])
    }
}

impl Hash for Namespaces<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len().hash(state);
        for value in *self {
            value.hash(state);
        }
    }
}

impl<'a> Namespaces<'a> {
    /// Creates a view of declarations that you supply, without a copy.
    #[must_use]
    pub const fn new(namespaces: &'a [NamespaceBinding<'a>]) -> Self {
        Self(NamespaceStorage::Public(namespaces))
    }

    /// Returns the number of namespace declarations.
    #[must_use]
    pub fn len(self) -> usize {
        match self.0 {
            NamespaceStorage::Native(values, _) => values.len(),
            NamespaceStorage::Public(values) => values.len(),
        }
    }

    /// Returns whether the start tag has no namespace declarations.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Returns an iterator that builds each declaration when it is needed, in source order.
    #[must_use]
    pub fn iter(self) -> NamespacesIter<'a> {
        self.into_iter()
    }

    fn at(self, index: usize) -> Option<NamespaceBinding<'a>> {
        match self.0 {
            NamespaceStorage::Native(values, names) => {
                values.get(index).map(|value| NamespaceBinding {
                    prefix: value.prefix.map(|atom| names.resolve(atom)),
                    uri: names.resolve(value.uri),
                })
            }
            NamespaceStorage::Public(values) => values.get(index).copied(),
        }
    }
}

impl<'a> From<&'a [NamespaceBinding<'a>]> for Namespaces<'a> {
    fn from(value: &'a [NamespaceBinding<'a>]) -> Self {
        Self::new(value)
    }
}

impl<'a> IntoIterator for Namespaces<'a> {
    type Item = NamespaceBinding<'a>;
    type IntoIter = NamespacesIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        NamespacesIter {
            values: self,
            index: 0,
        }
    }
}

/// An iterator over the namespace declarations of a start tag, in source order.
///
/// The `IntoIterator` implementation of [`Namespaces`] returns this type. It knows its exact
/// length.
///
/// ```
/// use exemel::model::{NamespaceBinding, Namespaces};
///
/// let list = [
///     NamespaceBinding { prefix: None, uri: "urn:catalog" },
///     NamespaceBinding { prefix: Some("b"), uri: "urn:books" },
/// ];
/// let prefixes: Vec<_> = Namespaces::new(&list).into_iter().map(|binding| binding.prefix).collect();
/// assert_eq!(prefixes, [None, Some("b")]);
/// ```
#[derive(Clone, Debug)]
pub struct NamespacesIter<'a> {
    values: Namespaces<'a>,
    index: usize,
}

impl<'a> Iterator for NamespacesIter<'a> {
    type Item = NamespaceBinding<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let value = self.values.at(self.index)?;
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Without the increment, a collector keeps adding the same namespace binding.")]
        self.index += 1;
        Some(value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let count = self.values.len() - self.index;
        (count, Some(count))
    }
}

impl ExactSizeIterator for NamespacesIter<'_> {}
impl FusedIterator for NamespacesIter<'_> {}

/// The borrowed contents of an XML event, as an enum to match on.
///
/// [`XmlEvent::kind`] returns this view of an event. You also pass one to [`XmlEvent::new`] to
/// build an event. The strings borrow the event or the input, so the view copies nothing.
///
/// A reader produces `StartDocument` first and `EndDocument` last. Each `StartElement` has a
/// matching `EndElement`, even for an empty tag. A `Doctype` event comes before the root
/// element.
///
/// # Examples
///
/// Match on the events of a document:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str("<?app mode=fast?><order><!--rush-->2</order>");
/// let mut seen = Vec::new();
/// while let Some(event) = reader.next_event() {
///     seen.push(match event?.kind() {
///         EventKind::StartDocument { .. } => "start document".to_string(),
///         EventKind::ProcessingInstruction { target, data } => format!("pi {target} {data}"),
///         EventKind::StartElement { name, .. } => format!("start {name}"),
///         EventKind::Comment(text) => format!("comment {text}"),
///         EventKind::Text(text) => format!("text {text}"),
///         EventKind::EndElement { name } => format!("end {name}"),
///         EventKind::EndDocument => "end document".to_string(),
///         other => format!("{other:?}"),
///     });
/// }
/// assert_eq!(seen, [
///     "start document", "pi app mode=fast", "start order", "comment rush", "text 2",
///     "end order", "end document",
/// ]);
/// # Ok(())
/// # }
/// ```
///
/// Build an event from a kind:
///
/// ```
/// use exemel::model::{EventKind, XmlEvent};
///
/// let event = XmlEvent::new(EventKind::Comment("generated"));
/// assert!(matches!(event.kind(), EventKind::Comment("generated")));
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EventKind<'a> {
    /// The start of a document. A reader produces this event first.
    StartDocument {
        /// The XML declaration, or `None` when the document has none.
        declaration: Option<&'a Declaration>,
    },
    /// A start tag, such as `<book id="7">`.
    StartElement {
        /// The element name, with its namespace URI resolved.
        name: XmlName<'a>,
        /// The attributes in source order, without the namespace declarations.
        attributes: Attributes<'a>,
        /// The namespace declarations (`xmlns` attributes) on this tag.
        namespaces: Namespaces<'a>,
        /// Whether the source used the empty-tag form, such as `<br/>`.
        ///
        /// An `EndElement` event follows in both cases. The event writers in this crate ignore
        /// this flag. By default, they write a start tag and a separate end tag, such as
        /// `<br></br>`. With
        /// [`WriterOptions::with_self_closing_empty_elements`](crate::stream::WriterOptions::with_self_closing_empty_elements),
        /// they write `<br/>` for each element with no content.
        empty: bool,
    },
    /// An end tag, such as `</book>`. A reader also produces one after an empty tag.
    EndElement {
        /// The element name, with its namespace URI resolved.
        name: XmlName<'a>,
    },
    /// Character data after XML normalization, with references expanded.
    ///
    /// A run of text can arrive as several adjacent `Text` events. To get the whole run, join
    /// the adjacent events.
    Text(&'a str),
    /// The name of a reference that the reader did not expand, such as `amp` or `#65`.
    ///
    /// The name is the text between `&` and `;`. A reader produces this event only when
    /// [`ReaderOptions::with_entity_references_as_events`](crate::stream::ReaderOptions::with_entity_references_as_events)
    /// is on.
    EntityReference(&'a str),
    /// The character data of a CDATA section, without the `<![CDATA[` and `]]>` markers.
    CData(&'a str),
    /// The content of a comment, without the `<!--` and `-->` markers.
    Comment(&'a str),
    /// A processing instruction, such as `<?app mode=fast?>`.
    ProcessingInstruction {
        /// The instruction target, which is the name after `<?`.
        target: &'a str,
        /// The instruction data after the target, without the `?>` marker.
        data: &'a str,
    },
    /// A document type declaration, `<!DOCTYPE ...>`.
    Doctype(DoctypeInfo<'a>),
    /// The end of a document. A reader produces this event last.
    EndDocument,
}

/// One XML event, such as a start tag or a run of text, with borrowed names and text.
///
/// Readers produce events and writers consume them. Call [`Self::kind`] to inspect an event.
/// It returns an [`EventKind`] view that borrows the event and copies nothing.
///
/// The type has two lifetimes. `'names` is the borrow of the source that holds the names, such
/// as a reader. `'input` is the lifetime of the input text. A
/// [`StringEventReader`](crate::stream::adapters::StringEventReader) borrows text from its input
/// string, so [`Self::text_cow`] and [`Self::attribute_cow`] can return that text after the
/// event is gone. The byte and I/O readers use `'static` for `'input`.
///
/// To build an event, call [`Self::new`] or one of the shorter constructors. Two events are
/// equal when their [`kind`](Self::kind) views and their [`event_origin`](Self::event_origin)
/// are equal. A reader event and a constructed event with the same contents are equal.
///
/// ```
/// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
///
/// let attributes = [Attribute { name: XmlName::new("id"), value: "7" }];
/// let event = XmlEvent::start_element(XmlName::new("item")).with_attributes(&attributes)?;
/// let EventKind::StartElement { name, attributes, .. } = event.kind() else {
///     unreachable!("constructed as a start tag");
/// };
/// assert_eq!(name.local, "item");
/// assert_eq!(attributes.get(None, "id"), Some("7"));
/// assert_eq!(XmlEvent::text("hello").text_cow().as_deref(), Some("hello"));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone)]
pub struct XmlEvent<'names, 'input>(
    Storage<'names, 'input>,
    Option<crate::reader::EventOrigin<'names>>,
);

/// The `bool` of each reader variant records whether a non-recovering XML 1.0 parser produced and
/// checked the content. It fits in space the largest variant leaves free, so it does not grow every
/// event that the DOM loaders move.
#[derive(Clone)]
enum Storage<'names, 'input> {
    Owned(crate::XmlEvent<'input>, &'names Interner, bool),
    Borrowed {
        event: &'names crate::XmlEvent<'input>,
        names: &'names Interner,
        checked: bool,
        #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
        input_hint: Option<&'input str>,
        #[cfg(all(
            feature = "xinclude",
            any(feature = "readwrite-dom", feature = "readonly-dom")
        ))]
        reader_options: Option<&'names crate::stream::ReaderOptions>,
    },
    Lending(crate::XmlEvent<'names>, &'names Interner, bool),
    Public(EventKind<'input>),
}

impl fmt::Debug for XmlEvent<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("XmlEvent")
            .field("kind", &self.kind())
            .field("origin", &self.1)
            .finish()
    }
}

impl PartialEq for XmlEvent<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        self.1 == other.1 && self.kind() == other.kind()
    }
}

impl Eq for XmlEvent<'_, '_> {}

impl Hash for XmlEvent<'_, '_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.1.hash(state);
        self.kind().hash(state);
    }
}

impl<'names, 'input> XmlEvent<'names, 'input> {
    /// Creates an event from a kind with borrowed names and values.
    ///
    /// The event has no [`EventOrigin`](crate::model::EventOrigin). Use this constructor for
    /// kinds that have no shorter constructor, such as comments or the document boundaries.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlEvent};
    ///
    /// let events = [
    ///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
    ///     XmlEvent::new(EventKind::Comment("generated")),
    ///     XmlEvent::new(EventKind::EndDocument),
    /// ];
    /// assert_eq!(events[1].kind(), EventKind::Comment("generated"));
    /// assert_eq!(events[1].event_origin(), None);
    /// ```
    #[must_use]
    pub const fn new(kind: EventKind<'input>) -> Self {
        Self(Storage::Public(kind), None)
    }

    /// Creates a start tag without attributes or namespace declarations.
    ///
    /// The tag is not marked empty. To add attributes or declarations, call
    /// [`Self::with_attributes`] and [`Self::with_namespaces`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    ///
    /// let start = XmlEvent::start_element(XmlName::new("book"));
    /// let EventKind::StartElement { name, attributes, empty, .. } = start.kind() else {
    ///     unreachable!("constructed as a start tag");
    /// };
    /// assert_eq!(name.local, "book");
    /// assert!(attributes.is_empty());
    /// assert!(!empty);
    /// ```
    #[must_use]
    pub const fn start_element(name: XmlName<'input>) -> Self {
        Self::new(EventKind::StartElement {
            name,
            attributes: Attributes::new(&[]),
            namespaces: Namespaces::new(&[]),
            empty: false,
        })
    }

    /// Creates an end tag.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    ///
    /// let end = XmlEvent::end_element(XmlName::new("book"));
    /// assert_eq!(end.kind(), EventKind::EndElement { name: XmlName::new("book") });
    /// ```
    #[must_use]
    pub const fn end_element(name: XmlName<'input>) -> Self {
        Self::new(EventKind::EndElement { name })
    }

    /// Creates a text event that borrows its text.
    ///
    /// Pass the text without escapes. A writer escapes characters such as `<` and `&`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlEvent};
    ///
    /// let text = XmlEvent::text("Fish & Chips");
    /// assert_eq!(text.kind(), EventKind::Text("Fish & Chips"));
    /// ```
    #[must_use]
    pub const fn text(text: &'input str) -> Self {
        Self::new(EventKind::Text(text))
    }

    /// Returns the start tag with its attributes replaced by `attributes`.
    ///
    /// The event borrows the slice and does not copy it.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{Attribute, XmlEvent, XmlName};
    ///
    /// let attributes = [Attribute { name: XmlName::new("id"), value: "7" }];
    /// let start = XmlEvent::start_element(XmlName::new("item")).with_attributes(&attributes)?;
    /// assert_eq!(start.attribute_cow(None, "id").as_deref(), Some("7"));
    ///
    /// // Only a start tag can take attributes.
    /// assert!(XmlEvent::text("7").with_attributes(&attributes).is_err());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error if the event is not
    /// a start tag that you built. Events from a reader are also rejected.
    pub fn with_attributes(
        mut self,
        attributes: &'input [Attribute<'input>],
    ) -> crate::Result<Self> {
        if let Storage::Public(EventKind::StartElement {
            attributes: target, ..
        }) = &mut self.0
        {
            *target = Attributes::new(attributes);
            return Ok(self);
        }
        Err(crate::Error::invalid_state(crate::Position::START)
            .with_context("attributes require a constructed start element"))
    }

    /// Returns the start tag with its namespace declarations replaced by `namespaces`.
    ///
    /// The event borrows the slice and does not copy it. The declarations do not change the
    /// [`XmlName`] values of the event. Set the namespace URI in each name yourself.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{NamespaceBinding, XmlEvent, XmlName};
    ///
    /// let bindings = [NamespaceBinding { prefix: None, uri: "urn:books" }];
    /// let name = XmlName { local: "book", namespace: Some("urn:books"), prefix: None };
    /// let start = XmlEvent::start_element(name).with_namespaces(&bindings)?;
    /// assert_ne!(start, XmlEvent::start_element(name));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error if the event is not
    /// a start tag that you built. Events from a reader are also rejected.
    pub fn with_namespaces(
        mut self,
        namespaces: &'input [NamespaceBinding<'input>],
    ) -> crate::Result<Self> {
        if let Storage::Public(EventKind::StartElement {
            namespaces: target, ..
        }) = &mut self.0
        {
            *target = Namespaces::new(namespaces);
            return Ok(self);
        }
        Err(crate::Error::invalid_state(crate::Position::START)
            .with_context("namespaces require a constructed start element"))
    }

    /// Returns a view of the event to match on, without a copy of names, values, or lists.
    #[must_use]
    #[expect(
        clippy::inline_always,
        reason = "fold native and descriptor views into the consuming event match"
    )]
    #[inline(always)]
    pub fn kind(&self) -> EventKind<'_> {
        match &self.0 {
            Storage::Public(kind) => match kind {
                EventKind::StartDocument { declaration } => EventKind::StartDocument {
                    declaration: *declaration,
                },
                EventKind::StartElement {
                    name,
                    attributes,
                    namespaces,
                    empty,
                } => EventKind::StartElement {
                    name: *name,
                    attributes: *attributes,
                    namespaces: *namespaces,
                    empty: *empty,
                },
                EventKind::EndElement { name } => EventKind::EndElement { name: *name },
                EventKind::Text(text) => EventKind::Text(text),
                EventKind::EntityReference(text) => EventKind::EntityReference(text),
                EventKind::CData(text) => EventKind::CData(text),
                EventKind::Comment(text) => EventKind::Comment(text),
                EventKind::ProcessingInstruction { target, data } => {
                    EventKind::ProcessingInstruction { target, data }
                }
                EventKind::Doctype(info) => EventKind::Doctype(DoctypeInfo {
                    name: XmlText::from(info.name.as_str()),
                    public_id: info
                        .public_id
                        .as_ref()
                        .map(|value| XmlText::from(value.as_str())),
                    system_id: info
                        .system_id
                        .as_ref()
                        .map(|value| XmlText::from(value.as_str())),
                }),
                EventKind::EndDocument => EventKind::EndDocument,
            },
            Storage::Owned(event, names, _) | Storage::Lending(event, names, _) => {
                view(event, names)
            }
            Storage::Borrowed { event, names, .. } => view(event, names),
        }
    }

    /// Returns the base-URI boundary that the source attached to this event, if any.
    ///
    /// A reader attaches one to events from an external entity. See
    /// [`EventOrigin`](crate::model::EventOrigin).
    #[must_use]
    pub const fn event_origin(&self) -> Option<crate::reader::EventOrigin<'names>> {
        self.1
    }

    /// Returns the event with its base-URI boundary replaced by `origin`.
    ///
    /// The event borrows the URI and does not copy it.
    #[must_use]
    pub const fn with_origin(mut self, origin: Option<crate::reader::EventOrigin<'names>>) -> Self {
        self.1 = origin;
        self
    }

    /// Whether the event's content is known to be safe for the unchecked document writer.
    #[cfg_attr(
        not(any(
            all(test, feature = "std"),
            feature = "readwrite-dom",
            feature = "readonly-dom"
        )),
        expect(
            dead_code,
            reason = "stores read the flag when they build parsed documents"
        )
    )]
    #[inline]
    pub(crate) const fn is_parser_checked(&self) -> bool {
        match &self.0 {
            Storage::Owned(_, _, checked)
            | Storage::Lending(_, _, checked)
            | Storage::Borrowed { checked, .. } => *checked,
            Storage::Public(_) => false,
        }
    }

    /// Returns the text of a `Text` or `CData` event with the lifetime of the input.
    ///
    /// The result can outlive the event and the borrow of the reader. It borrows the input when
    /// the reader passed the text through unchanged. It is an owned copy when the reader changed
    /// the text or holds it in a reused buffer. The result is `None` for other kinds of events.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::borrow::Cow;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = String::from("<shelf><title>Dune</title><title>Emma</title></shelf>");
    /// let mut reader = StringEventReader::from_str(&xml);
    /// let mut titles: Vec<Cow<'_, str>> = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let Some(text) = event?.text_cow() {
    ///         titles.push(text);
    ///     }
    /// }
    /// // The titles borrow `xml`, not the reader, so they outlive each event.
    /// assert_eq!(titles, ["Dune", "Emma"]);
    /// assert!(titles.iter().all(|title| matches!(title, Cow::Borrowed(_))));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn text_cow(&self) -> Option<Cow<'input, str>> {
        if let Some((event, _)) = self.raw_parts() {
            return match event {
                crate::XmlEvent::Text(value) | crate::XmlEvent::CData(value) => Some(match value {
                    XmlText::Borrowed(value) => Cow::Borrowed(value),
                    XmlText::Owned(value) => Cow::Owned(String::from(value.as_ref())),
                }),
                _ => None,
            };
        }
        match &self.0 {
            Storage::Public(EventKind::Text(value) | EventKind::CData(value)) => {
                Some(Cow::Borrowed(value))
            }
            Storage::Lending(crate::XmlEvent::Text(value) | crate::XmlEvent::CData(value), ..) => {
                Some(Cow::Owned(String::from(value.as_str())))
            }
            _ => None,
        }
    }

    /// Returns the value of one attribute of a start tag with the lifetime of the input.
    ///
    /// The match uses the local name and namespace URI and ignores the prefix. The result can
    /// outlive the event. It borrows the input when the reader passed the value through
    /// unchanged, and it is an owned copy otherwise. The result is `None` if the event is not a
    /// start tag or has no such attribute.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = String::from(r#"<shelf><book id="b1"/><book id="b2"/></shelf>"#);
    /// let mut reader = StringEventReader::from_str(&xml);
    /// let mut ids = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     if let Some(id) = event?.attribute_cow(None, "id") {
    ///         ids.push(id);
    ///     }
    /// }
    /// assert_eq!(ids, ["b1", "b2"]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn attribute_cow(
        &self,
        namespace: Option<&str>,
        local: impl AsRef<str>,
    ) -> Option<Cow<'input, str>> {
        let local = local.as_ref();
        if let Some((crate::XmlEvent::StartElement { attributes, .. }, names)) = self.raw_parts() {
            return attributes
                .iter()
                .find(|attribute| {
                    names.resolve(attribute.expanded.local) == local
                        && attribute.expanded.namespace.map(|atom| names.resolve(atom)) == namespace
                })
                .map(|attribute| match &attribute.value {
                    XmlText::Borrowed(value) => Cow::Borrowed(*value),
                    XmlText::Owned(value) => Cow::Owned(String::from(value.as_ref())),
                });
        }
        if let Storage::Public(EventKind::StartElement { attributes, .. }) = &self.0 {
            return attributes
                .iter()
                .find(|attribute| {
                    attribute.name.local == local && attribute.name.namespace == namespace
                })
                .map(|attribute| Cow::Borrowed(attribute.value));
        }
        if let Storage::Lending(crate::XmlEvent::StartElement { attributes, .. }, names, _) =
            &self.0
        {
            return attributes
                .iter()
                .find(|attribute| {
                    names.resolve(attribute.expanded.local) == local
                        && attribute.expanded.namespace.map(|atom| names.resolve(atom)) == namespace
                })
                .map(|attribute| Cow::Owned(String::from(attribute.value.as_str())));
        }
        None
    }

    #[cfg(any(test, feature = "dom", feature = "internal-bench"))]
    #[inline]
    pub(crate) fn from_raw(event: crate::XmlEvent<'input>, names: &'names Interner) -> Self {
        Self(Storage::Owned(event, names, false), None)
    }

    #[inline]
    pub(crate) fn borrow_raw(
        event: &'names crate::XmlEvent<'input>,
        names: &'names Interner,
    ) -> Self {
        Self(
            Storage::Borrowed {
                event,
                names,
                checked: false,
                #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                input_hint: None,
                #[cfg(all(
                    feature = "xinclude",
                    any(feature = "readwrite-dom", feature = "readonly-dom")
                ))]
                reader_options: None,
            },
            None,
        )
    }

    /// Wrap an event that the crate's parser produced, with its origin and writer check.
    ///
    /// `checked` records whether the parser checked the names and content for the unchecked
    /// document writer.
    #[inline]
    pub(crate) fn from_parsed(
        event: crate::XmlEvent<'input>,
        names: &'names Interner,
        origin: Option<crate::reader::EventOrigin<'names>>,
        checked: bool,
    ) -> Self {
        Self(Storage::Owned(event, names, checked), origin)
    }

    /// Like [`Self::from_parsed`] for an event that borrows the parser's buffers.
    #[inline]
    pub(crate) fn from_lending_parsed(
        event: crate::XmlEvent<'names>,
        names: &'names Interner,
        origin: Option<crate::reader::EventOrigin<'names>>,
        checked: bool,
    ) -> Self {
        Self(Storage::Lending(event, names, checked), origin)
    }

    /// Like [`Self::from_parsed`] for an in-memory event that the reader keeps, carrying optional
    /// start-document reservation and `XInclude` reader-option metadata inline inside the single
    /// `Borrowed` variant.
    #[expect(
        clippy::inline_always,
        reason = "keep the single Borrowed discriminant visible to the consuming pull-reader loop"
    )]
    #[inline(always)]
    pub(crate) fn borrow_parsed_in_memory(
        event: &'names crate::XmlEvent<'input>,
        names: &'names Interner,
        origin: Option<crate::reader::EventOrigin<'names>>,
        checked: bool,
        #[cfg_attr(
            not(any(feature = "readwrite-dom", feature = "readonly-dom")),
            expect(
                unused_variables,
                reason = "only DOM loaders use input reservation hints"
            )
        )]
        input_hint: &'input str,
        #[cfg_attr(
            not(all(
                feature = "xinclude",
                any(feature = "readwrite-dom", feature = "readonly-dom")
            )),
            expect(
                unused_variables,
                reason = "only XInclude loaders inherit outer reader options"
            )
        )]
        reader_options: &'names crate::stream::ReaderOptions,
    ) -> Self {
        Self(
            Storage::Borrowed {
                event,
                names,
                checked,
                #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
                input_hint: Some(input_hint),
                #[cfg(all(
                    feature = "xinclude",
                    any(feature = "readwrite-dom", feature = "readonly-dom")
                ))]
                reader_options: Some(reader_options),
            },
            origin,
        )
    }

    /// Like [`Self::from_parsed`] for a borrowed `StartDocument` event that also carries the
    /// producing reader's options for `XInclude` inheritance.
    #[cfg(feature = "std")]
    #[inline]
    pub(crate) fn borrow_start_document(
        event: &'names crate::XmlEvent<'input>,
        names: &'names Interner,
        origin: Option<crate::reader::EventOrigin<'names>>,
        checked: bool,
        #[cfg_attr(
            not(all(
                feature = "xinclude",
                any(feature = "readwrite-dom", feature = "readonly-dom")
            )),
            expect(
                unused_variables,
                reason = "only XInclude loaders inherit outer reader options"
            )
        )]
        reader_options: &'names crate::stream::ReaderOptions,
    ) -> Self {
        Self(
            Storage::Borrowed {
                event,
                names,
                checked,
                #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
                input_hint: None,
                #[cfg(all(
                    feature = "xinclude",
                    any(feature = "readwrite-dom", feature = "readonly-dom")
                ))]
                reader_options: Some(reader_options),
            },
            origin,
        )
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    #[inline]
    pub(crate) fn input_hint(&self) -> Option<&str> {
        match self.0 {
            Storage::Borrowed {
                event: crate::XmlEvent::StartDocument { .. },
                input_hint,
                ..
            } => input_hint,
            _ => None,
        }
    }

    #[cfg(all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    ))]
    #[inline]
    pub(crate) const fn reader_options(&self) -> Option<&'names crate::stream::ReaderOptions> {
        match self.0 {
            Storage::Borrowed {
                event: crate::XmlEvent::StartDocument { .. },
                reader_options,
                ..
            } => reader_options,
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn raw_parts(&self) -> Option<(&crate::XmlEvent<'input>, &Interner)> {
        match &self.0 {
            Storage::Owned(event, names, _) => Some((event, names)),
            Storage::Borrowed { event, names, .. } => Some((event, names)),
            Storage::Public(_) | Storage::Lending(..) => None,
        }
    }

    #[inline]
    pub(crate) fn lending_raw_parts(&self) -> Option<(&crate::XmlEvent<'_>, &Interner)> {
        match &self.0 {
            Storage::Owned(event, names, _) | Storage::Lending(event, names, _) => {
                Some((event, names))
            }
            Storage::Borrowed { event, names, .. } => Some((event, names)),
            Storage::Public(_) => None,
        }
    }

    #[inline]
    pub(crate) fn public_kind(&self) -> Option<&EventKind<'input>> {
        match &self.0 {
            Storage::Public(kind) => Some(kind),
            Storage::Owned(..) | Storage::Borrowed { .. } | Storage::Lending(..) => None,
        }
    }

    pub(crate) fn to_raw(&self, names: &mut Interner) -> crate::Result<crate::XmlEvent<'_>> {
        convert(self.kind(), names)
    }

    pub(crate) fn to_input_raw(
        &self,
        names: &mut Interner,
    ) -> crate::Result<crate::XmlEvent<'input>> {
        match &self.0 {
            Storage::Public(kind) => convert(kind.clone(), names),
            Storage::Lending(..) => Ok(crate::reader::event_into_owned(convert(
                self.kind(),
                names,
            )?)),
            _ => Err(crate::Error::invalid_state(crate::Position::START)),
        }
    }
}

fn convert<'a>(kind: EventKind<'a>, names: &mut Interner) -> crate::Result<crate::XmlEvent<'a>> {
    use crate::XmlEvent as Raw;
    let intern = |name: XmlName<'_>, names: &mut Interner| -> crate::Result<_> {
        let local = names.try_intern(name.local)?;
        Ok((
            crate::QName {
                prefix: name
                    .prefix
                    .map(|value| names.try_intern(value))
                    .transpose()?,
                local,
            },
            crate::ExpandedName::new(
                name.namespace
                    .map(|value| names.try_intern(value))
                    .transpose()?,
                local,
            ),
        ))
    };
    Ok(match kind {
        EventKind::StartDocument { declaration } => Raw::StartDocument {
            declaration: declaration.cloned(),
        },
        EventKind::StartElement {
            name,
            attributes,
            namespaces,
            empty,
        } => {
            let (name, expanded) = intern(name, names)?;
            let attributes = attributes
                .iter()
                .map(|attribute| {
                    let (name, expanded) = intern(attribute.name, names)?;
                    Ok(crate::Attribute {
                        name,
                        expanded,
                        value: XmlText::from(attribute.value),
                    })
                })
                .collect::<crate::Result<_>>()?;
            let namespaces = namespaces
                .iter()
                .map(|binding| {
                    Ok(crate::NamespaceBinding {
                        prefix: binding
                            .prefix
                            .map(|value| names.try_intern(value))
                            .transpose()?,
                        uri: names.try_intern(binding.uri)?,
                    })
                })
                .collect::<crate::Result<_>>()?;
            Raw::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                empty,
            }
        }
        EventKind::EndElement { name } => {
            let (name, expanded) = intern(name, names)?;
            Raw::EndElement { name, expanded }
        }
        EventKind::Text(value) => Raw::Text(XmlText::from(value)),
        EventKind::EntityReference(value) => Raw::EntityReference(XmlText::from(value)),
        EventKind::CData(value) => Raw::CData(XmlText::from(value)),
        EventKind::Comment(value) => Raw::Comment(XmlText::from(value)),
        EventKind::ProcessingInstruction { target, data } => Raw::ProcessingInstruction {
            target: XmlText::from(target),
            data: XmlText::from(data),
        },
        EventKind::Doctype(info) => Raw::Doctype(info),
        EventKind::EndDocument => Raw::EndDocument,
    })
}

#[expect(
    clippy::inline_always,
    reason = "per-event name projection; out-of-line calls dominate streaming event loops"
)]
#[inline(always)]
fn resolve(name: crate::QName, expanded: crate::ExpandedName, names: &Interner) -> XmlName<'_> {
    XmlName {
        local: names.resolve(name.local),
        prefix: name.prefix.map(|atom| names.resolve(atom)),
        namespace: expanded.namespace.map(|atom| names.resolve(atom)),
    }
}

#[inline(always)]
fn view<'a>(event: &'a crate::XmlEvent<'a>, names: &'a Interner) -> EventKind<'a> {
    use crate::XmlEvent as Raw;
    match event {
        Raw::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            empty,
        } => EventKind::StartElement {
            name: resolve(*name, *expanded, names),
            attributes: Attributes(AttributeStorage::Native(attributes, names)),
            namespaces: Namespaces(NamespaceStorage::Native(namespaces, names)),
            empty: *empty,
        },
        Raw::EndElement { name, expanded } => EventKind::EndElement {
            name: resolve(*name, *expanded, names),
        },
        Raw::Text(value) => EventKind::Text(value.as_str()),
        Raw::StartDocument { declaration } => EventKind::StartDocument {
            declaration: declaration.as_ref(),
        },
        Raw::EntityReference(value) => EventKind::EntityReference(value.as_str()),
        Raw::CData(value) => EventKind::CData(value.as_str()),
        Raw::Comment(value) => EventKind::Comment(value.as_str()),
        Raw::ProcessingInstruction { target, data } => EventKind::ProcessingInstruction {
            target: target.as_str(),
            data: data.as_str(),
        },
        Raw::Doctype(info) => view_doctype(info),
        Raw::EndDocument => EventKind::EndDocument,
    }
}

#[cold]
#[inline(never)]
fn view_doctype<'a>(info: &'a DoctypeInfo<'a>) -> EventKind<'a> {
    EventKind::Doctype(DoctypeInfo {
        name: XmlText::from(info.name.as_str()),
        public_id: info
            .public_id
            .as_ref()
            .map(|value| XmlText::from(value.as_str())),
        system_id: info
            .system_id
            .as_ref()
            .map(|value| XmlText::from(value.as_str())),
    })
}

#[cfg(test)]
mod tests {
    use super::{EventKind, XmlEvent};
    use crate::{ErrorCategory, Interner};
    use alloc::borrow::Cow;
    use core::ptr;

    #[test]
    fn dec10_native_attribute_lookup_requires_both_expanded_name_components() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:b='urn:b' a:wrong='x' b:code='y' a:code='right'/>",
        );
        reader
            .next_raw_event()
            .expect("document event")
            .expect("valid document start");
        let raw = reader
            .next_raw_event()
            .expect("root event")
            .expect("valid root attributes");
        let event = XmlEvent::borrow_raw(&raw, reader.interner());
        assert_eq!(
            event.attribute_cow(Some("urn:a"), "code").as_deref(),
            Some("right")
        );
        assert_eq!(event.attribute_cow(Some("urn:a"), "missing"), None);
        assert_eq!(event.attribute_cow(Some("urn:missing"), "code"), None);
        let lending: XmlEvent<'_, 'static> =
            XmlEvent::from_lending_parsed(raw, reader.interner(), None, false);
        let retained = lending
            .attribute_cow(Some("urn:a"), "code")
            .expect("the lending event resolves both name components");
        assert!(matches!(retained, Cow::Owned(_)));
        assert_eq!(retained, "right");
        assert_eq!(lending.attribute_cow(Some("urn:a"), "missing"), None);
        assert_eq!(lending.attribute_cow(Some("urn:missing"), "code"), None);
    }

    #[test]
    fn lending_text_copies_only_when_retained_with_an_input_lifetime() {
        use alloc::{borrow::Cow, string::String};

        let retained: Cow<'static, str>;
        let converted: crate::XmlEvent<'static> = {
            let input = String::from("borrowed buffer text");
            let names = Interner::new();
            let event: XmlEvent<'_, 'static> = XmlEvent::from_lending_parsed(
                crate::XmlEvent::Text(crate::XmlText::from(input.as_str())),
                &names,
                None,
                false,
            );
            let (raw, _) = event.lending_raw_parts().expect("native lending pieces");
            assert!(
                matches!(raw, crate::XmlEvent::Text(crate::XmlText::Borrowed(text))
                if ptr::eq(text.as_ptr(), input.as_ptr()))
            );
            assert!(event.raw_parts().is_none());
            retained = event.text_cow().expect("retained text");
            assert!(matches!(&retained, Cow::Owned(_)));
            event
                .to_input_raw(&mut Interner::new())
                .expect("lending text can be retained by copying")
        };
        assert_eq!(retained, "borrowed buffer text");
        assert!(matches!(converted, crate::XmlEvent::Text(text)
            if text.as_str() == "borrowed buffer text"));
    }

    #[test]
    fn native_views_keep_their_name_owner_and_reject_input_lifetime_conversion() {
        let names = Interner::new();
        let raw = crate::XmlEvent::Text(crate::XmlText::from("body"));
        let mut target = Interner::new();
        let initial_names = target.len();
        for event in [
            XmlEvent::borrow_raw(&raw, &names),
            XmlEvent::from_raw(crate::XmlEvent::Text(crate::XmlText::from("body")), &names),
        ] {
            assert!(matches!(event.kind(), EventKind::Text("body")));
            assert!(event.public_kind().is_none());
            let (_, owner) = event.raw_parts().expect("native storage retains its names");
            assert!(ptr::eq(owner, &raw const names));
            let error = event
                .to_input_raw(&mut target)
                .expect_err("native storage cannot acquire the caller's input lifetime");
            assert_eq!(error.category(), ErrorCategory::InvalidState);
            assert_eq!(target.len(), initial_names);
        }
        let public = XmlEvent::new(EventKind::Text("body"));
        assert!(public.raw_parts().is_none());
        assert!(matches!(
            public.to_input_raw(&mut target).expect("input-borrowed text"),
            crate::XmlEvent::Text(text) if text.as_str() == "body"
        ));
    }

    #[test]
    fn convert_propagates_interner_capacity_failures_across_name_and_binding_fields() {
        use super::{Attribute, NamespaceBinding, XmlName};

        let attrs = [Attribute {
            name: XmlName {
                local: "a",
                prefix: Some("ap"),
                namespace: Some("urn:a"),
            },
            value: "v",
        }];
        let bindings = [NamespaceBinding {
            prefix: Some("np"),
            uri: "urn:n",
        }];
        let event = XmlEvent::start_element(XmlName {
            local: "elem",
            prefix: Some("ep"),
            namespace: Some("urn:e"),
        })
        .with_attributes(&attrs)
        .expect("start element accepts attributes")
        .with_namespaces(&bindings)
        .expect("start element accepts namespaces");

        let baseline = Interner::new().len();
        // Incrementally relax the interner count limit to hit every `try_intern` failure site:
        // element local, element prefix, element namespace, attribute intern, binding prefix, binding uri.
        for extra in 0..8 {
            let mut names = Interner::new();
            names.set_capacity_limits(baseline + extra, usize::MAX);
            let error = event
                .to_input_raw(&mut names)
                .expect_err("tight interner capacity must fail conversion");
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        }

        let mut names = Interner::new();
        names.set_capacity_limits(baseline + 8, usize::MAX);
        assert!(matches!(
            event
                .to_input_raw(&mut names)
                .expect("sufficient interner capacity converts start element"),
            crate::XmlEvent::StartElement { .. }
        ));

        // EndElement also propagates interner capacity failure cleanly.
        let mut tight = Interner::new();
        tight.set_capacity_limits(baseline, usize::MAX);
        let end_error = XmlEvent::end_element(XmlName::new("elem"))
            .to_input_raw(&mut tight)
            .expect_err("tight interner capacity must fail EndElement conversion");
        assert_eq!(end_error.category(), ErrorCategory::ResourceLimit);

        // Storage::Lending also propagates convert failure cleanly in to_input_raw.
        let mut source_names = Interner::new();
        let local = source_names.intern("lending_elem");
        let raw_end = crate::XmlEvent::EndElement {
            name: crate::QName {
                prefix: None,
                local,
            },
            expanded: crate::ExpandedName::new(None, local),
        };
        let lending: XmlEvent<'_, 'static> =
            XmlEvent::from_lending_parsed(raw_end, &source_names, None, false);
        let mut tight_lending = Interner::new();
        tight_lending.set_capacity_limits(baseline, usize::MAX);
        let lending_error = lending
            .to_input_raw(&mut tight_lending)
            .expect_err("tight interner capacity must fail lending conversion");
        assert_eq!(lending_error.category(), ErrorCategory::ResourceLimit);
    }

    #[test]
    fn hash_and_from_implementations_preserve_lengths_elements_and_origins() {
        use super::{Attribute, Attributes, NamespaceBinding, Namespaces, XmlName};
        use alloc::vec::Vec;
        use core::hash::{Hash, Hasher};

        #[derive(Default)]
        struct RecordingHasher(Vec<u8>);

        impl Hasher for RecordingHasher {
            fn finish(&self) -> u64 {
                0
            }

            fn write(&mut self, bytes: &[u8]) {
                self.0.extend_from_slice(bytes);
            }
        }

        fn hash_bytes<T: Hash>(value: &T) -> Vec<u8> {
            let mut hasher = RecordingHasher::default();
            value.hash(&mut hasher);
            hasher.0
        }

        let a1 = Attribute {
            name: XmlName::new("a"),
            value: "1",
        };
        let a2 = Attribute {
            name: XmlName::new("b"),
            value: "2",
        };
        let attrs_one = [a1];
        let attrs_other = [a2];
        let attrs_both = [a1, a2];
        let from_attrs = Attributes::from(&attrs_one[..]);
        assert_eq!(from_attrs.len(), 1);
        assert_eq!(from_attrs.get(None, "a"), Some("1"));
        assert_ne!(
            hash_bytes(&Attributes::new(&attrs_one)),
            hash_bytes(&Attributes::new(&attrs_other))
        );
        assert_ne!(
            hash_bytes(&(Attributes::new(&attrs_one), Attributes::new(&attrs_other))),
            hash_bytes(&(Attributes::new(&attrs_both), Attributes::new(&[])))
        );

        let n1 = NamespaceBinding {
            prefix: Some("p1"),
            uri: "urn:1",
        };
        let n2 = NamespaceBinding {
            prefix: Some("p2"),
            uri: "urn:2",
        };
        let ns_one = [n1];
        let ns_other = [n2];
        let ns_both = [n1, n2];
        let from_ns = Namespaces::from(&ns_one[..]);
        assert_eq!(from_ns.len(), 1);
        assert_eq!(from_ns.iter().next(), Some(n1));
        assert_ne!(
            hash_bytes(&Namespaces::new(&ns_one)),
            hash_bytes(&Namespaces::new(&ns_other))
        );
        assert_ne!(
            hash_bytes(&(Namespaces::new(&ns_one), Namespaces::new(&ns_other))),
            hash_bytes(&(Namespaces::new(&ns_both), Namespaces::new(&[])))
        );

        let origin = crate::reader::EventOrigin::new("https://example.test/doc.xml");
        let e1 = XmlEvent::text("alpha");
        let e2 = XmlEvent::text("beta");
        let e1_with_origin = XmlEvent::text("alpha").with_origin(Some(origin));
        assert_ne!(hash_bytes(&e1), hash_bytes(&e2));
        assert_ne!(hash_bytes(&e1), hash_bytes(&e1_with_origin));
    }

    #[test]
    #[cfg(feature = "std")]
    fn borrow_start_document_preserves_origin() {
        let names = Interner::new();
        let raw = crate::XmlEvent::StartDocument { declaration: None };
        let options = crate::stream::ReaderOptions::default();
        let origin = crate::reader::EventOrigin::new("https://example.test/base.xml");
        let event = XmlEvent::borrow_start_document(&raw, &names, Some(origin), true, &options);
        assert_eq!(event.event_origin(), Some(origin));
    }

    #[test]
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn input_hint_is_returned_only_for_in_memory_start_document() {
        let names = Interner::new();
        let options = crate::stream::ReaderOptions::default();
        let start_doc = crate::XmlEvent::StartDocument { declaration: None };
        let event =
            XmlEvent::borrow_parsed_in_memory(&start_doc, &names, None, true, "<root/>", &options);
        assert_eq!(event.input_hint(), Some("<root/>"));

        let text = crate::XmlEvent::Text(crate::XmlText::from("body"));
        let non_start =
            XmlEvent::borrow_parsed_in_memory(&text, &names, None, true, "<root/>", &options);
        assert_eq!(non_start.input_hint(), None);
    }
}
