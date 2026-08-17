//! A compact read-only document for navigating XML trees.
#![cfg_attr(
    not(feature = "readonly-dom"),
    expect(
        unreachable_pub,
        reason = "XInclude reuses the store privately for resource selection"
    )
)]

#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::dom::DocumentFilter;
#[cfg(all(
    test,
    any(
        feature = "schematron",
        feature = "xsd",
        all(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
use crate::dom::LegacyNavigatorExt;
use crate::dom::{LegacyNavigator, NodeSource};
mod ro_builder;

pub(crate) use ro_builder::RoBuilder;

#[cfg(feature = "readwrite-dom")]
use crate::dom::Document;
#[cfg(feature = "readonly-dom")]
use crate::dom::Events;
#[cfg(all(test, feature = "std"))]
use crate::dom::campaign_work::{self, Work};
use crate::dom::doc_tag::DocTag;
#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::dom::document_sink::{
    MAX_RAW_NAME_LEN, NamespacedRawSink, ResolvedRawAttr, parse_raw_attributes,
    parse_simple_attributes, parse_simple_qname, resolve_raw_prefix, valid_namespace_binding,
};
use crate::dom::id_attribute::{IdAttribute, IdMatcher};
use crate::dom::node_data::DoctypeData;
use crate::dom::node_index::NodeIndex;
use crate::dom::{DocumentHandle, Navigator, NodeHandle, NodeRef};
#[cfg(feature = "readonly-dom")]
use crate::dom::{ElementHandle, ElementRef, WriterChunks};
use crate::{Atom, Declaration, Error, ExpandedName, Interner, NodeKind, Position, QName, Result};
#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::{XML_NS_URI, XMLNS_NS_URI};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
#[cfg(feature = "readonly-dom")]
use bytesbuf::mem::Memory;
#[cfg(all(test, feature = "std"))]
use core::cell::Cell;
use core::cmp::Ordering;
#[cfg(feature = "readonly-dom")]
use core::iter;
use core::ops::Range;
use core::result;
use core::str;
#[cfg(feature = "std")]
use std::fs;

#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::reader::{RawAttrs, RawEvent, RawReader};
#[cfg(feature = "readonly-dom")]
use crate::sink::{Sink, SinkAttr, SinkNs, forward_event};
#[cfg(feature = "readonly-dom")]
use crate::stream::WriterOptions;
#[cfg(all(feature = "std", feature = "readonly-dom"))]
use crate::stream::adapters::IoEventWriter;
#[cfg(feature = "readonly-dom")]
use crate::writer::{PrevalidatedPushWriter, PushWriter};
#[cfg(feature = "readonly-dom")]
use smallvec::SmallVec;
#[cfg(all(feature = "std", feature = "readonly-dom"))]
use std::io::{self, Write};
#[cfg(all(feature = "std", feature = "readonly-dom"))]
use std::path::Path;

/// A compact XML document that you can read but not change.
///
/// Use `ReadOnlyDocument` when you only read and navigate a tree. It needs the `readonly-dom`
/// feature. For a tree that you can edit, use `Document` (feature `readwrite-dom`). Both types
/// implement [`Navigator`], so the same navigation code works with both. To get an editable copy,
/// call `Document::from_document`.
///
/// Each document has its own identity. A copy or a conversion gets a new identity, so it does not
/// accept the handles of its source. A `ReadOnlyDocument` is `Send` and `Sync`, so many threads can
/// read it at the same time.
///
/// # Examples
///
/// Parse a document and navigate it:
///
/// ```
/// # #[cfg(feature = "readonly-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root><item/><item/></root>"))?;
/// let root = doc.document_element().ok_or("missing root")?;
/// assert_eq!(root.as_node().child_elements().count(), 2);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readonly-dom"))]
/// # fn main() {}
/// ```
///
/// Make a compact copy of an editable `Document`:
///
/// ```
/// # #[cfg(all(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, ReadOnlyDocument};
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut doc = Document::new()?;
/// doc.append_element("root")?.set_text("hello")?;
/// let compact = ReadOnlyDocument::try_from(&doc)?;
/// assert_eq!(compact.to_xml_string()?, "<root>hello</root>");
/// # Ok(())
/// # }
/// # #[cfg(not(all(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// # Capacity limits
///
/// A document can hold about 4.29 billion nodes (`u32::MAX`). All character data together must be
/// at least one byte smaller than 4 GiB.
///
/// Parsing and building from events return [`Error::capacity_exceeded`] if the input goes over a
/// limit. [`from_document`](Self::from_document) copies any navigator, and the conversion
/// `TryFrom<&Document>` copies a `Document`. Both return the same capacity errors. Because a copy
/// can fail, there is no `From` conversion:
///
/// ```compile_fail
/// use exemel::dom::ReadOnlyDocument;
///
/// fn copy(source: &ReadOnlyDocument) -> ReadOnlyDocument {
///     // Does not compile. Use `ReadOnlyDocument::from_document` instead.
///     source.into()
/// }
/// ```
///
/// These limits protect the storage. They are not good limits for input. For input that you do not
/// trust, set stricter limits on the reader.
///
/// Node positions are private. Use node handles to refer to nodes.
///
/// ```compile_fail,E0599
/// use exemel::dom::{Navigator, ReadOnlyDocument};
/// fn kind(source: &ReadOnlyDocument) {
///     source.storage_kind(7);
/// }
/// ```
#[derive(Debug)]
pub struct ReadOnlyDocument {
    /// Always-on identity shared by this document's retained handles.
    tag: DocTag,
    interner: Interner,
    declaration: Option<Declaration>,
    base_uri: Option<String>,
    doctypes: Vec<(NodeHandle, DoctypeData)>,
    rows: Vec<NodeRow>,
    copy_limit: usize,
    child_order: Vec<(NodeIndex, u32)>,
    /// All text/attribute/comment/PI (and namespace-URI) values concatenated into one buffer; each
    /// node's slice is stored in its packed row. One allocation for all values gives better
    /// locality than a `Box<str>` per node.
    text_buf: String,
    #[cfg(feature = "readonly-dom")]
    parsed_validated: bool,
    /// Per-node `(offset, len)` into `text_buf`; `offset == NO_TEXT` means the node has no value.
    id_attributes: Vec<IdAttribute>,
    /// ID text spans and owner elements. Keys borrow `text_buf`.
    id_index: Vec<((u32, u32), NodeIndex)>,
    /// DTD-declared unparsed (`NDATA`) general entities, `name -> system identifier`. Mirrors
    /// `Document::unparsed_entities`; without it this store would inherit the `Navigator` defaults
    /// and answer `unparsed-entity-uri()` and `xs:ENTITY` validation wrongly.
    unparsed_entities: BTreeMap<Box<str>, Box<str>>,
    entity_origins: crate::dom::entity_origins::EntityOrigins,
    /// One copy per document, not per node; see [`Limits`].
    limits: Limits,
}

#[derive(Clone, Copy, Debug)]
struct NodeRow {
    kind: NodeKind,
    links: NodeLinks,
    expanded_ns: Option<Atom>,
    qname: Option<QName>,
    text_span: (u32, u32),
}

impl Default for NodeRow {
    fn default() -> Self {
        Self {
            kind: NodeKind::Document,
            links: NodeLinks::default(),
            expanded_ns: None,
            qname: None,
            text_span: (
                NO_TEXT,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "NO_TEXT makes this length unobservable; setting actual text replaces the complete span.")]
                0,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NodeLinks {
    parent: Option<NodeIndex>,
    // Tree nodes use this as `first_child`; attributes and namespaces use it as their chain link.
    first_child_or_next: Option<NodeIndex>,
    next_sibling: Option<NodeIndex>,
    prev_sibling: Option<NodeIndex>,
    first_attribute: Option<NodeIndex>,
    first_namespace: Option<NodeIndex>,
    attribute_count: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<NodeLinks>() == 28, "NodeLinks must stay 28 bytes");
    assert!(size_of::<NodeRow>() == 52, "NodeRow must stay 52 bytes");
};

/// A capacity error naming the arena that filled up.
fn capacity_error(what: &str) -> Error {
    Error::capacity_exceeded(Position::START).with_context(format!("{what} limit reached"))
}

/// A value length as a `u32`, or a capacity error. Unlike an offset, a length may be `u32::MAX`:
/// only the offset carries the "no value" meaning.
#[expect(
    clippy::inline_always,
    reason = "combine repeated packed text length checks in preflight and append"
)]
#[inline(always)]
fn text_len(len: usize, limit: usize) -> Result<u32> {
    u32::try_from(len)
        .ok()
        .filter(|_| len <= limit)
        .ok_or_else(|| capacity_error("value length"))
}

/// Accept a node count of at most `limit`.
fn node_count_within(count: usize, limit: usize) -> Result<usize> {
    if count > limit {
        return Err(capacity_error("node count"));
    }
    Ok(count)
}

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    static COPY_PREFLIGHT_VISITS: Cell<usize> = const { Cell::new(0) };
}

/// Count the rows and child-order entries a copy needs, stopping at `limit`.
fn reachable_node_count<N: Navigator + ?Sized>(
    root: NodeRef<'_, N>,
    limit: usize,
) -> Result<(usize, usize)> {
    root.descendants()
        .try_fold((2_usize, 1_usize), |(count, tree_count), node| {
            #[cfg(all(test, feature = "std"))]
            COPY_PREFLIGHT_VISITS.with(|visits| visits.set(visits.get() + 1));
            let rows = 1 + node.attribute_nodes().count() + node.namespace_nodes().count();
            Ok((
                node_count_within(count.saturating_add(rows), limit)?,
                tree_count + 1,
            ))
        })
}

/// The offset after a value of `len` bytes that starts at `offset`.
fn text_end(offset: usize, len: usize, limit: usize) -> Result<usize> {
    offset
        .checked_add(len)
        .filter(|&end| end <= limit)
        .ok_or_else(|| capacity_error("text arena"))
}

/// The text-span offset that means "this node has no value".
///
/// Reserving it makes it an *invalid* offset, so the largest storable offset is `u32::MAX - 1`:
/// a value written at exactly `u32::MAX` would be read back as "no value" and silently lost.
const NO_TEXT: u32 = u32::MAX;

/// The ceilings the packed representation imposes, held as data so a test can lower them instead of
/// allocating four gigabytes to reach them. Production construction always uses [`Limits::MAX`].
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// Exclusive upper bound on the node count (a node index must fit in a `u32`).
    nodes: usize,
    /// Exclusive upper bound on the text arena's length in bytes. `NO_TEXT` is excluded, so the
    /// largest valid offset is one below it.
    text: usize,
    value: usize,
    end: usize,
}

impl Limits {
    const MAX: Self = Self {
        nodes: u32::MAX as usize,
        text: NO_TEXT as usize,
        value: u32::MAX as usize,
        end: usize::MAX,
    };
}

#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
impl ReadOnlyDocument {
    /// Lower this store's ceilings so a test can reach them.
    ///
    /// The real ceilings need four gigabytes of text or four billion nodes to reach, which no test
    /// can allocate — so without a seam here the guards at those ceilings are code nothing can
    /// execute. Injecting a small ceiling exercises exactly the same comparisons.
    fn with_limits(mut self, nodes: usize, text: usize) -> Self {
        self.limits = Limits {
            nodes,
            text,
            ..Limits::MAX
        };
        self
    }
}

#[cfg(feature = "readwrite-dom")]
impl TryFrom<&Document> for ReadOnlyDocument {
    type Error = Error;

    /// Copies `doc` into a new `ReadOnlyDocument` with a new identity.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the copy does not fit in the storage.
    fn try_from(doc: &Document) -> Result<Self> {
        Self::from_document(doc)
    }
}

impl ReadOnlyDocument {
    #[cfg(all(test, feature = "xsd"))]
    pub(crate) fn new() -> Result<Self> {
        Ok(RoBuilder::new_fragment()?.finish())
    }

    #[cfg(feature = "readonly-dom")]
    pub(crate) fn parse_str_internal(xml: &str) -> Result<Self> {
        RoBuilder::parse_str(xml)
    }

    /// Returns the XML declaration of the document, or `None` if the document has no declaration.
    ///
    /// The XML declaration is the `<?xml ...?>` line at the start of a document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<?xml version="1.0" encoding="UTF-8"?><root/>"#;
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let declaration = doc.declaration().ok_or("missing declaration")?;
    /// assert_eq!(declaration.version.as_deref(), Some("1.0"));
    /// assert_eq!(declaration.encoding.as_deref(), Some("UTF-8"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn declaration(&self) -> Option<&Declaration> {
        self.declaration.as_ref()
    }

    /// Returns the URI of the source of this document, or `None` if the URI is not known.
    ///
    /// A document that you load from a file has the absolute `file:` URI of the file. `xml:base`
    /// attributes in the document do not change this value.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>"))?;
    /// assert_eq!(doc.base_uri(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    /// The kind of a node.
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub(crate) fn kind(&self, id: NodeHandle) -> NodeKind {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 70405839b045: LegacyNavigator::kind resolves and validates the same handle before reading its kind.")]
        self.slot(id);
        LegacyNavigator::kind(self, id)
    }

    /// Returns the handle of the document node.
    ///
    /// The document node is the parent of the top element. It is not the top element itself. Use
    /// [`Self::document_element_handle`] for the top element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>"))?;
    /// let document_node = doc.resolve_document(doc.root_handle())?;
    /// assert_eq!(document_node, doc.root());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn root_handle(&self) -> DocumentHandle {
        DocumentHandle::new(LegacyNavigator::root_handle(self))
    }

    /// Returns the handle of the top element, or `None` if the document has no element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>"))?;
    /// let root = doc.document_element_handle().ok_or("missing root")?;
    /// assert_eq!(doc.resolve_element(root)?.local_name(), "root");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn document_element_handle(&self) -> Option<ElementHandle> {
        LegacyNavigator::document_element_handle(self).map(ElementHandle::new)
    }

    /// The next content sibling of a node.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn cursor_next_sibling(&self, id: NodeHandle) -> Option<NodeHandle> {
        self.slot(id);
        LegacyNavigator::cursor_next_sibling(self, id)
    }

    /// The previous content sibling of a node.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn cursor_prev_sibling(&self, id: NodeHandle) -> Option<NodeHandle> {
        self.slot(id);
        LegacyNavigator::cursor_prev_sibling(self, id)
    }

    /// The element children of a node.
    #[cfg(all(
        test,
        any(
            feature = "schematron",
            feature = "xsd",
            all(feature = "readwrite-dom", feature = "readonly-dom")
        )
    ))]
    pub(crate) fn child_elements(
        &self,
        id: NodeHandle,
    ) -> impl Iterator<Item = ElementRef<'_, Self>> + '_ {
        self.slot(id);
        LegacyNavigatorExt::cursor_child_elements(self, id)
            .map(|node| ElementRef::new(NodeRef::new(self, node)))
    }

    /// Returns the first element with an ID attribute that has the value `id`.
    ///
    /// An ID attribute is an `xml:id` attribute or an attribute that the DTD declares with the `ID`
    /// type. An attribute with the plain name `id` is not an ID attribute.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list><item xml:id="a">first</item><item xml:id="b">second</item></list>"#;
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.element_by_id("b").ok_or("missing item")?;
    /// assert_eq!(item.as_node().string_value(), "second");
    /// assert!(doc.element_by_id("c").is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn element_by_id(&self, id: impl AsRef<str>) -> Option<ElementRef<'_, Self>> {
        LegacyNavigator::cursor_element_by_id(self, id.as_ref())
            .map(|node| ElementRef::new(NodeRef::new(self, node)))
    }

    /// Returns `true` if the DTD declares `name` as an unparsed entity.
    ///
    /// An unparsed entity has an `NDATA` part, for example `<!ENTITY picture SYSTEM "photo.jpg"
    /// NDATA jpeg>`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// let xml = r#"<!DOCTYPE photo [
    ///   <!NOTATION jpeg SYSTEM "image/jpeg">
    ///   <!ENTITY picture SYSTEM "photo.jpg" NDATA jpeg>
    /// ]>
    /// <photo/>"#;
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// assert!(doc.is_unparsed_entity("picture"));
    /// assert!(!doc.is_unparsed_entity("other"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn is_unparsed_entity(&self, name: impl AsRef<str>) -> bool {
        Navigator::is_unparsed_entity(self, name.as_ref())
    }

    /// Returns the system identifier of the unparsed entity `name`.
    ///
    /// Returns `None` if the DTD does not declare `name`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// let xml = r#"<!DOCTYPE photo [
    ///   <!NOTATION jpeg SYSTEM "image/jpeg">
    ///   <!ENTITY picture SYSTEM "photo.jpg" NDATA jpeg>
    /// ]>
    /// <photo/>"#;
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// assert_eq!(doc.unparsed_entity_uri("picture"), Some("photo.jpg"));
    /// assert_eq!(doc.unparsed_entity_uri("other"), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    #[cfg(feature = "readonly-dom")]
    pub fn unparsed_entity_uri(&self, name: impl AsRef<str>) -> Option<&str> {
        Navigator::unparsed_entity_uri(self, name.as_ref())
    }

    /// Copies any navigator, such as a `Document`, into a new `ReadOnlyDocument`.
    ///
    /// The source can be a concrete document or a `dyn Navigator`. The copy keeps the XML
    /// declaration, the base URI, the kinds, names, and values of the nodes, and the declared ID
    /// attributes. It keeps the document type details and the unparsed entities only if the source
    /// gives them through [`Navigator`]. A copy between the native stores also keeps the entity
    /// origins. Typed annotations are not copied.
    ///
    /// The copy has a new identity, so handles from the source do not work in it.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::dom::Navigator;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str("<root><item/></root>"))?;
    /// let navigator: &dyn Navigator = &source;
    /// let copy = ReadOnlyDocument::from_document(navigator)?;
    /// assert_eq!(copy.to_xml_string()?, "<root><item></item></root>");
    /// assert!(copy.resolve(source.root_handle()).is_err());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`Error::capacity_exceeded`] if the nodes or the text do not fit in the storage.
    /// Returns an error if the root of the source is not a document node. Also returns an error if
    /// the source does not give a detail that a node needs.
    pub fn from_document(doc: &(impl Navigator + ?Sized)) -> Result<Self> {
        Self::from_document_with_limits(doc, Limits::MAX)
    }

    fn from_document_with_limits(doc: &(impl Navigator + ?Sized), limits: Limits) -> Result<Self> {
        let root = NodeRef::from_position(doc, doc.storage_root());
        if root.kind() != NodeKind::Document {
            return Err(Error::malformed_tag(Position::START)
                .with_context("navigator root must be a document node"));
        }
        let (count, tree_count) = match doc.storage_copy_capacity() {
            Some((count, tree_count)) => (node_count_within(count, limits.nodes)?, tree_count),
            // Count reachable nodes only. Custom source positions can be sparse.
            None => reachable_node_count(root, limits.nodes)?,
        };
        let mut this = Self::with_copy_capacity(count)?;
        this.limits = limits;
        this.child_order = Vec::with_capacity(tree_count);
        this.interner.clone_from(doc.interner());
        this.declaration = doc.declaration().cloned();
        this.base_uri = doc.base_uri().map(String::from);
        doc.raw_for_each_declared_id_attribute(&mut |name| {
            this.id_attributes.push(IdAttribute::Global(name));
        });
        doc.storage_for_each_scoped_id_attribute(&mut |element, attribute| {
            this.id_attributes
                .push(IdAttribute::Scoped { element, attribute });
        });
        doc.for_each_unparsed_entity(&mut |name, uri| {
            this.unparsed_entities.insert(name.into(), uri.into());
        });
        this.copy_tree(root)?;
        this.finish_id_index();
        this.shrink_to_fit();
        Ok(this)
    }

    /// Serialize and flush a synchronous I/O destination with explicit options.
    ///
    /// # Errors
    /// Returns the original write or flush error; XML errors retain their source.
    #[cfg(all(feature = "std", feature = "readonly-dom"))]
    pub(crate) fn to_io_writer_with_options(
        &self,
        sink: impl Write,
        options: &WriterOptions,
    ) -> io::Result<()> {
        super::super::serialization::validate_document(self.root().as_node(), options)
            .map_err(super::super::serialization::into_io_error)?;
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::with_options(sink, options.clone(), &memory);
        let result = (|| {
            let mut reader = self.events();
            while let Some(event) = reader.next_raw_event() {
                let event = event?;
                if options.fragments()
                    && matches!(
                        event,
                        crate::XmlEvent::StartDocument { .. } | crate::XmlEvent::EndDocument
                    )
                {
                    continue;
                }
                writer.push_raw(&event, reader.interner())?;
            }
            writer.finish()
        })();
        result.map_err(super::super::serialization::into_io_error)
    }

    /// Returns the whole document written as an XML string.
    ///
    /// The string starts with an XML declaration only if the source document has one.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a><b>text</b></a>"))?;
    /// assert_eq!(doc.to_xml_string()?, "<a><b>text</b></a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the writer rejects the content, for example a comment that contains
    /// `--`. A parsed document never holds such content. A copy of another navigator can hold it.
    #[cfg(feature = "readonly-dom")]
    pub fn to_xml_string(&self) -> result::Result<String, crate::Error> {
        self.to_xml_string_with_options(&self.serialization_options())
    }

    /// Returns the whole document written as an XML string with the given writer options.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let options = WriterOptions::new()
    ///     .with_write_declaration(false)
    ///     .with_indent(Some("  ".into()));
    /// assert_eq!(doc.to_xml_string_with_options(&options)?, "<a>\n  <b></b>\n</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the options select an encoding other than UTF-8. Use
    /// [`Self::to_bytes_with_options`] for other encodings. Also returns an error if the writer
    /// rejects the content.
    #[cfg(feature = "readonly-dom")]
    pub fn to_xml_string_with_options(&self, options: &WriterOptions) -> Result<String> {
        crate::dom::serialization::utf8_string(options, |options| {
            self.to_bytes_with_options(options)
        })
    }

    #[cfg(feature = "readonly-dom")]
    fn serialization_options(&self) -> WriterOptions {
        WriterOptions::default().with_write_declaration(self.declaration.is_some())
    }

    /// Returns the whole document written as UTF-8 XML bytes.
    ///
    /// The bytes start with an XML declaration only if the source document has one.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// assert_eq!(doc.to_bytes()?, b"<a>text</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the writer rejects the content, for example a comment that contains
    /// `--`. A parsed document never holds such content. A copy of another navigator can hold it.
    #[cfg(feature = "readonly-dom")]
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.to_bytes_with_options(&self.serialization_options())
    }

    /// Returns the whole document written as XML bytes with the given writer options.
    ///
    /// The options choose the encoding of the bytes, the indentation, and the XML declaration.
    /// Exactly one top-level element is required unless [`WriterOptions::with_fragments`]
    /// enables empty or multi-root content. Fragments have no declaration or doctype.
    /// Byte, chunk, and file output use the same structural rules.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// let bytes = doc.to_bytes_with_options(&WriterOptions::new())?;
    /// assert!(bytes.starts_with(b"<?xml"));
    /// assert!(bytes.ends_with(b"<a>text</a>"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the writer rejects the content, for example a comment that contains
    /// `--`. A parsed document never holds such content. A copy of another navigator can hold it.
    #[cfg(feature = "readonly-dom")]
    pub fn to_bytes_with_options(&self, options: &WriterOptions) -> Result<Vec<u8>> {
        super::super::serialization::validate_document(self.root().as_node(), options)?;
        self.serialize_bytes(self.root_handle().as_node(), options)
    }

    /// Returns an iterator that writes the whole document as UTF-8 XML in chunks.
    ///
    /// The chunks use the memory that you give. Each chunk owns its bytes. The output starts with
    /// an XML declaration only if the source document has one. See [`WriterChunks`] for the
    /// details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(all(feature = "std", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// for chunk in doc.to_chunks(&memory) {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<a>text</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(feature = "std", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[cfg(feature = "readonly-dom")]
    pub fn to_chunks<'a>(&'a self, memory: &'a (dyn Memory + Sync)) -> WriterChunks<'a> {
        self.to_chunks_with_options(self.serialization_options(), memory)
    }

    /// Returns an iterator that serializes this document in XML chunks.
    ///
    /// Uses the given writer `options`.
    /// If an error occurs, the iterator returns it once and then stops. The writer keeps only about
    /// one event of output in memory, not the whole document.
    /// Uses the same structural rules as [`Self::to_bytes_with_options`].
    #[cfg(feature = "readonly-dom")]
    pub fn to_chunks_with_options<'a>(
        &'a self,
        options: WriterOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> WriterChunks<'a> {
        WriterChunks::new(self, options, memory)
    }

    #[cfg(feature = "readonly-dom")]
    fn serialize_bytes(&self, id: NodeHandle, options: &WriterOptions) -> Result<Vec<u8>> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 14065d8e4d26: The following kind lookup validates the same handle through LegacyNavigator before serializing it.")]
        self.slot(id);
        if self.parsed_validated && self.kind(id) == NodeKind::Document && !options.fragments() {
            return self.serialize_prevalidated(options);
        }
        let mut writer = PushWriter::with_options(options);
        match self.kind(id) {
            NodeKind::Document | NodeKind::Element => {
                let mut reader = Events::new(NodeRef::new(self, id));
                while let Some(event) = reader.next_raw_event() {
                    let event = event?;
                    if options.fragments()
                        && matches!(
                            event,
                            crate::XmlEvent::StartDocument { .. } | crate::XmlEvent::EndDocument
                        )
                    {
                        continue;
                    }
                    forward_event(&event, reader.interner(), &mut writer)?;
                }
            }
            NodeKind::Text => writer.text(self.text_at(id).unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 8f067b3961b7: Native text, CDATA, comment, and processing-instruction rows always have text storage, including an empty span; this fallback is unreachable.")]
                "",
            ))?,
            NodeKind::CData => writer.cdata(self.text_at(id).unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 f5a1f3428796: Native text, CDATA, comment, and processing-instruction rows always have text storage, including an empty span; this fallback is unreachable.")]
                "",
            ))?,
            NodeKind::Comment => writer.comment(self.text_at(id).unwrap_or(
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 7be2f3c96822: Native text, CDATA, comment, and processing-instruction rows always have text storage, including an empty span; this fallback is unreachable.")]
                "",
            ))?,
            NodeKind::ProcessingInstruction => {
                writer.processing_instruction(
                    self.pi_target(id)
                        .expect("processing instruction has a target"),
                    self.text_at(id).unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 9664685976a2: Native text, CDATA, comment, and processing-instruction rows always have text storage, including an empty span; this fallback is unreachable.")]
                        "",
                    ),
                )?;
            }
            NodeKind::DocumentType => {
                let (name, public, system) =
                    LegacyNavigator::doctype_info(self, id).expect("doctype has metadata");
                writer.doctype(name, public, system)?;
            }
            NodeKind::Attribute | NodeKind::Namespace => {}
        }
        writer.finish()
    }

    #[cfg(feature = "readonly-dom")]
    fn serialize_prevalidated(&self, options: &WriterOptions) -> Result<Vec<u8>> {
        let capacity = self
            .text_buf
            .len()
            .saturating_add(self.rows.len().saturating_mul(16));
        let mut writer = PrevalidatedPushWriter::with_options_and_capacity(options, capacity);
        writer.start_document(self.declaration.as_ref())?;
        let mut open = SmallVec::<[NodeIndex; 32]>::new();
        let mut attributes = SmallVec::<[SinkAttr<'_>; 8]>::new();
        let mut namespaces = SmallVec::<[SinkNs<'_>; 4]>::new();
        for &(node, _) in &self.child_order {
            let row = &self.rows[node.get() as usize];
            while let Some(&parent) = open.last()
                && Some(parent) != row.links.parent
            {
                let name = self.rows[parent.get() as usize]
                    .qname
                    .expect("open element has a name");
                writer
                    .end_element(
                        name.prefix.map(|prefix| self.interner.resolve(prefix)),
                        self.interner.resolve(name.local),
                    )
                    .expect("prevalidated writer emits without error");
                // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
                open.pop();
            }
            let text = self.text_at_slot(node.get() as usize).unwrap_or_default();
            match row.kind {
                NodeKind::Element => {
                    attributes.clear();
                    namespaces.clear();
                    for attribute in iter::successors(row.links.first_attribute, |index| {
                        self.rows[index.get() as usize].links.first_child_or_next
                    }) {
                        let name = self.rows[attribute.get() as usize]
                            .qname
                            .expect("attribute has a name");
                        attributes.push(SinkAttr {
                            prefix: name.prefix.map(|prefix| self.interner.resolve(prefix)),
                            local: self.interner.resolve(name.local),
                            value: self
                                .text_at_slot(attribute.get() as usize)
                                .unwrap_or_default(),
                        });
                    }
                    for namespace in iter::successors(row.links.first_namespace, |index| {
                        self.rows[index.get() as usize].links.first_child_or_next
                    }) {
                        let namespace = &self.rows[namespace.get() as usize];
                        let prefix = namespace.qname.expect("namespace has a prefix").local;
                        namespaces.push(SinkNs {
                            prefix: (prefix != Atom::EMPTY).then(|| self.interner.resolve(prefix)),
                            uri: self
                                .interner
                                .resolve(namespace.expanded_ns.expect("namespace has a URI")),
                        });
                    }
                    let name = row.qname.expect("element has a name");
                    writer
                        .start_element(
                            name.prefix.map(|prefix| self.interner.resolve(prefix)),
                            self.interner.resolve(name.local),
                            &attributes,
                            &namespaces,
                        )
                        .expect("prevalidated writer emits without error");
                    open.push(node);
                }
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
                NodeKind::Text => writer.text(text)?,
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
                NodeKind::CData => writer.cdata(text)?,
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
                NodeKind::Comment => writer.comment(text)?,
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
                NodeKind::ProcessingInstruction => writer.processing_instruction(
                    self.interner.resolve(
                        row.qname
                            .expect("processing instruction has a target")
                            .local,
                    ),
                    text,
                )?,
                NodeKind::DocumentType => {
                    let (name, public, system) =
                        LegacyNavigator::doctype_info(self, self.handle_from_index(node))
                            .expect("doctype has metadata");
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
                    writer.doctype(name, public, system)?;
                }
                NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace => {}
            }
        }
        while let Some(node) = open.pop() {
            let name = self.rows[node.get() as usize]
                .qname
                .expect("open element has a name");
            writer
                .end_element(
                    name.prefix.map(|prefix| self.interner.resolve(prefix)),
                    self.interner.resolve(name.local),
                )
                .expect("prevalidated writer emits without error");
        }
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "PrevalidatedPushWriter leaf/doctype/end_document methods are infallible and always return Ok(()).")]
        writer.end_document()?;
        Ok(writer.into_pending())
    }

    /// Writes the whole document as XML to the file at `path`.
    ///
    /// Creates or truncates the target file directly, writes XML through a buffered writer, and
    /// flushes it. This does not perform atomic replacement; callers that need atomic updates
    /// should stage a temporary file and rename it themselves.
    /// The output starts with a declaration only if the source document has one.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # #[cfg(all(feature = "std", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<note>hello</note>"))?;
    /// doc.write_file("note.xml")?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(feature = "std", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`std::io::Error`] if the file cannot be created, written, or flushed.
    #[cfg(all(feature = "std", feature = "readonly-dom"))]
    pub fn write_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.write_file_with_options(path, &self.serialization_options())
    }

    /// Writes the whole document as XML to the file at `path` with the given writer options.
    ///
    /// Creates or truncates the target file directly like [`Self::write_file`] and enforces the
    /// same structural rules as [`Self::to_bytes_with_options`].
    ///
    /// # Errors
    ///
    /// Returns the I/O error if the file cannot be created, written, or flushed. If the writer
    /// rejects the content, the returned I/O error holds the writer error as its source.
    #[cfg(all(feature = "std", feature = "readonly-dom"))]
    pub fn write_file_with_options(
        &self,
        path: impl AsRef<Path>,
        options: &WriterOptions,
    ) -> io::Result<()> {
        self.write_file_with_options_and_creator(path.as_ref(), options, |path| {
            fs::File::create(path).map(io::BufWriter::new)
        })
    }

    #[cfg(all(feature = "std", feature = "readonly-dom"))]
    fn write_file_with_options_and_creator<W: io::Write>(
        &self,
        path: &Path,
        options: &WriterOptions,
        create: impl FnOnce(&Path) -> io::Result<W>,
    ) -> io::Result<()> {
        let mut writer = create(path)?;
        self.to_io_writer_with_options(&mut writer, options)?;
        writer.flush()
    }

    /// Visit every child-axis descendant and its attached attribute count in document order.
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn cursor_for_each_descendant_with_attribute_count(
        &self,
        id: NodeHandle,
        f: &mut (impl FnMut(NodeHandle, usize) + ?Sized),
    ) {
        self.slot(id);
        let slot = self.slot(id);
        let (start, end) = if slot == 0 {
            (1, self.child_order.len())
        } else {
            if !matches!(self.rows[slot].kind, NodeKind::Document | NodeKind::Element) {
                return;
            }
            let end_slot = self.subtree_end_slot(id);
            (
                self.child_order
                    .partition_point(|(node, _)| node.get() as usize <= slot),
                self.child_order
                    .partition_point(|(node, _)| (node.get() as usize) < end_slot),
            )
        };
        for &(node, count) in &self.child_order[start..end] {
            f(self.handle_from_index(node), count as usize);
        }
    }

    /// The number of attributes attached to a node.
    #[must_use]
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(crate) fn attribute_count(&self, id: NodeHandle) -> usize {
        self.slot(id);
        self.rows[self.slot(id)].links.attribute_count as usize
    }

    fn with_capacity(n: usize) -> Result<Self> {
        Self::with_capacity_and_interner(n, Interner::new())
    }

    fn with_capacity_and_interner(n: usize, interner: Interner) -> Result<Self> {
        Ok(Self {
            tag: DocTag::mint()?,
            interner,
            declaration: None,
            base_uri: None,
            doctypes: Vec::new(),
            rows: Vec::with_capacity(n),
            copy_limit: n,
            child_order: Vec::new(),
            text_buf: String::new(),
            #[cfg(feature = "readonly-dom")]
            parsed_validated: false,
            id_attributes: Vec::new(),
            id_index: Vec::new(),
            unparsed_entities: BTreeMap::new(),
            entity_origins: crate::dom::entity_origins::EntityOrigins::default(),
            limits: Limits::MAX,
        })
    }

    fn with_copy_capacity(n: usize) -> Result<Self> {
        Self::with_capacity(n)
    }

    fn build_child_order_with_capacity(&mut self, count: usize) {
        self.child_order = Vec::with_capacity(count);
        #[cfg(all(test, feature = "std"))]
        campaign_work::record_amount(Work::ReadOnlyOrderReservation, self.child_order.capacity());
        for (slot, row) in self.rows.iter().enumerate() {
            if !matches!(row.kind, NodeKind::Attribute | NodeKind::Namespace) {
                self.child_order.push((
                    NodeIndex::new(u32::try_from(slot).expect("packed node index must fit in u32")),
                    row.links.attribute_count,
                ));
            }
        }
    }

    fn descendant_range(&self, slot: usize) -> Range<usize> {
        if !matches!(self.rows[slot].kind, NodeKind::Document | NodeKind::Element) {
            return 0..0;
        }
        if slot == 0 {
            return 1..self.child_order.len();
        }
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::ReadOnlyRangeSearch);
        let mut end_node = slot;
        let end_slot = loop {
            if let Some(next) = self.rows[end_node].links.next_sibling {
                break next.get() as usize;
            }
            match self.rows[
                // #[gamma::skip(expr.increment, tag = "timeout", reason = "Reading an adjacent node can trap the ancestor walk in a cycle.")]
                end_node
            ]
                .links
                .parent
            {
                Some(parent) => end_node = parent.get() as usize,
                None => break self.rows.len(),
            }
        };
        let start = self
            .child_order
            .partition_point(|(node, _)| node.get() as usize <= slot);
        let end = self
            .child_order
            .partition_point(|(node, _)| (node.get() as usize) < end_slot);
        start..end
    }

    #[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
    fn subtree_end_slot(&self, id: NodeHandle) -> usize {
        self.slot(id);
        let mut slot = self.slot(id);
        loop {
            if let Some(sibling) = self.rows[slot]
                .links
                .next_sibling
                .map(|index| self.handle_from_index(index))
            {
                return sibling.index();
            }
            match self.rows[slot]
                .links
                .parent
                .map(|index| self.handle_from_index(index))
            {
                Some(parent) => slot = parent.index(),
                None => return self.rows.len(),
            }
        }
    }

    /// Mint a handle for column index `index`, stamped with this document's tag.
    fn node_handle(&self, index: u32) -> NodeHandle {
        NodeHandle::new(index, self.tag)
    }

    fn handle_from_index(&self, index: NodeIndex) -> NodeHandle {
        self.node_handle(index.get())
    }

    pub(crate) fn contains_handle(&self, id: NodeHandle) -> bool {
        id.belongs_to(self.tag) && id.index() < self.rows.len()
    }

    /// The column index `c` addresses, rejecting a handle minted by a different document.
    ///
    #[inline]
    fn slot(&self, c: NodeHandle) -> usize {
        assert!(
            self.contains_handle(c),
            "NodeHandle {} came from a different document; handles are only valid within the document \
             that minted them",
            c.index()
        );
        c.index()
    }

    #[expect(
        clippy::inline_always,
        reason = "fold start-tag admission into the concrete packed builder loop"
    )]
    #[inline(always)]
    fn check_insert_capacity<'a>(
        &self,
        nodes: usize,
        values: impl IntoIterator<Item = &'a str>,
    ) -> Result<()> {
        self.rows
            .len()
            .checked_add(nodes)
            .filter(|&count| count <= self.limits.nodes)
            .ok_or_else(|| capacity_error("node count"))?;
        let mut offset = self.text_buf.len();
        for value in values {
            if offset >= self.limits.text {
                return Err(capacity_error("text arena"));
            }
            text_len(value.len(), self.limits.value)?;
            offset = text_end(offset, value.len(), self.limits.end)?;
        }
        Ok(())
    }

    /// Append a node, or report [`Error::capacity_exceeded`] if the column index would no longer
    /// fit in the 32-bit index.
    fn push_node(&mut self, kind: NodeKind, parent: Option<NodeHandle>) -> Result<NodeHandle> {
        let len = self.rows.len();
        let index = u32::try_from(len)
            .ok()
            .filter(|_| len < self.limits.nodes)
            .ok_or_else(|| capacity_error("node count"))?;
        let id = self.node_handle(index);
        self.rows.push(NodeRow {
            kind,
            links: NodeLinks {
                parent: parent.map(NodeHandle::storage_index),
                ..NodeLinks::default()
            },
            ..NodeRow::default()
        });
        Ok(id)
    }

    #[inline]
    fn push_copied_node(
        &mut self,
        kind: NodeKind,
        parent: Option<NodeHandle>,
    ) -> Result<NodeHandle> {
        let len = self.rows.len();
        let index = u32::try_from(len)
            .ok()
            .filter(|_| len < self.limits.nodes && len < self.copy_limit)
            .ok_or_else(|| capacity_error("node count"))?;
        let id = self.node_handle(index);
        self.rows.push(NodeRow {
            kind,
            links: NodeLinks {
                parent: parent.map(NodeHandle::storage_index),
                ..NodeLinks::default()
            },
            ..NodeRow::default()
        });
        Ok(id)
    }

    #[expect(
        clippy::inline_always,
        reason = "construct complete packed rows without repeated initialization or handle checks"
    )]
    #[expect(
        clippy::cast_possible_truncation,
        reason = "complete start-tag admission proves every packed index, offset and length fits"
    )]
    #[inline(always)]
    fn push_builder_node_with_data<const ADMITTED: bool>(
        &mut self,
        kind: NodeKind,
        parent: Option<NodeHandle>,
        qname: Option<QName>,
        expanded_ns: Option<Atom>,
        value: Option<&str>,
    ) -> Result<NodeHandle> {
        let len = self.rows.len();
        // Start-tag admission checks every node and value before any tag writes.
        let index = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "ADMITTED is true only after whole-tag row and text preflight; the checked fallback cannot fail and produces the same row.")]
        ADMITTED {
            debug_assert!(len < self.limits.nodes, "admission checked the node limit");
            debug_assert!(
                u32::try_from(len).is_ok(),
                "admission checked that the node index fits in u32"
            );
            len as u32
        } else {
            u32::try_from(len)
                .ok()
                .filter(|_| len < self.limits.nodes)
                .ok_or_else(|| capacity_error("node count"))?
        };
        let text_span = match value {
            Some(value) if
            // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "Whole-tag text preflight already admitted each value in insertion order, so the checked fallback produces the same span.")]
            ADMITTED => {
                let offset = self.text_buf.len();
                debug_assert!(
                    offset < self.limits.text,
                    "admission checked the text limit"
                );
                debug_assert!(
                    u32::try_from(value.len()).is_ok(),
                    "admission checked that the value length fits in u32"
                );
                debug_assert!(
                    offset.checked_add(value.len()).is_some(),
                    "admission checked the text span end"
                );
                self.text_buf.push_str(value);
                (offset as u32, value.len() as u32)
            }
            Some(value) => self.append_text(value)?,
            None => (NO_TEXT, 0),
        };
        let row = NodeRow {
            kind,
            links: NodeLinks {
                parent: parent.map(NodeHandle::storage_index),
                ..NodeLinks::default()
            },
            qname,
            expanded_ns,
            text_span,
        };
        self.rows.push(row);
        Ok(self.node_handle(index))
    }

    /// Append `extra` to `node`'s text value, extending its span in place when it is the tail of
    /// the arena and re-appending the merged value otherwise.
    fn extend_text(&mut self, node: NodeHandle, extra: &str) -> Result<()> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The next expression repeats exactly the same slot check without an intervening state change.")]
        self.slot(node);
        let (offset, len) = self.rows[self.slot(node)].text_span;
        if offset == NO_TEXT {
            return self.set_text(node, extra);
        }
        let start = offset as usize;
        let end = start + len as usize;
        if
        // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "This exact mutant exhausted the interrupted campaign memory budget.")]
        end == self.text_buf.len() {
            // Growing the tail in place moves no offset, so only the merged length is checked. The
            // sum of two distinct allocations' lengths cannot overflow.
            let merged = text_len(self.text_buf.len() + extra.len() - start, self.limits.value)?;
            self.text_buf.push_str(extra);
            self.rows[node.index()].text_span = (offset, merged);
        } else {
            let mut merged = String::with_capacity({
                let capacity = len as usize + extra.len();
                #[cfg(all(test, feature = "std"))]
                campaign_work::record_amount(Work::ReadOnlyMergeReservation, capacity);
                capacity
            });
            merged.push_str(&self.text_buf[start..end]);
            merged.push_str(extra);
            self.set_text(node, &merged)?;
        }
        Ok(())
    }

    /// Store `value` at the tail of the text arena, or report [`Error::capacity_exceeded`].
    ///
    /// The offset ceiling is *exclusive of* `NO_TEXT`: a value written at exactly that offset would
    /// be read back by [`Self::text_at`] as "no value" and silently lost, so the arena is full one
    /// byte before the `u32` is.
    #[inline]
    fn set_text(&mut self, node: NodeHandle, value: &str) -> Result<()> {
        self.slot(node);
        let span = self.append_text(value)?;
        self.rows[node.index()].text_span = span;
        Ok(())
    }

    #[expect(
        clippy::inline_always,
        reason = "append builder text without constructing and then validating a temporary handle"
    )]
    #[inline(always)]
    fn append_text(&mut self, value: &str) -> Result<(u32, u32)> {
        let start = self.text_buf.len();
        let offset = u32::try_from(start)
            .ok()
            .filter(|_| start < self.limits.text)
            .ok_or_else(|| capacity_error("text arena"))?;
        let len = text_len(value.len(), self.limits.value)?;
        self.text_buf.push_str(value);
        Ok((offset, len))
    }

    /// The value stored for `node` in the text arena, if any.
    fn text_at(&self, node: NodeHandle) -> Option<&str> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The argument evaluation of text_at_slot repeats self.slot(node) immediately and unconditionally, with no mutable state in between.")]
        self.slot(node);
        self.text_at_slot(self.slot(node))
    }

    #[inline]
    fn text_at_slot(&self, slot: usize) -> Option<&str> {
        let (offset, len) = self.rows[slot].text_span;
        if offset == NO_TEXT {
            None
        } else {
            Some(&self.text_buf[offset as usize..offset as usize + len as usize])
        }
    }

    /// Copy a single source node (its scalar data, namespaces, and attributes — but *not* its
    /// element children) into a fresh node, returning the new id. Child linking is driven
    /// iteratively by [`Self::copy_tree`] so an arbitrarily deep tree cannot overflow the stack.
    #[expect(
        clippy::inline_always,
        reason = "measured hot conversion loop; removing this per-node call clears the instruction target"
    )]
    #[inline(always)]
    fn copy_one<S: Navigator + ?Sized>(
        &mut self,
        old: NodeRef<'_, S>,
        kind: NodeKind,
        parent: Option<NodeHandle>,
    ) -> Result<NodeHandle> {
        let new = self.push_copied_node(kind, parent)?;
        if let Some(origin) = old.entity_origin() {
            self.entity_origins.insert(new.index(), origin);
        }
        match kind {
            NodeKind::Element | NodeKind::Attribute => {
                let qname = old.raw_qname().ok_or_else(|| {
                    Error::malformed_tag(Position::START)
                        .with_context("navigator element or attribute lacks a qualified name")
                })?;
                let expanded = old.raw_expanded_name().ok_or_else(|| {
                    Error::malformed_tag(Position::START)
                        .with_context("navigator element or attribute lacks an expanded name")
                })?;
                self.rows[new.index()].expanded_ns = expanded.namespace;
                self.rows[new.index()].qname = Some(qname);
                if kind == NodeKind::Attribute {
                    self.set_text(new, &old.string_value())?;
                }
            }
            NodeKind::Text | NodeKind::CData | NodeKind::Comment => {
                self.set_text(new, &old.string_value())?;
            }
            NodeKind::ProcessingInstruction => {
                self.set_text(new, &old.string_value())?;
                let target = old.pi_target().ok_or_else(|| {
                    Error::malformed_tag(Position::START)
                        .with_context("navigator processing instruction lacks a target")
                })?;
                let local = self.interner.try_intern(target)?;
                self.rows[new.index()].qname = Some(QName {
                    prefix: None,
                    local,
                });
            }
            NodeKind::Namespace => {
                let (prefix, uri) = old.raw_namespace_binding().ok_or_else(|| {
                    Error::malformed_tag(Position::START)
                        .with_context("navigator namespace node lacks a binding")
                })?;
                self.rows[new.index()].qname = Some(QName {
                    prefix: None,
                    local: prefix.unwrap_or(Atom::EMPTY),
                });
                self.rows[new.index()].expanded_ns = Some(uri);
            }
            NodeKind::DocumentType => {
                let (name, public_id, system_id) = old.doctype_info().ok_or_else(|| {
                    Error::malformed_tag(Position::START)
                        .with_context("navigator doctype node lacks details")
                })?;
                self.doctypes.push((
                    new,
                    DoctypeData {
                        name: name.into(),
                        public_id: public_id.map(Into::into),
                        system_id: system_id.map(Into::into),
                    },
                ));
            }
            NodeKind::Document => {}
        }

        if matches!(kind, NodeKind::Document | NodeKind::Element) {
            self.copy_namespaces(old, new)?;
            self.copy_attributes(old, new)?;
        }
        if !matches!(kind, NodeKind::Attribute | NodeKind::Namespace) {
            self.child_order.push((
                new.storage_index(),
                self.rows[new.index()].links.attribute_count,
            ));
        }
        Ok(new)
    }

    /// Iteratively copy the element/document tree rooted at `root_old` in document (pre-order),
    /// linking the child/sibling structure as it goes. Uses an explicit heap stack of the element
    /// ancestors currently being descended, so an arbitrarily deep source tree cannot overflow the
    /// native call stack. Node ids are assigned in depth-first pre-order (document order),
    /// preserving the store's `document_order == id order` invariant.
    fn copy_tree<S: Navigator + ?Sized>(&mut self, root_old: NodeRef<'_, S>) -> Result<()> {
        struct Frame<'a, S: Navigator + ?Sized> {
            new_parent: NodeHandle,
            next_old: Option<NodeRef<'a, S>>,
            prev_new: Option<NodeHandle>,
        }
        #[cfg(all(test, feature = "std"))]
        campaign_work::record_amount(Work::ReadOnlyOrderReservation, self.child_order.capacity());
        let ids = IdMatcher::new(&self.id_attributes, &self.interner);
        let root_new = self.push_copied_node(NodeKind::Document, None)?;
        self.child_order.push((root_new.storage_index(), 0));
        let xml = self.push_copied_node(NodeKind::Namespace, Some(root_new))?;
        self.rows[xml.index()].qname = Some(QName::local(Atom::XML));
        self.rows[xml.index()].expanded_ns = Some(Atom::XML_NS_URI);
        self.rows[root_new.index()].links.first_namespace = Some(xml.storage_index());
        let mut stack = vec![Frame {
            new_parent: root_new,
            next_old: root_old.first_child(),
            prev_new: None,
        }];
        while let Some(frame) = stack.last_mut() {
            let Some(old_child) = frame.next_old else {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A completed traversal frame must be removed.")]
                stack.pop();
                continue;
            };
            let new_parent = frame.new_parent;
            let prev = frame.prev_new;
            let kind = old_child.kind();
            let new_child = self.copy_one(old_child, kind, Some(new_parent))?;
            if kind == NodeKind::Element {
                self.index_element_id(new_child, &ids);
            }
            match prev {
                None => {
                    self.rows[new_parent.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(new_child));
                }
                Some(p) => {
                    self.rows[p.index()].links.next_sibling =
                        Some(NodeHandle::storage_index(new_child));
                }
            }
            self.rows[new_child.index()].links.prev_sibling = (prev).map(NodeHandle::storage_index);
            frame.next_old = old_child.next_sibling();
            frame.prev_new = Some(new_child);
            if matches!(kind, NodeKind::Document | NodeKind::Element)
                && let Some(first_child) = old_child.first_child()
            {
                stack.push(Frame {
                    new_parent: new_child,
                    next_old: Some(first_child),
                    prev_new: None,
                });
            }
        }
        Ok(())
    }

    fn copy_namespaces<S: Navigator + ?Sized>(
        &mut self,
        old: NodeRef<'_, S>,
        new: NodeHandle,
    ) -> Result<()> {
        self.slot(new);
        let mut prev: Option<NodeHandle> = None;
        for ns in old.namespace_nodes() {
            let copied = self.copy_one(ns, NodeKind::Namespace, Some(new))?;
            match prev {
                None => {
                    self.rows[new.index()].links.first_namespace =
                        Some(NodeHandle::storage_index(copied));
                }
                Some(prev) => {
                    self.rows[prev.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(copied));
                }
            }
            prev = Some(copied);
        }
        Ok(())
    }

    fn copy_attributes<S: Navigator + ?Sized>(
        &mut self,
        old: NodeRef<'_, S>,
        new: NodeHandle,
    ) -> Result<()> {
        self.slot(new);
        let mut prev: Option<NodeHandle> = None;
        for attr in old.attribute_nodes() {
            let copied = self.copy_one(attr, NodeKind::Attribute, Some(new))?;
            self.rows[new.index()].links.attribute_count += 1;
            match prev {
                None => {
                    self.rows[new.index()].links.first_attribute =
                        Some(NodeHandle::storage_index(copied));
                }
                Some(prev) => {
                    self.rows[prev.index()].links.first_child_or_next =
                        Some(NodeHandle::storage_index(copied));
                }
            }
            prev = Some(copied);
        }
        Ok(())
    }

    /// Frees memory that the nodes, the text, and the name table do not use.
    ///
    /// Parsing and copying call this method before they return the document. So a second call has
    /// no effect. Nodes and handles do not change. Name lookups still work. A document from a
    /// reader builds its index for name lookups when it first needs the index.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readonly-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>"))?;
    /// doc.shrink_to_fit();
    /// assert_eq!(doc.to_xml_string()?, "<root></root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readonly-dom"))]
    /// # fn main() {}
    /// ```
    pub fn shrink_to_fit(&mut self) {
        self.freeze_interner();
        self.shrink_columns_to_fit();
    }

    fn shrink_columns_to_fit(&mut self) {
        if let Some(uri) = &mut self.base_uri {
            uri.shrink_to_fit();
        }
        if let Some(declaration) = &mut self.declaration {
            if let Some(version) = &mut declaration.version {
                version.shrink_to_fit();
            }
            if let Some(encoding) = &mut declaration.encoding {
                encoding.shrink_to_fit();
            }
        }
        for (_, doctype) in &mut self.doctypes {
            doctype.name.shrink_to_fit();
            if let Some(public_id) = &mut doctype.public_id {
                public_id.shrink_to_fit();
            }
            if let Some(system_id) = &mut doctype.system_id {
                system_id.shrink_to_fit();
            }
        }
        self.doctypes.shrink_to_fit();
        self.rows.shrink_to_fit();
        self.child_order.shrink_to_fit();
        self.text_buf.shrink_to_fit();
        self.id_attributes.shrink_to_fit();
        self.id_index.shrink_to_fit();
    }

    fn freeze_interner(&mut self) {
        self.interner.freeze();
    }

    fn build_id_index(&mut self) {
        self.id_index.clear();
        #[cfg(all(test, feature = "std"))]
        campaign_work::record_amount(Work::ReadOnlyIdCarry, self.id_index.len());
        let root = self.root_handle().as_node();
        let mut next = self.rows[self.slot(root)]
            .links
            .first_child_or_next
            .map(|index| self.handle_from_index(index));
        let mut ancestors: Vec<NodeHandle> = Vec::new();
        let ids = IdMatcher::new(&self.id_attributes, &self.interner);
        loop {
            match next {
                Some(id) => {
                    if self.rows[self.slot(id)].kind == NodeKind::Element {
                        self.index_element_id(id, &ids);
                        ancestors.push(id);
                        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, descendant traversal grows without bound.")]
                        next = self.rows[self.slot(id)]
                            .links
                            .first_child_or_next
                            .map(|index| self.handle_from_index(index));
                    } else {
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sibling walk must advance to terminate.")]
                        next = self.rows[self.slot(id)]
                            .links
                            .next_sibling
                            .map(|index| self.handle_from_index(index));
                    }
                }
                None => match ancestors.pop() {
                    Some(parent) => {
                        next = self.rows[self.slot(parent)]
                            .links
                            .next_sibling
                            .map(|index| self.handle_from_index(index));
                    }
                    None => {
                        // #[gamma::skip(loop.delete_break, loop.break_to_continue, tag = "timeout", reason = "The exhausted traversal must terminate.")]
                        break;
                    }
                },
            }
        }
        self.finish_id_index();
    }

    fn finish_id_index(&mut self) {
        let text = self.text_buf.as_bytes();
        let value = |(offset, length): (u32, u32)| {
            &text[offset as usize..offset as usize + length as usize]
        };
        self.id_index
            .sort_unstable_by(|&(left, left_owner), &(right, right_owner)| {
                value(left)
                    .cmp(value(right))
                    .then_with(|| left_owner.cmp(&right_owner))
            });
        self.id_index
            .dedup_by(|(left, _), (right, _)| value(*left) == value(*right));
    }

    fn indexed_id(&self, id: &str) -> Option<usize> {
        self.id_index
            .binary_search_by(|&((offset, length), _)| {
                self.text_buf.as_bytes()[offset as usize..offset as usize + length as usize]
                    .cmp(id.as_bytes())
            })
            .ok()
            .map(|position| self.id_index[position].1.get() as usize)
    }

    fn index_element_id(&mut self, elem: NodeHandle, ids: &IdMatcher) {
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::ReadOnlyIdVisit);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The next expression repeats exactly the same slot check without an intervening state change.")]
        self.slot(elem);
        let mut attr = self.rows[self.slot(elem)]
            .links
            .first_attribute
            .map(|index| self.handle_from_index(index));
        while let Some(id) = attr {
            if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Every completed Attribute row has a text span, including empty values; copy and event construction install it before publication.")]
            self.is_id_attribute(id, ids) && self.text_at(id).is_some() {
                self.id_index
                    .push((self.rows[id.index()].text_span, elem.storage_index()));
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            attr = self.rows[self.slot(id)]
                .links
                .first_child_or_next
                .map(|index| self.handle_from_index(index));
        }
    }

    fn is_id_attribute(&self, attr: NodeHandle, ids: &IdMatcher) -> bool {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "All private callers pass an own attribute handle and the next expanded_name lookup repeats provenance checking.")]
        self.slot(attr);
        let Some(name) = self.expanded_name(attr) else {
            return false;
        };
        let xml_id =
            name.namespace == Some(Atom::XML_NS_URI) && self.interner.resolve(name.local) == "id";
        xml_id || ids.declares_global(name) || ids.matches_scoped(self, self.slot(attr))
    }
}

impl crate::dom::NodeStorage for ReadOnlyDocument {
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.entity_origins.get(node)
    }

    #[cfg(feature = "schematron")]
    fn local_native_store(&self) -> Option<crate::dom::NativeStore<'_>> {
        Some(crate::dom::NativeStore::ReadOnly(self))
    }

    fn local_len(&self) -> usize {
        self.rows.len()
    }
    fn local_copy_capacity(&self) -> Option<(usize, usize)> {
        (!self.child_order.is_empty()).then_some((self.rows.len(), self.child_order.len()))
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        self.contains_handle(handle)
            .then_some(handle.index())
            .ok_or(crate::dom::NodeAccessError::InvalidHandle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.rows.len(),
            "source position {position} is outside the {} document rows",
            self.rows.len()
        );
        self.node_handle(u32::try_from(position).expect("source position fits local index"))
    }
    fn local_base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.declaration.as_ref()
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        if self.rows[c].kind != NodeKind::DocumentType {
            return None;
        }
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::ReadOnlyDoctypeScan);
        self.doctypes
            .iter()
            .find(|(node, _)| node.index() == c)
            .map(|(_, d)| {
                (
                    d.name.as_str(),
                    d.public_id.as_deref(),
                    d.system_id.as_deref(),
                )
            })
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.unparsed_entities.contains_key(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.unparsed_entities.get(name).map(AsRef::as_ref)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        for (name, uri) in &self.unparsed_entities {
            visit(name, uri);
        }
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        for name in self.id_attributes.iter().filter_map(|name| name.global()) {
            visit(name);
        }
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        for declaration in &self.id_attributes {
            if let IdAttribute::Scoped { element, attribute } = *declaration {
                visit(element, attribute);
            }
        }
    }
    fn local_root(&self) -> usize {
        0
    }
    fn local_kind(&self, c: usize) -> NodeKind {
        self.rows[c].kind
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.rows[c].links.parent.map(|index| index.get() as usize)
    }
    fn local_first_child(&self, c: usize) -> Option<usize> {
        let slot = c;
        if matches!(self.rows[slot].kind, NodeKind::Document | NodeKind::Element) {
            self.rows[slot]
                .links
                .first_child_or_next
                .map(|index| index.get() as usize)
        } else {
            None
        }
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        self.rows[c]
            .links
            .next_sibling
            .map(|index| index.get() as usize)
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        self.rows[c]
            .links
            .prev_sibling
            .map(|index| index.get() as usize)
    }
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.rows[c]
            .links
            .first_attribute
            .map(|index| index.get() as usize)
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        let slot = c;
        if self.rows[slot].kind == NodeKind::Attribute {
            self.rows[slot]
                .links
                .first_child_or_next
                .map(|index| index.get() as usize)
        } else {
            None
        }
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.rows[c]
            .links
            .first_namespace
            .map(|index| index.get() as usize)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        let slot = c;
        (self.rows[slot].kind == NodeKind::Namespace)
            .then(|| {
                self.rows[slot]
                    .links
                    .first_child_or_next
                    .map(|index| index.get() as usize)
            })
            .flatten()
    }
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        // Nodes are appended in preorder, so `usize` order *is* document order (the same
        // invariant the mutable `Document` relies on) — no separate order column is needed. The one
        // exception is the implicit `xml` namespace node parked on the document node, which is
        // reported document-order-last so both backends agree (see `Document::is_implicit_xml_ns`).
        if a == b {
            return Ordering::Equal;
        }
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Every readonly constructor reserves immutable row 1 for the implicit XML Namespace.")]
        a == 1 && self.rows[a].kind == NodeKind::Namespace {
            return Ordering::Greater;
        }
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Every readonly constructor reserves immutable row 1 for the implicit XML Namespace.")]
        b == 1 && self.rows[b].kind == NodeKind::Namespace {
            return Ordering::Less;
        }
        a.cmp(&b)
    }
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xpath"))]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        let valid = handles.iter().all(|&handle| self.contains_handle(handle));
        let implicit_ns = self
            .rows
            .get(1)
            .is_some_and(|row| row.kind == NodeKind::Namespace);
        if valid {
            handles.sort_by_key(|handle| {
                let index = handle.index();
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Dec13 c21b046499f9: Every readonly constructor reserves immutable row one for the implicit XML namespace.")]
                index == 1 && implicit_ns {
                    usize::MAX
                } else {
                    index
                }
            });
        }
        valid
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        // The `local` atom is shared with the QName; reconstruct the expanded name from the stored
        // namespace atom plus that local. Only element/attribute nodes have a real expanded name
        // (matching `Document`).
        let slot = c;
        match self.rows[slot].kind {
            NodeKind::Element | NodeKind::Attribute => {
                let row = &self.rows[slot];
                row.qname
                    .map(|q| ExpandedName::new(row.expanded_ns, q.local))
            }
            _ => None,
        }
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        // The QName slot doubles as PI-target / namespace-prefix storage, so only report it as a real
        // lexical name for element and attribute nodes (matching `Document`).
        match self.rows[c].kind {
            NodeKind::Element | NodeKind::Attribute => self.rows[c].qname,
            _ => None,
        }
    }
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured elimination of native dispatch tail jumps"
    )]
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        // Every kind but element/document is a single stored run, so it borrows unconditionally;
        // element and document borrow whenever their content is one run of character data.
        let slot = c;
        match self.rows[slot].kind {
            NodeKind::Document | NodeKind::Element => {
                crate::dom::source_text::string_value(self, c)
            }
            NodeKind::Attribute
            | NodeKind::Text
            | NodeKind::CData
            | NodeKind::Comment
            | NodeKind::ProcessingInstruction => {
                Cow::Borrowed(self.text_at_slot(slot).unwrap_or(""))
            }
            NodeKind::Namespace => self.rows[slot].expanded_ns.map_or_else(
                || Cow::Borrowed(""),
                |uri| Cow::Borrowed(self.interner.resolve(uri)),
            ),
            NodeKind::DocumentType => Cow::Borrowed(""),
        }
    }
    fn local_interner(&self) -> &Interner {
        &self.interner
    }
    fn local_has_stable_string_values(&self) -> bool {
        true
    }
    fn local_has_checked_names(&self) -> bool {
        true
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        if self.rows[c].kind == NodeKind::ProcessingInstruction {
            self.rows[c].qname.map(|q| self.interner.resolve(q.local))
        } else {
            None
        }
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        if self.rows[c].kind == NodeKind::Namespace {
            self.rows[c].qname.map(|q| self.interner.resolve(q.local))
        } else {
            None
        }
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        if self.rows[c].kind != NodeKind::Namespace {
            return None;
        }
        let uri =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding kind check admitted only Namespace rows, whose constructors always install a URI atom.")]
        self.rows[c].expanded_ns?;
        // The prefix atom is shared with the QName slot (empty for the default namespace).
        let prefix_atom =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding kind check admitted only Namespace rows, whose constructors always install a QName, including the empty default prefix.")]
        self.rows[c].qname?.local;
        let prefix = if prefix_atom == Atom::EMPTY {
            None
        } else {
            Some(prefix_atom)
        };
        Some((prefix, uri))
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.indexed_id(id)
    }
    fn local_element_by_id_in(&self, _context: usize, id: &str) -> Option<usize> {
        // A read-only document is always a single tree, so the context-scoped lookup is the
        // same indexed lookup (this preserves real ID typing rather than the lenient default).
        self.indexed_id(id)
    }
    fn local_for_each_descendant(&self, n: usize, f: &mut dyn FnMut(usize)) {
        for node in self
            .storage_descendant_nodes(n)
            .expect("packed descendant index")
        {
            f(node);
        }
    }
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured elimination of native dispatch tail jumps"
    )]
    fn local_descendant_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        Some(crate::dom::SourceNodes::from_counted_indices(
            &self.child_order[self.descendant_range(c)],
        ))
    }
    fn local_attribute_count(&self, c: usize) -> usize {
        self.rows[c].links.attribute_count as usize
    }
    fn local_for_each_descendant_with_attribute_count(
        &self,
        n: usize,
        f: &mut dyn FnMut(NodeIndex, usize),
    ) {
        let range = self.descendant_range(n);
        for &(node, count) in &self.child_order[range] {
            f(node, count as usize);
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom", feature = "readonly-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom;
    use crate::dom::DocumentLoadOptions;
    use crate::dom::DocumentOptions;
    use crate::stream::adapters::StringEventReader;
    #[cfg(feature = "std")]
    use alloc::string::ToString as _;
    use core::cell::RefCell;
    #[cfg(feature = "std")]
    use std::error;
    #[cfg(feature = "std")]
    use std::panic;

    #[cfg(feature = "std")]
    #[test]
    fn copying_native_packed_rows_does_not_walk_the_source_twice() {
        let source = Document::parse_str_internal("<r><a/><b>text</b></r>").unwrap();
        let source = ReadOnlyDocument::from_document(&source).unwrap();
        COPY_PREFLIGHT_VISITS.with(|visits| visits.set(0));
        let copied = ReadOnlyDocument::from_document(&source).unwrap();
        assert_eq!(copied.to_xml_string().unwrap(), "<r><a></a><b>text</b></r>");
        COPY_PREFLIGHT_VISITS.with(|visits| assert_eq!(visits.get(), 0));
        assert!(
            ReadOnlyDocument::from_document_with_limits(
                &source,
                Limits {
                    nodes: 1,
                    ..Limits::MAX
                },
            )
            .unwrap_err()
            .is_capacity_exceeded()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn packed_io_serialization_returns_xml_and_destination_failures() {
        struct Broken;
        impl io::Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("destination failed"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut source = Document::parse_str_internal("<r/>").unwrap();
        let root = source.document_element_handle().unwrap().as_node();
        let invalid = source.create_comment_handle("bad--comment").unwrap();
        source.append_child(root, invalid);
        let packed = ReadOnlyDocument::from_document(&source).unwrap();
        packed
            .to_io_writer_with_options(Vec::new(), &WriterOptions::default())
            .unwrap_err();
        let packed =
            ReadOnlyDocument::from_document(&Document::parse_str_internal("<r/>").unwrap())
                .unwrap();
        let error = packed
            .to_io_writer_with_options(Broken, &WriterOptions::default())
            .unwrap_err();
        assert!(error.to_string().contains("destination failed"));
        assert!(
            packed.base_uri().is_none(),
            "a source with no origin must not acquire an empty URI"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn write_file_with_options_returns_create_errors_without_starting_serialization() {
        let mut source = Document::parse_str_internal("<r/>").unwrap();
        let root = source.document_element_handle().unwrap().as_node();
        let invalid = source.create_comment_handle("bad--comment").unwrap();
        source.append_child(root, invalid);
        let invalid_packed = ReadOnlyDocument::from_document(&source).unwrap();

        let path = Path::new("injected-ro-doc.xml");
        let error = invalid_packed
            .write_file_with_options_and_creator(path, &WriterOptions::default(), |requested| {
                assert_eq!(requested, path);
                Err::<Vec<u8>, _>(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected packed create failure",
                ))
            })
            .expect_err("create failure must be returned directly");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("injected packed create failure"));
        assert!(
            error::Error::source(&error).is_none(),
            "serialization must not run after file creation fails"
        );

        let valid_packed =
            ReadOnlyDocument::from_document(&Document::parse_str_internal("<r><a/></r>").unwrap())
                .unwrap();
        let mut output = Vec::new();
        valid_packed
            .write_file_with_options_and_creator(path, &WriterOptions::default(), |requested| {
                assert_eq!(requested, path);
                Ok(&mut output)
            })
            .unwrap();
        assert_eq!(output, b"<?xml version=\"1.0\"?><r><a></a></r>");
    }

    #[test]
    fn packed_value_and_end_limits_fail_before_writing_and_admit_exact_boundaries() {
        let mut ro = ReadOnlyDocument::with_capacity(2).unwrap();
        ro.limits.value = 3;
        let node = ro.push_node(NodeKind::Text, None).unwrap();
        let error = ro.set_text(node, "four").unwrap_err();
        assert_eq!(error.context(), Some("value length limit reached"));
        assert_eq!(ro.text_buf, "");
        assert_eq!(ro.text_at(node), None);
        ro.set_text(node, "abc").unwrap();
        assert_eq!(
            ro.extend_text(node, "d").unwrap_err().context(),
            Some("value length limit reached")
        );
        assert_eq!(ro.text_at(node), Some("abc"));
        assert!(ro.check_insert_capacity(0, ["four"]).is_err());
        ro.limits.value = 4;
        ro.extend_text(node, "d").unwrap();
        assert_eq!(ro.text_at(node), Some("abcd"));
        ro.limits.end = 6;
        assert_eq!(
            ro.check_insert_capacity(0, ["abc"]).unwrap_err().context(),
            Some("text arena limit reached")
        );
        ro.check_insert_capacity(0, ["ab"]).unwrap();
        assert_eq!(ro.text_buf, "abcd");
    }

    #[test]
    fn copying_with_real_small_budgets_returns_preflight_and_leaf_errors() {
        let mut source = Document::parse_str_internal("<r><x/>leaf</r>").unwrap();
        let detached = source.create_element_handle("detached").unwrap();
        let text = source.create_text_handle("discard").unwrap();
        source.append_child_fresh_anywhere(detached, text);
        assert!(source.storage_copy_capacity().is_none());
        let needed = reachable_node_count(source.root().as_node(), Limits::MAX.nodes)
            .unwrap()
            .0;
        assert!(
            ReadOnlyDocument::from_document_with_limits(
                &source,
                Limits {
                    nodes: needed - 1,
                    ..Limits::MAX
                }
            )
            .unwrap_err()
            .is_capacity_exceeded()
        );
        ReadOnlyDocument::from_document_with_limits(
            &source,
            Limits {
                nodes: needed,
                ..Limits::MAX
            },
        )
        .unwrap();
        let error = ReadOnlyDocument::from_document_with_limits(
            &source,
            Limits {
                value: 3,
                ..Limits::MAX
            },
        )
        .unwrap_err();
        assert_eq!(error.context(), Some("value length limit reached"));
    }

    #[test]
    fn copying_processing_instructions_returns_their_value_limit_error() {
        let source = Document::parse_str_internal("<r><?pi four?></r>").unwrap();
        let error = ReadOnlyDocument::from_document_with_limits(
            &source,
            Limits {
                value: 3,
                ..Limits::MAX
            },
        )
        .unwrap_err();
        assert_eq!(error.context(), Some("value length limit reached"));
        let copy = ReadOnlyDocument::from_document_with_limits(
            &source,
            Limits {
                value: 4,
                ..Limits::MAX
            },
        )
        .unwrap();
        assert_eq!(copy.to_xml_string().unwrap(), "<r><?pi four?></r>");
    }

    #[test]
    fn direct_event_import_preserves_predefined_xml_and_xmlns_element_names() {
        use crate::dom::tree_builder::TreeBuilder as _;
        for xml in ["<xml/>", "<xmlns/>", "<r><xmlns/><xml/></r>"] {
            let mut reader = crate::stream::adapters::StringEventReader::from_str(xml);
            let mut builder = super::ro_builder::RoBuilder::new().unwrap();
            while let Some(event) = reader.next_raw_event() {
                builder
                    .push_event(&event.unwrap(), reader.interner())
                    .unwrap();
            }
            let document = builder.finish_tree(false);
            assert!(
                document.base_uri().is_none(),
                "event input without an origin must not acquire an empty base URI"
            );
            assert_eq!(
                document.interner.len(),
                if xml.starts_with("<r>") { 6 } else { 5 }
            );
            let names: Vec<_> = document
                .root()
                .as_node()
                .descendants()
                .filter_map(NodeRef::local_name)
                .collect();
            let expected = if xml.starts_with("<r>") {
                vec!["r", "xmlns", "xml"]
            } else if xml == "<xml/>" {
                vec!["xml"]
            } else {
                vec!["xmlns"]
            };
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn copy_preflight_counts_match_independently_enumerated_source_rows() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r><r xmlns:p='urn:p' a='value'><p:c/>text<!--c--><?pi data?></r>",
        ))
        .unwrap();
        let expected_rows = source.arena_len();
        let expected_tree = (0..source.local_len())
            .filter(|&position| {
                !matches!(
                    source.local_kind(position),
                    NodeKind::Namespace | NodeKind::Attribute
                )
            })
            .count();
        assert_eq!(
            reachable_node_count(source.root().as_node(), Limits::MAX.nodes).unwrap(),
            (expected_rows, expected_tree)
        );
        let copy = ReadOnlyDocument::from_document(&source).unwrap();
        for &(position, attributes) in &copy.child_order {
            let actual_attributes = copy
                .resolve(copy.handle_from_index(position))
                .unwrap()
                .attribute_nodes()
                .count();
            assert_eq!(attributes as usize, actual_attributes);
        }
    }

    #[test]
    fn root_and_implicit_namespace_copy_failures_are_returned_without_unwinding() {
        let source = Document::parse_str_internal("<r a='value'/>").unwrap();
        for capacity in [0, 1] {
            let mut target = ReadOnlyDocument::with_copy_capacity(capacity).unwrap();
            let error = target.copy_tree(source.root().as_node()).unwrap_err();
            assert!(error.is_capacity_exceeded(), "{error}");
        }
        let mut target = ReadOnlyDocument::with_copy_capacity(source.arena_len())
            .unwrap()
            .with_limits(Limits::MAX.nodes, 0);
        target.interner.clone_from(source.interner());
        let error = target.copy_tree(source.root().as_node()).unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
    }

    #[test]
    #[cfg(feature = "std")]
    fn copying_propagates_identity_exhaustion_after_source_preflight() {
        let source = Document::parse_str_internal("<r/>").unwrap();
        crate::dom::DocTag::with_identity_exhausted(|| {
            let error = ReadOnlyDocument::from_document(&source).unwrap_err();
            assert!(error.is_capacity_exceeded(), "{error}");
            assert_eq!(error.context(), Some("document identity capacity exceeded"));
        });
    }

    #[test]
    fn unsupported_handles_leave_fast_sort_inputs_unchanged() {
        let source = Document::parse_str_internal("<r><a/><b/></r>").unwrap();
        let copy = ReadOnlyDocument::from_document(&source).unwrap();
        let foreign = source.root().as_node().handle();
        let valid = copy.root().as_node().handle();
        let outside = valid.with_index(u32::try_from(copy.rows.len()).unwrap());
        for invalid in [
            foreign,
            outside,
            outside.with_index(outside.index.get() + 1),
        ] {
            assert!(!copy.contains_handle(invalid));
            assert_eq!(
                copy.local_resolve(invalid),
                Err(crate::dom::NodeAccessError::InvalidHandle)
            );
            let mut handles = [invalid, copy.node_handle(2), valid];
            let before = handles;
            assert!(!copy.local_sort_document_order(&mut handles));
            assert_eq!(handles, before);
        }
    }

    #[test]
    fn absent_scalar_values_never_claim_bytes_in_packed_diagnostics() {
        let document =
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:p='urn:p'><empty/><p:valued a='value'>text</p:valued></r>",
            ))
            .unwrap();
        for row in &document.rows {
            if row.text_span.0 == NO_TEXT {
                assert_eq!(row.text_span.1, 0, "absent scalar value: {row:?}");
            }
        }
        assert_eq!(document.root().as_node().string_value(), "text");
    }

    #[test]
    #[cfg(feature = "std")]
    fn private_scalar_and_auxiliary_copy_guards_reject_foreign_targets_before_writing() {
        let source = Document::parse_str_internal("<r/>").unwrap();
        let foreign = source.root().as_node().handle();
        let old = source.document_element().unwrap().as_node();
        for operation in 0..3 {
            let mut target = ReadOnlyDocument::with_copy_capacity(1).unwrap();
            let own = target.push_node(NodeKind::Text, None).unwrap();
            target.set_text(own, "original").unwrap();
            let failed = panic::catch_unwind(panic::AssertUnwindSafe(|| match operation {
                0 => target.set_text(foreign, "replacement"),
                1 => target.copy_attributes(old, foreign),
                _ => target.copy_namespaces(old, foreign),
            }));
            assert!(failed.is_err(), "foreign destination was accepted");
            assert_eq!(target.text_buf, "original");
            assert_eq!(target.text_at(own), Some("original"));
        }
    }

    #[test]
    #[cfg(feature = "std")]
    fn copying_and_index_rebuilding_reserve_exact_orders_and_visit_only_elements() {
        let source = Document::parse_str_internal(
            "<r xml:id='root'><a/>text<!--comment--><?pi data?><b a='value'/></r>",
        )
        .unwrap();
        let expected_tree = source.root().as_node().descendants().count() + 1;
        let expected_elements = source
            .root()
            .as_node()
            .descendants()
            .filter(|node| node.kind() == NodeKind::Element)
            .count();
        let (mut copy, counts) =
            campaign_work::observe(|| ReadOnlyDocument::from_document(&source).unwrap());
        assert_eq!(
            counts.get(&Work::ReadOnlyOrderReservation),
            Some(&expected_tree)
        );
        assert_eq!(counts.get(&Work::ReadOnlyIdVisit), Some(&expected_elements));
        let expected_order = copy.child_order.clone();
        let ((), counts) =
            campaign_work::observe(|| copy.build_child_order_with_capacity(expected_tree));
        assert_eq!(copy.child_order, expected_order);
        assert_eq!(
            counts.get(&Work::ReadOnlyOrderReservation),
            Some(&expected_tree)
        );
        let ((), counts) = campaign_work::observe(|| copy.build_id_index());
        assert_eq!(counts.get(&Work::ReadOnlyIdVisit), Some(&expected_elements));
        let (range, counts) = campaign_work::observe(|| copy.descendant_range(0));
        assert_eq!(range.len(), expected_tree - 1);
        assert_eq!(counts.get(&Work::ReadOnlyRangeSearch), None);
        let (doctype, counts) = campaign_work::observe(|| copy.local_doctype_info(2));
        assert_eq!(doctype, None);
        assert_eq!(counts.get(&Work::ReadOnlyDoctypeScan), None);
    }

    #[test]
    #[cfg(feature = "std")]
    fn non_tail_text_extension_uses_a_linear_exact_reservation() {
        let mut document = ReadOnlyDocument::with_capacity(2).unwrap();
        let text = document.push_node(NodeKind::Text, None).unwrap();
        document.set_text(text, "abc").unwrap();
        let later = document.push_node(NodeKind::Comment, None).unwrap();
        document.set_text(later, "later").unwrap();
        let ((), counts) = campaign_work::observe(|| document.extend_text(text, "defg").unwrap());
        assert_eq!(document.text_at(text), Some("abcdefg"));
        assert_eq!(document.text_at(later), Some("later"));
        assert_eq!(
            counts.get(&Work::ReadOnlyMergeReservation),
            Some(&"abcdefg".len())
        );
    }

    #[test]
    #[cfg(feature = "std")]
    fn declared_id_rebuild_discards_cached_entries_and_sorts_first_duplicates() {
        let xml = "<!DOCTYPE r [<!ATTLIST item key ID #IMPLIED>]><r>\
            <first xml:id='z'/><middle xml:id='a'/><last xml:id='z'/>\
            <notid xml:lang='language'/><item key='declared'/></r>";
        let (document, counts) = campaign_work::observe(|| {
            ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .unwrap()
        });
        assert_eq!(counts.get(&Work::ReadOnlyIdCarry), Some(&0));
        for (id, name) in [("z", "first"), ("a", "middle"), ("declared", "item")] {
            assert_eq!(
                document.element_by_id(id).unwrap().as_node().local_name(),
                Some(name)
            );
        }
        assert!(document.element_by_id("language").is_none());
        assert_eq!(document.id_index.len(), 3);
    }

    #[test]
    fn copy_node_counts_stop_at_the_limit() {
        assert_eq!(node_count_within(7, 7).unwrap(), 7);
        let error = node_count_within(8, 7).expect_err("one over the node limit");
        assert!(error.is_capacity_exceeded());
        assert_eq!(error.context(), Some("node count limit reached"));
        let document = Document::parse_str_internal("<r xmlns:p='urn:p' a='1'><c/>t</r>").unwrap();
        let root = NodeRef::from_position(&document, document.storage_root());
        let (count, tree_count) = reachable_node_count(root, Limits::MAX.nodes).unwrap();
        assert_eq!(
            reachable_node_count(root, count).unwrap(),
            (count, tree_count)
        );
        assert!(
            reachable_node_count(root, count - 1)
                .unwrap_err()
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn text_offsets_report_overflow_as_text_capacity() {
        assert_eq!(text_end(usize::MAX - 2, 2, usize::MAX).unwrap(), usize::MAX);
        let error = text_end(usize::MAX - 2, 3, usize::MAX).expect_err("offset overflow");
        assert!(error.is_capacity_exceeded());
        assert_eq!(error.context(), Some("text arena limit reached"));
    }

    #[test]
    fn borrowed_id_keys_keep_utf8_prefixes_and_first_duplicate_on_both_load_paths() {
        let xml =
            "<r><a xml:id='z'/><b xml:id='é'/><c xml:id='a'/><d xml:id='é'/><e xml:id='éx'/></r>";
        let mutable = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let parsed = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let copied = ReadOnlyDocument::from_document(&mutable).unwrap();
        for document in [parsed, copied] {
            assert_eq!(
                document.element_by_id("é").unwrap().as_node().local_name(),
                Some("b")
            );
            assert_eq!(
                document.element_by_id("éx").unwrap().as_node().local_name(),
                Some("e")
            );
            assert_eq!(
                document.element_by_id("a").unwrap().as_node().local_name(),
                Some("c")
            );
            assert!(document.element_by_id("éxx").is_none());
            assert_eq!(document.id_index.len(), 4);
            assert_eq!(document.id_index.capacity(), document.id_index.len());
        }
    }
    use crate::dom::NodeStorage;

    #[test]
    fn scalar_serialization_propagates_each_writer_validation_failure() {
        let mut builder = crate::dom::DocumentSink::new().expect("builder");
        builder
            .doctype("bad name", None, None)
            .expect("deferred doctype validation");
        builder.start_element(None, "r", &[], &[]).expect("root");
        builder.text("\0").expect("deferred text validation");
        builder
            .comment("bad--comment")
            .expect("deferred comment validation");
        builder.cdata("\u{1}").expect("deferred CDATA validation");
        builder.end_element(None, "r").expect("end root");
        let packed =
            ReadOnlyDocument::from_document(&builder.into_document()).expect("packed copy");
        let options = WriterOptions::new().with_write_declaration(false);
        let mut checked = Vec::new();
        for node in packed.root().as_node().descendants() {
            let mut writer = PushWriter::with_options(&options);
            let expected = match node.kind() {
                NodeKind::Text => writer.text("\0"),
                NodeKind::CData => writer.cdata("\u{1}"),
                NodeKind::Comment => writer.comment("bad--comment"),
                NodeKind::DocumentType => writer.doctype("bad name", None, None),
                _ => continue,
            }
            .expect_err("invalid scalar content");
            let actual = packed
                .serialize_bytes(node.handle(), &options)
                .expect_err("the writer rejected this scalar");
            assert_eq!(actual, expected);
            checked.push(node.kind());
        }
        assert_eq!(
            checked,
            [
                NodeKind::DocumentType,
                NodeKind::Text,
                NodeKind::Comment,
                NodeKind::CData
            ]
        );
    }

    #[test]
    fn scalar_serialization_preserves_each_node_kind_and_ignores_auxiliary_nodes() {
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str_with_options(
            "<!DOCTYPE r><r xmlns:p='urn:p' a='value'>\
             text<!--comment--><![CDATA[cdata]]><?target data?></r>",
            &crate::stream::ReaderOptions::default().with_coalesce_character_data(false),
        ))
        .unwrap();
        let options = WriterOptions::default().with_write_declaration(false);
        let mut kinds = Vec::new();
        for node in ro.root().as_node().descendants() {
            let expected = match node.kind() {
                NodeKind::Text => "text",
                NodeKind::CData => "<![CDATA[cdata]]>",
                NodeKind::Comment => "<!--comment-->",
                NodeKind::ProcessingInstruction => "<?target data?>",
                NodeKind::DocumentType => "\n<!DOCTYPE r>",
                _ => continue,
            };
            assert_eq!(
                ro.serialize_bytes(node.handle(), &options).unwrap(),
                expected.as_bytes()
            );
            kinds.push(node.kind());
        }
        assert_eq!(
            kinds,
            [
                NodeKind::DocumentType,
                NodeKind::Text,
                NodeKind::Comment,
                NodeKind::CData,
                NodeKind::ProcessingInstruction,
            ]
        );
        let element = ro.document_element().unwrap();
        for node in [
            element.attributes().next().unwrap().as_node().handle(),
            element.as_node().namespace_nodes().next().unwrap().handle(),
        ] {
            assert_eq!(ro.serialize_bytes(node, &options).unwrap(), [] as [u8; 0]);
        }
        for (target, data) in [("bad target", "data"), ("target", "bad?>data")] {
            let mut document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
            let root = document.document_element().unwrap().as_node().handle();
            let instruction = document.create_pi(target, data).unwrap().into_handle();
            document
                .edit(root)
                .unwrap()
                .append_child(instruction)
                .unwrap();
            let packed = ReadOnlyDocument::from_document(&document).unwrap();
            let instruction = packed
                .document_element()
                .unwrap()
                .as_node()
                .first_child()
                .unwrap()
                .handle();
            let expected = PushWriter::with_options(&options)
                .processing_instruction(target, data)
                .unwrap_err();
            assert_eq!(
                packed.serialize_bytes(instruction, &options).unwrap_err(),
                expected
            );
        }
    }

    #[test]
    fn packed_navigation_rejects_foreign_sort_inputs_without_reordering_them() {
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = ro.root_handle().as_node();
        assert!(NodeStorage::local_has_stable_string_values(&ro));
        assert_eq!(NodeStorage::local_next_attribute(&ro, ro.slot(root)), None);
        let other = Document::new().unwrap();
        let original = [root, other.root().as_node().handle()];
        let mut handles = original;
        assert!(!NodeStorage::local_sort_document_order(&ro, &mut handles));
        assert_eq!(handles, original);
    }

    #[test]
    fn filtering_does_not_reserve_storage_for_discarded_content() {
        let input = format!(
            "<r><!--{}--><?discard {}?></r>",
            "x".repeat(100_000),
            "y".repeat(100_000)
        );
        let doc = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::XSD),
            );
            dom::ReadOnlyDocument::parse_with_options(
                StringEventReader::from_str_with_options(
                    &input,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap();
        assert_eq!(doc.rows.len(), 3);
        assert_eq!(
            doc.rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
            [NodeKind::Document, NodeKind::Namespace, NodeKind::Element]
        );
        assert!(doc.rows.capacity() < 16);
        assert!(doc.text_buf.capacity() < 64);
        assert_eq!(doc.to_xml_string().unwrap(), "<r></r>");
    }

    #[test]
    fn copy_capacity_hints_preserve_packed_sources_and_exclude_detached_native_rows() {
        let mut source = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:test'><p:a xml:id='kept'/><b/></r>",
        ))
        .expect("valid XML parses");
        assert!(source.storage_copy_capacity().is_some());
        let packed = ReadOnlyDocument::from_document(&source).expect("native source copies");
        let copied = ReadOnlyDocument::from_document(&packed).expect("packed source copies");
        assert_eq!(
            copied.to_xml_string().unwrap(),
            packed.to_xml_string().unwrap()
        );
        assert!(copied.element_by_id("kept").is_some());
        assert_eq!(copied.rows.len(), copied.copy_limit);
        let detached = source
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        source.detach(detached);
        assert!(source.storage_copy_capacity().is_none());
        let reachable = ReadOnlyDocument::from_document(&source).expect("only attached rows copy");
        assert_eq!(
            reachable.to_xml_string().unwrap(),
            source.to_xml_string().unwrap()
        );
        assert!(reachable.element_by_id("kept").is_none());
        assert_eq!(reachable.rows.len(), reachable.copy_limit);
    }

    #[test]
    fn private_read_only_identity_edges_are_observable() {
        let doc = Document::parse(StringEventReader::from_str(r#"<r xml:id="id"><a/></r>"#))
            .expect("valid XML parses");
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        assert_eq!(ro.rows.len(), ro.copy_limit);
        let root = LegacyNavigator::root_handle(&ro);
        assert_eq!(ro.text_at(root), None);
        let ids = IdMatcher::new(&ro.id_attributes, &ro.interner);
        assert!(!ro.is_id_attribute(root, &ids));
        assert_eq!(
            LegacyNavigator::cursor_element_by_id_in(&ro, root, "id"),
            ro.element_by_id("id")
                .map(|element| element.as_node().handle())
        );

        let generic = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<r xml:id="generic">&amp;</r>"#,
        ))
        .expect("generic reader path parses");
        assert!(
            generic
                .element_by_id("generic")
                .map(|element| element.as_node().handle())
                .is_some()
        );

        let raw =
            ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r xml:id="raw" a="1"/>"#))
                .expect("namespaced raw path parses");
        let element = raw
            .element_by_id("raw")
            .map(|element| element.as_node().handle())
            .expect("xml:id is indexed");
        assert_eq!(raw.attribute_count(element), 2);

        let entity = ReadOnlyDocument::parse(StringEventReader::from_str("<r>&amp;</r>"))
            .expect("cooked entity parse succeeds");
        assert_eq!(
            LegacyNavigator::string_value(&entity, LegacyNavigator::root_handle(&entity)),
            "&"
        );
    }

    #[test]
    fn packed_copy_finishes_columns_metadata_and_spare_capacity() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]><r><item code="target" a="1"/></r>"#,
        ))
        .expect("valid XML parses");
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        assert_eq!(ro.rows.capacity(), ro.rows.len());
        assert_eq!(ro.child_order.capacity(), ro.child_order.len());
        assert_eq!(ro.text_buf.capacity(), ro.text_buf.len());
        assert_eq!(ro.id_attributes, doc.id_attributes);
        assert!(
            ro.element_by_id("target")
                .map(|element| element.as_node().handle())
                .is_some()
        );
        let copied_root = ro
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("copied root");
        let copied_item = ro
            .cursor_descendants(copied_root)
            .find(|&node| ro.kind(node) == NodeKind::Element)
            .expect("copied item");
        assert_eq!(ro.attribute_count(copied_item), 2);
        assert!(ro.interner.is_frozen());
        assert!(ro.child_order.iter().all(|(node, _)| !matches!(
            ro.rows[node.get() as usize].kind,
            NodeKind::Attribute | NodeKind::Namespace
        )));
    }

    #[test]
    fn serialize_prevalidated_respects_fragments_and_reserves_exact_capacity() {
        let ro =
            ReadOnlyDocument::parse(StringEventReader::from_str("<?xml version=\"1.0\"?><a/>"))
                .expect("parse");
        let root = ro.root_handle().as_node();
        let frag_opts = WriterOptions::new().with_fragments(true);
        assert_eq!(ro.serialize_bytes(root, &frag_opts).unwrap(), b"<a></a>");

        let doc_opts = WriterOptions::new().with_write_declaration(false);
        let bytes = ro.serialize_bytes(root, &doc_opts).unwrap();
        assert_eq!(bytes, b"<a></a>");
        assert_eq!(bytes.capacity(), ro.text_buf.len() + ro.rows.len() * 16);
    }

    #[test]
    fn terminal_read_only_subtree_ends_at_the_arena_boundary() {
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/></r>"))
            .expect("valid XML parses");
        let a = ro
            .cursor_descendants(ro.root_handle().as_node())
            .last()
            .expect("child exists");
        assert_eq!(ro.subtree_end_slot(a), ro.rows.len());
    }

    #[expect(clippy::panic, reason = "test helper requires a start-tag fixture")]
    fn first_raw_attrs(xml: &str) -> RawAttrs<'_> {
        match RawReader::new(xml).next() {
            Some(Ok(RawEvent::StartElement { attrs, .. })) => attrs,
            event => panic!("expected a raw start element, got {event:?}"),
        }
    }

    #[test]
    #[should_panic(expected = "expected a raw start element")]
    fn raw_attribute_fixture_helper_rejects_non_elements() {
        let _ = first_raw_attrs("<");
    }

    #[test]
    fn raw_attribute_validators_reject_malformed_and_adversarial_sets() {
        let mut simple = Vec::new();
        assert!(parse_simple_attributes(
            first_raw_attrs("<r a = 'v' />"),
            &mut simple
        ));
        for xml in [
            "<r a/>",
            "<r a=v/>",
            "<r a='<'/>",
            "<r a='\t'/>",
            "<r a='é'/>",
            "<r a='aé'/>",
            "<r a='1'b='2'/>",
            "<r a='1' a='2'/>",
            "<r :a='1'/>",
        ] {
            simple.clear();
            assert!(!parse_simple_attributes(first_raw_attrs(xml), &mut simple));
        }

        let mut raw = Vec::new();
        assert!(parse_raw_attributes(first_raw_attrs("<r/>"), &mut raw));
        assert!(parse_raw_attributes(
            first_raw_attrs("<r xmlns:p = 'u' p:a = 'v' />"),
            &mut raw
        ));
        for xml in [
            "<r xmlns:p/>",
            "<r xmlns:p=u/>",
            "<r xmlns:p 'u'/>",
            "<r xmlns:p='<'/>",
            "<r xmlns:p='\t'/>",
            "<r xmlns:p='é'/>",
            "<r xmlns:p='aé'/>",
            "<r xmlns:p='u' xmlns:p='v'/>",
            "<r xmlns:='u'/>",
            "<r a='1'b='2'/>",
        ] {
            raw.clear();
            assert!(!parse_raw_attributes(first_raw_attrs(xml), &mut raw));
        }

        let many = format!(
            "<r {}/>",
            (0..17)
                .map(|i| format!("a{i}='v'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        simple.clear();
        raw.clear();
        assert!(!parse_simple_attributes(
            first_raw_attrs(&many),
            &mut simple
        ));
        assert!(!parse_raw_attributes(first_raw_attrs(&many), &mut raw));

        let most = format!(
            "<r {}/>",
            (0..16)
                .map(|i| format!("a{i}='v'"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        simple.clear();
        raw.clear();
        assert!(parse_simple_attributes(first_raw_attrs(&most), &mut simple));
        assert!(parse_raw_attributes(first_raw_attrs(&most), &mut raw));
        assert_eq!((simple.len(), raw.len()), (16, 16));

        let long_name = "a".repeat(1025);
        let long = format!("<r {long_name}='v'/>");
        simple.clear();
        raw.clear();
        assert!(!parse_simple_attributes(
            first_raw_attrs(&long),
            &mut simple
        ));
        assert!(!parse_raw_attributes(first_raw_attrs(&long), &mut raw));

        let boundary_name = "a".repeat(MAX_RAW_NAME_LEN);
        let boundary = format!("<r {boundary_name}='\u{7f}'/>");
        raw.clear();
        assert!(parse_raw_attributes(first_raw_attrs(&boundary), &mut raw));
        assert_eq!(raw[0].name, boundary_name);
        assert_eq!(raw[0].value, "\u{7f}");
    }

    #[test]
    fn raw_namespace_helpers_cover_reserved_and_missing_bindings() {
        assert_eq!(parse_simple_qname("p:local"), Some((Some("p"), "local")));
        assert_eq!(parse_simple_qname("local"), Some((None, "local")));
        for name in ["", ":local", "p:", "p:a:b", "xmlns:a", "é"] {
            assert_eq!(parse_simple_qname(name), None);
        }

        assert!(valid_namespace_binding(Some("xml"), XML_NS_URI));
        assert!(!valid_namespace_binding(Some("xml"), "urn:x"));
        assert!(!valid_namespace_binding(Some("xmlns"), "urn:x"));
        assert!(!valid_namespace_binding(Some("p"), ""));
        assert!(!valid_namespace_binding(Some("p"), XML_NS_URI));
        assert!(!valid_namespace_binding(Some("p"), XMLNS_NS_URI));
        assert!(!valid_namespace_binding(None, XML_NS_URI));
        assert!(!valid_namespace_binding(None, XMLNS_NS_URI));
        assert!(!valid_namespace_binding(Some("p"), "\u{80}"));
        assert!(!valid_namespace_binding(Some("p"), "aé"));
        assert!(valid_namespace_binding(Some("p"), " \u{7f}"));

        let declarations = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:new",
            },
            SinkNs {
                prefix: Some("gone"),
                uri: "",
            },
        ];
        let scope = [("p", "urn:old"), ("q", "urn:q")];
        assert_eq!(
            resolve_raw_prefix("xml", &declarations, &scope),
            Some(XML_NS_URI)
        );
        assert_eq!(
            resolve_raw_prefix("p", &declarations, &scope),
            Some("urn:new")
        );
        assert_eq!(
            resolve_raw_prefix("q", &declarations, &scope),
            Some("urn:q")
        );
        assert_eq!(resolve_raw_prefix("gone", &declarations, &scope), None);
        assert_eq!(resolve_raw_prefix("missing", &declarations, &scope), None);
    }

    #[test]
    fn namespace_without_a_uri_has_an_empty_string_value() {
        let mut ro = ReadOnlyDocument::with_capacity(1).unwrap();
        let namespace = ro
            .push_node(NodeKind::Namespace, None)
            .expect("room for namespace");
        assert_eq!(LegacyNavigator::string_value(&ro, namespace), "");

        let text = ro
            .push_node(NodeKind::Text, None)
            .expect("room for text node");
        assert_eq!(LegacyNavigator::string_value(&ro, text), "");
    }

    #[test]
    fn direct_builder_preserves_an_unresolved_attribute_prefix_lexically() {
        let mut builder = RoBuilder::<false>::with_capacity(0).unwrap();
        let attrs = [
            SinkAttr {
                prefix: Some("p"),
                local: "code",
                value: "7",
            },
            SinkAttr {
                prefix: Some("xml"),
                local: "id",
                value: "direct",
            },
        ];
        Sink::start_element(&mut builder, None, "item", &attrs, &[])
            .expect("builder accepts the element");
        Sink::end_element(&mut builder, None, "item").expect("builder closes the element");

        let ro = builder.finish();
        let item = LegacyNavigator::cursor_first_child(&ro, LegacyNavigator::root_handle(&ro))
            .expect("document has an element");
        let attr =
            LegacyNavigator::cursor_first_attribute(&ro, item).expect("element has an attribute");
        let qname = LegacyNavigator::qname(&ro, attr).expect("attribute has a qualified name");
        assert_eq!(
            qname.prefix.map(|prefix| ro.interner.resolve(prefix)),
            Some("p")
        );
        assert_eq!(
            LegacyNavigator::expanded_name(&ro, attr)
                .expect("attribute has an expanded name")
                .namespace,
            None
        );
        assert_eq!(LegacyNavigator::string_value(&ro, attr), "7");
        assert_eq!(
            ro.element_by_id("direct")
                .map(|element| element.as_node().handle()),
            Some(item)
        );
    }

    #[test]
    fn direct_sink_builder_handles_fresh_namespaces_and_multiple_declarations() {
        let mut builder = RoBuilder::<false>::with_capacity(0).unwrap();
        let attrs = [SinkAttr {
            prefix: Some("p"),
            local: "code",
            value: "7",
        }];
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:test",
            },
            SinkNs {
                prefix: Some("q"),
                uri: "urn:other",
            },
        ];
        Sink::start_element(&mut builder, Some("p"), "item", &attrs, &namespaces)
            .expect("builder accepts the element");
        Sink::start_element(&mut builder, Some("p"), "child", &[], &[])
            .expect("child inherits the namespace");

        let ro = builder.finish();
        let item = LegacyNavigator::cursor_first_child(&ro, LegacyNavigator::root_handle(&ro))
            .expect("element exists");
        let attr = LegacyNavigator::cursor_first_attribute(&ro, item).expect("attribute exists");
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::expanded_name(&ro, attr)
                    .expect("attribute is named")
                    .namespace
                    .expect("attribute namespace is resolved")
            ),
            "urn:test"
        );
        let first_ns =
            LegacyNavigator::cursor_first_namespace(&ro, item).expect("first namespace exists");
        assert!(LegacyNavigator::cursor_next_namespace(&ro, first_ns).is_some());
    }

    #[test]
    fn direct_sink_restores_namespace_scope_and_element_stack() {
        let mut builder = RoBuilder::<false>::with_capacity(0).unwrap();
        let outer = [SinkNs {
            prefix: Some("p"),
            uri: "urn:outer",
        }];
        Sink::start_element(&mut builder, Some("p"), "root", &[], &outer).expect("root");
        let inner = [SinkNs {
            prefix: Some("p"),
            uri: "urn:inner",
        }];
        let attribute = [SinkAttr {
            prefix: Some("p"),
            local: "a",
            value: "1",
        }];
        Sink::start_element(&mut builder, Some("p"), "inner", &attribute, &inner).expect("inner");
        Sink::end_element(&mut builder, Some("p"), "inner").expect("end inner");
        Sink::start_element(&mut builder, Some("p"), "after", &attribute, &[]).expect("after");
        Sink::end_element(&mut builder, Some("p"), "after").expect("end after");
        Sink::end_element(&mut builder, Some("p"), "root").expect("end root");
        let ro = builder.finish();

        let root = ro
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let mut children = ro
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let inner = children.next().expect("inner");
        let after = children.next().expect("after");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, inner), Some(root));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, after), Some(root));
        assert_eq!(
            LegacyNavigator::cursor_prev_sibling(&ro, after),
            Some(inner)
        );
        assert_eq!(
            ro.interner.resolve(
                ro.expanded_name(inner)
                    .expect("inner name")
                    .namespace
                    .expect("inner namespace")
            ),
            "urn:inner"
        );
        assert_eq!(
            ro.interner.resolve(
                ro.expanded_name(after)
                    .expect("after name")
                    .namespace
                    .expect("after namespace")
            ),
            "urn:outer"
        );
        let inner_attr = ro.cursor_first_attribute(inner).expect("inner attr");
        let after_attr = ro.cursor_first_attribute(after).expect("after attr");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, inner_attr), Some(inner));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, after_attr), Some(after));
        assert_eq!(
            ro.interner.resolve(
                ro.expanded_name(inner_attr)
                    .expect("inner attr name")
                    .namespace
                    .expect("inner attr namespace")
            ),
            "urn:inner"
        );
        assert_eq!(
            ro.interner.resolve(
                ro.expanded_name(after_attr)
                    .expect("after attr name")
                    .namespace
                    .expect("after attr namespace")
            ),
            "urn:outer"
        );
        assert_eq!(ro.attribute_count(inner), 1);
        assert_eq!(ro.attribute_count(after), 1);
        assert_eq!(ro.child_order.len(), 4);
        assert_eq!(
            ro.child_order
                .iter()
                .map(|&(_, count)| count)
                .collect::<Vec<_>>(),
            [0, 0, 1, 1]
        );
    }

    #[test]
    fn direct_sink_materializes_doctype_namespaces_and_id_kinds_exactly() {
        let mut builder = RoBuilder::<false>::with_capacity(0).unwrap();
        Sink::doctype(&mut builder, "r", None, None).expect("doctype");
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            },
            SinkNs {
                prefix: None,
                uri: "urn:default",
            },
        ];
        let attributes = [
            SinkAttr {
                prefix: None,
                local: "plain",
                value: "plain",
            },
            SinkAttr {
                prefix: Some("p"),
                local: "qualified",
                value: "qualified",
            },
            SinkAttr {
                prefix: Some("xml"),
                local: "id",
                value: "xml-id",
            },
            SinkAttr {
                prefix: None,
                local: "id",
                value: "not-an-id",
            },
        ];
        Sink::start_element(&mut builder, None, "r", &attributes, &namespaces).expect("root");
        Sink::processing_instruction(&mut builder, "target", "data").expect("PI");
        Sink::end_element(&mut builder, None, "r").expect("end root");
        let ro = builder.finish();

        let document = ro.root_handle().as_node();
        let doctype = ro.cursor_first_child(document).expect("doctype");
        let root = ro.cursor_next_sibling(doctype).expect("root");
        assert_eq!(ro.kind(doctype), NodeKind::DocumentType);
        assert_eq!(ro.cursor_parent(doctype), Some(document));
        assert_eq!(ro.cursor_parent(root), Some(document));
        let namespace_nodes: Vec<_> = ro.cursor_namespaces(root).collect();
        assert_eq!(namespace_nodes.len(), 2);
        assert_eq!(ro.cursor_parent(namespace_nodes[0]), Some(root));
        assert_eq!(ro.cursor_parent(namespace_nodes[1]), Some(root));
        assert_eq!(ro.namespace_node_name(namespace_nodes[0]), Some("p"));
        assert_eq!(ro.namespace_node_name(namespace_nodes[1]), Some(""));
        assert_eq!(ro.string_value(namespace_nodes[0]), "urn:p");
        assert_eq!(ro.string_value(namespace_nodes[1]), "urn:default");

        let attrs: Vec<_> = ro.cursor_attributes(root).collect();
        assert_eq!(attrs.len(), 4);
        assert_eq!(ro.expanded_name(attrs[0]).expect("plain").namespace, None);
        assert_eq!(
            ro.interner.resolve(
                ro.expanded_name(attrs[1])
                    .expect("qualified")
                    .namespace
                    .expect("qualified namespace")
            ),
            "urn:p"
        );
        let declared_namespace = ro.cursor_first_namespace(root).expect("declared namespace");
        assert_eq!(ro.cursor_parent(declared_namespace), Some(root));
        assert_eq!(
            ro.element_by_id("xml-id")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(
            ro.element_by_id("not-an-id")
                .map(|element| element.as_node().handle()),
            None
        );
        assert_eq!(ro.attribute_count(root), 4);
        let pi = ro.cursor_first_child(root).expect("PI child");
        assert_eq!(ro.kind(pi), NodeKind::ProcessingInstruction);
        assert_eq!(ro.cursor_parent(pi), Some(root));
        assert_eq!(ro.pi_target(pi), Some("target"));
        assert_eq!(ro.string_value(pi), "data");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one event stream verifies all retained metadata and links"
    )]
    fn cooked_builder_preserves_all_event_metadata_and_links() {
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<!DOCTYPE p:r [<!ATTLIST p:r code ID #IMPLIED>]><p:r xmlns:p="urn:p" code="rid" p:a="1" xml:id="xml-root" id="plain"><p:child/>before&amp;after<!--m--><![CDATA[c]]><?pi d?></p:r>"#))
        .expect("valid XML parses through the cooked reader");
        let document = LegacyNavigator::root_handle(&ro);
        let doctype = LegacyNavigator::cursor_first_child(&ro, document).expect("doctype");
        let root = LegacyNavigator::cursor_next_sibling(&ro, doctype).expect("root");
        assert_eq!(LegacyNavigator::kind(&ro, doctype), NodeKind::DocumentType);
        assert_eq!(LegacyNavigator::cursor_parent(&ro, doctype), Some(document));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, root), Some(document));
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::expanded_name(&ro, root)
                    .expect("expanded root")
                    .namespace
                    .expect("root namespace")
            ),
            "urn:p"
        );
        let namespace = ro.cursor_first_namespace(root).expect("declared namespace");
        assert_eq!(ro.cursor_parent(namespace), Some(root));
        assert_eq!(ro.attribute_count(root), 4);
        let code = LegacyNavigator::cursor_first_attribute(&ro, root).expect("code");
        let namespaced = LegacyNavigator::cursor_next_attribute(&ro, code).expect("p:a");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, code), Some(root));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, namespaced), Some(root));
        assert!(LegacyNavigator::cursor_next_attribute(&ro, namespaced).is_some());
        assert_eq!(LegacyNavigator::string_value(&ro, code), "rid");
        assert_eq!(LegacyNavigator::string_value(&ro, namespaced), "1");
        let all_attributes: Vec<_> = ro.cursor_attributes(root).collect();
        assert_eq!(all_attributes.len(), 4);
        for pair in all_attributes.windows(2) {
            assert_eq!(
                LegacyNavigator::cursor_next_attribute(&ro, pair[0]),
                Some(pair[1])
            );
        }
        assert_eq!(
            LegacyNavigator::cursor_next_attribute(&ro, *all_attributes.last().expect("last attr")),
            None
        );
        assert_eq!(
            ro.element_by_id("rid")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(
            ro.element_by_id("xml-root")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(
            ro.element_by_id("plain")
                .map(|element| element.as_node().handle()),
            None
        );

        let children: Vec<_> = ro.cursor_children(root).collect();
        assert_eq!(
            children
                .iter()
                .map(|&node| LegacyNavigator::kind(&ro, node))
                .collect::<Vec<_>>(),
            [
                NodeKind::Element,
                NodeKind::Text,
                NodeKind::Comment,
                NodeKind::CData,
                NodeKind::ProcessingInstruction,
            ]
        );
        for (previous, next) in children.iter().zip(&children[1..]) {
            assert_eq!(
                LegacyNavigator::cursor_next_sibling(&ro, *previous),
                Some(*next)
            );
            assert_eq!(
                LegacyNavigator::cursor_prev_sibling(&ro, *next),
                Some(*previous)
            );
            assert_eq!(LegacyNavigator::cursor_parent(&ro, *next), Some(root));
        }
        let child = children[0];
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::expanded_name(&ro, child)
                    .expect("expanded child")
                    .namespace
                    .expect("child namespace")
            ),
            "urn:p"
        );
        assert_eq!(
            LegacyNavigator::string_value(&ro, children[1]),
            "before&after"
        );
        assert_eq!(LegacyNavigator::string_value(&ro, children[2]), "m");
        assert_eq!(LegacyNavigator::string_value(&ro, children[3]), "c");
        assert_eq!(LegacyNavigator::pi_target(&ro, children[4]), Some("pi"));
        assert_eq!(LegacyNavigator::string_value(&ro, children[4]), "d");
        assert_eq!(
            ro.child_order.last().expect("last child-order node").0,
            children[4].storage_index()
        );

        let ordinary = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r id='plain'><!--force cooked--></r>",
        ))
        .expect("ordinary id fixture");
        assert_eq!(
            ordinary
                .element_by_id("plain")
                .map(|element| element.as_node().handle()),
            None
        );
        let xml = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r xml:id='typed' id='plain'><!--force cooked--></r>",
        ))
        .expect("xml:id fixture");
        assert!(
            xml.element_by_id("typed")
                .map(|element| element.as_node().handle())
                .is_some()
        );
        assert_eq!(
            xml.element_by_id("plain")
                .map(|element| element.as_node().handle()),
            None
        );
    }

    #[test]
    fn simple_builder_preserves_exact_links_names_attributes_and_text() {
        let mut builder = RoBuilder::<true>::with_capacity(2).unwrap();
        let attrs = [
            SinkAttr {
                prefix: None,
                local: "a",
                value: "1",
            },
            SinkAttr {
                prefix: None,
                local: "b",
                value: "2",
            },
        ];
        Sink::start_element(&mut builder, None, "root", &attrs, &[]).expect("start root");
        Sink::start_element(&mut builder, None, "child", &[], &[]).expect("start child");
        Sink::text(&mut builder, "left").expect("text");
        Sink::cdata(&mut builder, "right").expect("cdata");
        Sink::end_element(&mut builder, None, "child").expect("end child");
        Sink::comment(&mut builder, "tail").expect("comment");
        Sink::end_element(&mut builder, None, "root").expect("end root");
        let ro = builder.finish();

        let document = LegacyNavigator::root_handle(&ro);
        let root = LegacyNavigator::cursor_first_child(&ro, document).expect("root");
        let child = LegacyNavigator::cursor_first_child(&ro, root).expect("child");
        let text = LegacyNavigator::cursor_first_child(&ro, child).expect("coalesced text");
        let comment = LegacyNavigator::cursor_next_sibling(&ro, child).expect("comment");
        assert_eq!(
            ro.interner.resolve(ro.qname(root).expect("name").local),
            "root"
        );
        assert_eq!(
            ro.interner.resolve(ro.qname(child).expect("name").local),
            "child"
        );
        assert_eq!(ro.attribute_count(root), 2);
        let first_attr = LegacyNavigator::cursor_first_attribute(&ro, root).expect("first attr");
        let second_attr =
            LegacyNavigator::cursor_next_attribute(&ro, first_attr).expect("second attr");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, first_attr), Some(root));
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::qname(&ro, first_attr)
                    .expect("first attr name")
                    .local
            ),
            "a"
        );
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::qname(&ro, second_attr)
                    .expect("second attr name")
                    .local
            ),
            "b"
        );
        assert_eq!(LegacyNavigator::string_value(&ro, first_attr), "1");
        assert_eq!(LegacyNavigator::string_value(&ro, second_attr), "2");
        assert_eq!(
            LegacyNavigator::cursor_next_attribute(&ro, second_attr),
            None
        );
        assert_eq!(LegacyNavigator::cursor_parent(&ro, child), Some(root));
        assert_eq!(
            LegacyNavigator::cursor_prev_sibling(&ro, comment),
            Some(child)
        );
        assert_eq!(LegacyNavigator::string_value(&ro, text), "leftright");
        assert_eq!(LegacyNavigator::string_value(&ro, comment), "tail");
        assert_eq!(ro.child_order.len(), 5);
        assert_eq!(
            ro.child_order
                .iter()
                .map(|&(_, count)| count)
                .collect::<Vec<_>>(),
            [0, 2, 0, 0, 0]
        );
        let implicit =
            LegacyNavigator::cursor_first_namespace(&ro, document).expect("implicit namespace");
        assert_eq!(
            LegacyNavigator::cursor_parent(&ro, implicit),
            Some(document)
        );
        let attached = RefCell::new(Vec::new());
        let mut collect = |node, count| {
            attached.borrow_mut().push((node, count));
        };
        ro.cursor_for_each_descendant_with_attribute_count(root, &mut collect);
        assert!(
            attached
                .borrow()
                .iter()
                .any(|&(node, count)| node == child && count == 0)
        );
        attached.borrow_mut().clear();
        ro.cursor_for_each_descendant_with_attribute_count(implicit, &mut collect);
        assert!(attached.borrow().is_empty());
    }

    #[test]
    fn finish_truncates_prefilled_rows_and_shrink_releases_every_reserve() {
        for ro in [
            RoBuilder::<false>::with_capacities(128, 32 * 1024)
                .unwrap()
                .finish(),
            RoBuilder::<true>::with_capacities(128, 32 * 1024)
                .unwrap()
                .finish(),
        ] {
            assert_eq!(ro.rows.len(), 2);
            assert_eq!(ro.rows.capacity(), 2);
            assert_eq!(ro.child_order.capacity(), ro.child_order.len());
            assert_eq!(ro.text_buf.capacity(), 0);
            assert!(ro.interner.is_frozen());
            assert_eq!(ro.interner.get("xml"), Some(Atom::XML));
        }

        let mut ro = ReadOnlyDocument::with_capacity(128).unwrap();
        ro.doctypes.reserve(128);
        ro.child_order.reserve(128);
        ro.text_buf.reserve(128);
        ro.id_attributes.reserve(128);
        let _ = ro.interner.intern("reserved");
        ro.shrink_to_fit();
        assert_eq!(ro.doctypes.capacity(), 0);
        assert_eq!(ro.rows.capacity(), 0);
        assert_eq!(ro.child_order.capacity(), 0);
        assert_eq!(ro.text_buf.capacity(), 0);
        assert_eq!(ro.id_attributes.capacity(), 0);
        assert!(ro.interner.is_frozen());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture verifies all columns built by the resolved raw event path"
    )]
    fn resolved_raw_builder_preserves_namespace_and_attribute_chains() {
        let mut builder = RoBuilder::<false>::with_capacity(0).unwrap();
        let namespaces = [
            SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            },
            SinkNs {
                prefix: None,
                uri: "urn:default",
            },
        ];
        let attributes = [
            ResolvedRawAttr {
                prefix: Some("p"),
                local: "a",
                value: "1",
                namespace: Some("urn:p"),
            },
            ResolvedRawAttr {
                prefix: None,
                local: "b",
                value: "2",
                namespace: None,
            },
        ];
        NamespacedRawSink::start_resolved_element(
            &mut builder,
            Some("p"),
            "root",
            Some("urn:p"),
            &attributes,
            &namespaces,
        )
        .expect("start root");
        NamespacedRawSink::start_resolved_element(
            &mut builder,
            Some("p"),
            "child",
            Some("urn:p"),
            &[],
            &[],
        )
        .expect("start child");
        NamespacedRawSink::end_resolved_element(&mut builder, Some("p"), "child")
            .expect("end child");
        NamespacedRawSink::start_resolved_element(
            &mut builder,
            Some("p"),
            "sibling",
            Some("urn:p"),
            &[],
            &[],
        )
        .expect("start sibling");
        NamespacedRawSink::end_resolved_element(&mut builder, Some("p"), "sibling")
            .expect("end sibling");
        NamespacedRawSink::end_resolved_element(&mut builder, Some("p"), "root").expect("end root");
        let ro = builder.finish();

        let root = LegacyNavigator::cursor_first_child(&ro, LegacyNavigator::root_handle(&ro))
            .expect("root");
        assert_eq!(
            ro.interner.resolve(
                LegacyNavigator::expanded_name(&ro, root)
                    .expect("expanded name")
                    .namespace
                    .expect("namespace")
            ),
            "urn:p"
        );
        let first_ns = LegacyNavigator::cursor_first_namespace(&ro, root).expect("first namespace");
        let second_ns =
            LegacyNavigator::cursor_next_namespace(&ro, first_ns).expect("second namespace");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, first_ns), Some(root));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, second_ns), Some(root));
        assert_eq!(LegacyNavigator::cursor_next_namespace(&ro, second_ns), None);
        let (first_prefix, first_uri) = ro.namespace_binding(first_ns).expect("first binding");
        let (second_prefix, second_uri) = ro.namespace_binding(second_ns).expect("second binding");
        assert_eq!(
            first_prefix.map(|prefix| ro.interner.resolve(prefix)),
            Some("p")
        );
        assert_eq!(ro.interner.resolve(first_uri), "urn:p");
        assert_eq!(second_prefix, None);
        assert_eq!(ro.interner.resolve(second_uri), "urn:default");
        let first_attr = LegacyNavigator::cursor_first_attribute(&ro, root).expect("first attr");
        let second_attr =
            LegacyNavigator::cursor_next_attribute(&ro, first_attr).expect("second attr");
        assert_eq!(LegacyNavigator::cursor_parent(&ro, first_attr), Some(root));
        assert_eq!(LegacyNavigator::cursor_parent(&ro, second_attr), Some(root));
        assert_eq!(
            LegacyNavigator::cursor_next_attribute(&ro, second_attr),
            None
        );
        assert_eq!(LegacyNavigator::string_value(&ro, first_attr), "1");
        assert_eq!(LegacyNavigator::string_value(&ro, second_attr), "2");
        let first_name = ro.qname(first_attr).expect("first attr qname");
        let second_name = ro.qname(second_attr).expect("second attr qname");
        assert_eq!(
            first_name.prefix.map(|prefix| ro.interner.resolve(prefix)),
            Some("p")
        );
        assert_eq!(ro.interner.resolve(first_name.local), "a");
        assert_eq!(
            ro.rows[first_attr.index()]
                .expanded_ns
                .map(|namespace| ro.interner.resolve(namespace)),
            Some("urn:p")
        );
        assert_eq!(second_name.prefix, None);
        assert_eq!(ro.interner.resolve(second_name.local), "b");
        assert_eq!(ro.attribute_count(root), 2);
        let children: Vec<_> = ro
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(children.len(), 2);
        assert_eq!(ro.cursor_parent(children[0]), Some(root));
        assert_eq!(ro.cursor_parent(children[1]), Some(root));
        assert_eq!(ro.cursor_prev_sibling(children[1]), Some(children[0]));
        assert_eq!(ro.child_order.len(), 4);
        assert_eq!(
            ro.child_order
                .iter()
                .map(|&(_, count)| count)
                .collect::<Vec<_>>(),
            [0, 2, 0, 0]
        );
    }

    #[test]
    fn mutable_copy_covers_every_text_bearing_node_kind() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r a="v">text<![CDATA[cdata]]><!--comment--><?target data?></r>"#,
        ))
        .expect("valid XML parses");
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits");
        assert_eq!(
            LegacyNavigator::string_value(&ro, LegacyNavigator::root_handle(&ro)),
            "textcdata"
        );
    }

    #[test]
    fn campaign_copy_reports_node_and_leaf_text_capacity_at_the_copy_site() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>leaf</r>",
        ))
        .unwrap();
        for (nodes, text) in [(2, Limits::MAX.text), (Limits::MAX.nodes, 0)] {
            let mut target = ReadOnlyDocument::with_copy_capacity(source.arena_len())
                .unwrap()
                .with_limits(nodes, text);
            target.interner.clone_from(source.interner());
            let error = target.copy_tree(source.root().as_node()).unwrap_err();
            assert!(error.is_capacity_exceeded(), "{error}");
        }
        let copied = ReadOnlyDocument::from_document(&source).unwrap();
        assert_eq!(copied.text_buf.len(), 4);
        for row in &copied.rows {
            if row.kind == NodeKind::Element {
                assert_eq!(row.text_span, (NO_TEXT, 0));
            }
        }
    }

    #[test]
    fn campaign_copy_interns_processing_instruction_targets_fallibly() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<?target data?><r/>",
        ))
        .unwrap();
        let pi = source.root().as_node().first_child().unwrap();
        assert_eq!(pi.kind(), NodeKind::ProcessingInstruction);
        let mut target = ReadOnlyDocument::with_copy_capacity(1).unwrap();
        target
            .interner
            .set_capacity_limits(target.interner.len(), usize::MAX);
        let error = target
            .copy_one(pi, NodeKind::ProcessingInstruction, None)
            .unwrap_err();
        assert!(error.is_capacity_exceeded(), "{error}");
    }

    #[test]
    fn copied_node_and_id_classification_reject_invalid_inputs() {
        let mut ro = ReadOnlyDocument::with_copy_capacity(1)
            .unwrap()
            .with_limits(0, Limits::MAX.text);
        let error = ro
            .push_copied_node(NodeKind::Text, None)
            .expect_err("node limit is zero");
        assert!(error.is_capacity_exceeded());
        assert!(format!("{error}").contains("node count"));

        let mut exact = ReadOnlyDocument::with_copy_capacity(1).unwrap();
        exact
            .push_copied_node(NodeKind::Text, None)
            .expect("single admitted row");
        assert!(
            exact
                .push_copied_node(NodeKind::Text, None)
                .expect_err("no row remains")
                .is_capacity_exceeded()
        );

        let ids = IdMatcher::new(&exact.id_attributes, &exact.interner);
        assert!(!exact.is_id_attribute(exact.node_handle(0), &ids));
    }

    #[test]
    fn mutable_copy_reports_text_capacity_for_attributes_and_leaf_nodes() {
        for xml in [r#"<r a="value"/>"#, "<r>value</r>"] {
            let doc = Document::parse(StringEventReader::from_str(xml)).expect("valid XML parses");
            let mut ro = ReadOnlyDocument::with_copy_capacity(doc.arena_len())
                .unwrap()
                .with_limits(Limits::MAX.nodes, 0);
            assert!(
                ro.copy_tree(doc.root().as_node())
                    .expect_err("text arena has no capacity")
                    .is_capacity_exceeded()
            );
        }
    }

    // `extend_text`'s only caller is `RoBuilder::leaf`, which only ever merges into a node that
    // it just created (and immediately gave a span via `set_text`) and that is still the tail of
    // `text_buf` — the fresh-node and non-contiguous branches are unreachable through that single,
    // strictly sequential SAX-driven call site. Exercise `extend_text` directly to prove both
    // defensive branches behave correctly regardless.
    // The three capacity ceilings need four gigabytes of text or four billion nodes to reach, so
    // the guards at them can only be exercised through the injected `Limits` seam. The comparisons
    // under test are the same ones the real ceilings use.
    #[test]
    fn a_text_value_landing_on_the_reserved_offset_is_an_error_not_a_silent_loss() {
        let length_error =
            text_len(u32::MAX as usize + 1, usize::MAX).expect_err("length exceeds u32");
        assert!(format!("{length_error}").contains("value length"));

        // A ceiling of 5 stands in for the real one: "hello" fills the arena exactly, so the next
        // value would start at the reserved offset, which `text_at` reads back as "no text". The
        // comparison exercised here is the one that keeps the real sentinel offset unreachable.
        let mut ro = ReadOnlyDocument::with_capacity(2)
            .unwrap()
            .with_limits(Limits::MAX.nodes, 5);
        let a = ro.push_node(NodeKind::Text, None).expect("room for a node");
        let b = ro.push_node(NodeKind::Text, None).expect("room for a node");
        ro.set_text(a, "hello").expect("the arena has room");

        let err = ro.set_text(b, "world").expect_err("the arena is full");
        assert!(err.is_capacity_exceeded());
        // The critical half of the assertion: the write must not have half-happened — `b` has no
        // value and `a`'s is undisturbed.
        assert_eq!(ro.text_at(b), None);
        assert_eq!(ro.text_at(a), Some("hello"));
    }

    #[test]
    fn exhausting_the_node_ceiling_is_an_error() {
        let mut ro = ReadOnlyDocument::with_capacity(2)
            .unwrap()
            .with_limits(1, Limits::MAX.text);
        ro.push_node(NodeKind::Text, None).expect("room for a node");
        let err = ro
            .push_node(NodeKind::Text, None)
            .expect_err("the arena is full");
        assert!(err.is_capacity_exceeded());
        assert!(format!("{err}").contains("node count"));
    }

    #[test]
    fn extend_text_reports_capacity_exhaustion_rather_than_wrapping() {
        let mut ro = ReadOnlyDocument::with_capacity(2)
            .unwrap()
            .with_limits(Limits::MAX.nodes, 4);
        let a = ro.push_node(NodeKind::Text, None).expect("room for a node");
        let b = ro.push_node(NodeKind::Text, None).expect("room for a node");
        ro.set_text(a, "hi").expect("the arena has room");
        ro.set_text(b, "yo").expect("the arena has room");
        // `a` is not the tail, so extending it re-appends at the tail — which is past the ceiling.
        let err = ro.extend_text(a, "!").expect_err("the arena is full");
        assert!(err.is_capacity_exceeded());
        assert!(format!("{err}").contains("text arena"));
        assert_eq!(ro.text_at(a), Some("hi"));
    }

    #[test]
    fn extend_text_sets_a_fresh_span_for_a_node_with_no_prior_text() {
        let mut ro = ReadOnlyDocument::with_capacity(1).unwrap();
        let node = ro.push_node(NodeKind::Text, None).expect("room for a node");
        assert_eq!(ro.rows[node.index()].text_span, (NO_TEXT, 0));
        ro.extend_text(node, "hi").expect("room for the text");
        assert_eq!(ro.text_at(node), Some("hi"));
    }

    #[test]
    fn extend_text_copies_and_reappends_when_the_node_is_not_the_arena_tail() {
        let mut ro = ReadOnlyDocument::with_capacity(2).unwrap();
        let a = ro.push_node(NodeKind::Text, None).expect("room for a node");
        ro.set_text(a, "hello").expect("room for the text");
        let b = ro.push_node(NodeKind::Text, None).expect("room for a node");
        ro.set_text(b, "world").expect("room for the text");
        // `a`'s span (0..5) is no longer the tail of `text_buf` ("helloworld"), so extending it
        // must copy its existing text out and re-append the merged value at the new tail.
        ro.extend_text(a, "!!!").expect("room for the text");
        assert_eq!(ro.text_at(a), Some("hello!!!"));
        assert_eq!(ro.text_at(b), Some("world"));
        assert_eq!(ro.text_buf, "helloworldhello!!!");
    }

    #[test]
    fn rebuilt_id_index_walks_nested_elements_and_preserves_first_duplicate() {
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]><r><outer><item code="nested"/></outer><item code="target"/></r>"#))
        .expect("valid XML");
        let root = ro
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let outer = ro
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .expect("outer");
        let nested = ro
            .child_elements(outer)
            .map(|element| element.as_node().handle())
            .next()
            .expect("nested item");
        let sibling = ro
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .expect("sibling item");
        assert_eq!(
            ro.element_by_id("nested")
                .map(|element| element.as_node().handle()),
            Some(nested)
        );
        assert_eq!(
            ro.element_by_id("target")
                .map(|element| element.as_node().handle()),
            Some(sibling)
        );
    }

    #[test]
    fn shrinking_trims_an_encoding_declared_without_a_version() {
        let mut document = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut encoding = String::with_capacity(64);
        encoding.push_str("UTF-8");
        document.declaration = Some(Declaration {
            version: None,
            encoding: Some(encoding),
            standalone: None,
        });
        document.shrink_columns_to_fit();
        let declaration = document.declaration.as_ref().unwrap();
        assert!(declaration.version.is_none());
        let encoding = declaration.encoding.as_ref().unwrap();
        assert_eq!(encoding, "UTF-8");
        assert_eq!(encoding.capacity(), encoding.len());
    }
}
