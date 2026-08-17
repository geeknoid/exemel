//! Build, read, and edit an XML tree with [`Document`].

#[cfg(all(test, feature = "readwrite-dom"))]
use crate::dom::LegacyNavigator;
use crate::dom::NodeSource;
mod construction;
mod namespace_work;
mod nav_replay;
#[cfg(feature = "std")]
mod order_patch;
#[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
mod order_ranks;

mod write_work;

use core::iter::FusedIterator;

use crate::dom::element_name_lookup::ElementNameLookup;
use crate::dom::name_index_cell::{NameIndexCell, NameIndexStatus};
use crate::reader::DriveErrorCause;
use crate::sink::{Sink, SinkAttr, SinkNs};
#[cfg(feature = "std")]
use crate::stream::adapters::IoEventWriter;
use crate::stream::adapters::StringEventReader;
use crate::{Atom, Declaration, ExpandedName, Interner, NodeKind, QName, Result};
use crate::{stream::WriterOptions, writer::PrevalidatedPushWriter, writer::PushWriter};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use compact_str::CompactString;
use core::any::{Any, TypeId};
use core::cmp::Ordering;
use core::fmt;
use core::iter::once;
use core::mem;
#[cfg(any(test, feature = "xpath", feature = "xinclude", not(feature = "std")))]
use core::ops::Range;
#[cfg(feature = "std")]
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering as AtomicOrdering};
#[cfg(feature = "std")]
use std::io::Write;
#[cfg(feature = "std")]
use std::path::Path;
#[cfg(feature = "std")]
use std::sync::{PoisonError, RwLock};

#[cfg(any(test, feature = "xinclude"))]
use crate::dom::Attributes;
#[cfg(all(test, feature = "readwrite-dom"))]
use crate::dom::Descendants;
#[cfg(all(test, feature = "std"))]
use crate::dom::campaign_work::{self, Work};
use crate::dom::doc_tag::DocTag;
use crate::dom::document_limits::{DocumentLimits, capacity_error};
use crate::dom::document_sink::{
    drive_namespaced_raw_events, drive_simple_raw_events_with_capacities,
    is_namespaced_raw_candidate, is_simple_raw_candidate, simple_raw_capacity_hints,
};
use crate::dom::id_attribute::{IdAttribute, IdMatcher};
use crate::dom::namespace_run::NamespaceRun;
use crate::dom::namespace_scope::{NamespaceAxisScope, NamespaceScope};
use crate::dom::node::Node;
use crate::dom::node_data::{DoctypeData, DoctypeId, NodeData, PiData, PiId};
use crate::dom::node_index::NodeIndex;
use crate::dom::text_value::{TextId, TextValue};
use crate::dom::{
    Children, DocumentHandle, ElementHandle, ElementRef, Namespaces, Navigator, NodeAccessError,
    NodeRef, WriterChunks,
};
use core::result;
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::io;
type EditResult<T> = result::Result<T, NodeAccessError>;
use {crate::dom::DocumentSink, crate::dom::NodeHandle, crate::dom::append_sink::AppendSink};

use namespace_work::NamespaceWork;
use nav_replay::emit_nav_node;
#[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
use order_ranks::OrderRanks;
use write_work::WriteWork;

#[cfg(feature = "std")]
const NO_REPAIRED_ID_REVISION: u64 = u64::MAX;
// Defer rebuilding the mutation-invalidated ID index until the eighth lookup: one-off
// post-edit queries scan instead of allocating an index; repeated queries amortize the build.
// This is a heuristic crossover, not a measured universal optimum.
#[cfg(feature = "std")]
const MUTATED_ID_INDEX_THRESHOLD: u8 = 8;

#[cfg(feature = "std")]
#[derive(Debug)]
struct RepairedIdIndexes {
    revision: u64,
    roots: BTreeMap<NodeIndex, BTreeMap<Box<str>, NodeIndex>>,
}

#[cfg(feature = "std")]
enum RepairedIdLookup {
    NotReady,
    Ready(Option<NodeIndex>),
}

/// An XML document that you can read and edit.
///
/// A `Document` holds a whole XML tree in memory. Create one with [`Document::parse`] or another
/// load method. You can also start with an empty document from [`Document::new`].
///
/// Read the tree through [`NodeRef`], [`ElementRef`], and the other reference types. A reference
/// borrows the document, so it must end before you edit the document. Edit the tree with methods
/// such as [`Document::edit_element`] and [`Document::append_element`]. Keep a [`NodeHandle`] or an
/// [`ElementHandle`] to find a node again after an edit.
///
/// If you only read the tree, `ReadOnlyDocument` (feature `readonly-dom`) uses less memory. A
/// `Document` is `Send` and `Sync`, so many threads can read it at the same time.
///
/// # Examples
///
/// Parse a document, keep a handle, and then edit the node:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut doc = Document::parse(StringEventReader::from_str("<catalog><book/></catalog>"))?;
/// let catalog = doc.document_element().ok_or("missing catalog")?;
/// let book = catalog.as_node().child_elements().next().ok_or("missing book")?.handle();
///
/// doc.edit_element(book)?.set_attribute("id", "first")?;
/// assert_eq!(doc.resolve_element(book)?.attribute("id").as_deref(), Some("first"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// Build a document from nothing:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::Document;
/// let mut doc = Document::new()?;
/// doc.append_element("greeting")?.set_text("Hello")?;
/// assert_eq!(doc.to_xml_string()?, "<greeting>Hello</greeting>");
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// # Capacity limits
///
/// A [`NodeHandle`] identifies a node and also the document that holds it. A document can hold at
/// most `u32::MAX` nodes and `u32::MAX` different names. Text offsets and the length of each text
/// value must fit in a `u32`. Construction and edits return [`NodeAccessError::CapacityExceeded`]
/// before the document goes over a limit. Parsing changes this error into a [`crate::Error`].
///
/// Each document gets its identity from one counter that all documents share. The counter has 64
/// bits, or 32 bits on targets without 64-bit atomic operations. Creating or copying a document
/// fails when the counter has no values left.
///
/// These limits protect the storage. They are not good limits for input. For input that you do not
/// trust, set stricter limits on the reader.
///
/// Node positions are private. Use node handles to refer to nodes.
///
/// ```compile_fail,E0599
/// use exemel::dom::{Document, Navigator};
/// fn kind(source: &Document) {
///     source.storage_kind(7);
/// }
/// ```
pub struct Document {
    pub(crate) nodes: Vec<Node>,
    limits: DocumentLimits,
    /// Always-on identity shared by this document's retained handles.
    tag: DocTag,
    #[cfg(all(test, feature = "readwrite-dom"))]
    cloned_from: Option<DocTag>,
    pub(crate) interner: Interner,
    pub(crate) root: NodeHandle,
    pub(crate) declaration: Option<Declaration>,
    pub(super) base_uri: Option<String>,
    pub(super) id_attributes: Vec<IdAttribute>,
    text_values: Vec<TextValue>,
    text_arena: String,
    text_garbage: usize,
    /// Processing-instruction payloads, indexed by [`PiId`].
    pis: Vec<PiData>,
    /// Doctype payloads, indexed by [`DoctypeId`].
    doctypes: Vec<DoctypeData>,
    /// Whether names and character content came from a successful parser run whose checks match
    /// the checked writer's, and no edit has happened since.
    parsed_validated: bool,
    /// Serialized-size hint from one-shot parsing, used only while the parsed tree is untouched.
    serialization_capacity: usize,
    /// Type-erased per-node annotations. The `Send + Sync` bound keeps `Document` itself `Send`
    /// and `Sync`: every other field is owned plain data, so a bare `dyn Any` here would be the
    /// only thing preventing a parsed tree from moving to a worker thread or being shared behind
    /// an `Arc`.
    annotations: BTreeMap<NodeIndex, BTreeMap<TypeId, Box<dyn Any + Send + Sync>>>,
    /// Whether the tree has been structurally mutated since it was built. A freshly parsed
    /// tree is allocated strictly in document order (element, then its namespace, attribute,
    /// and child nodes), so `NodeHandle` order *is* document order and comparisons are O(1). Any
    /// structural mutation (re-parenting, insertion, removal) can break that, after which
    /// document-order comparison uses a lazily built rank index under `std` (or the
    /// ancestor-walk without `std`).
    mutated: bool,
    /// Counts in-place structural edits, so a consumer can memoize a derived artifact against the
    /// tree it was derived from. See [`Self::revision`] for exactly what does and does not bump it.
    revision: u64,
    /// Expires signature coverage results when any part of the document is edited.
    #[cfg(feature = "dsig")]
    edit_epoch: crate::dom::EditEpoch,
    /// Whether `NodeHandle` order still coincides with document order — the invariant that makes
    /// [`Self::document_order`] an O(1) integer comparison. Unlike [`Self::mutated`] (which
    /// any structural edit sets, because it also invalidates the name index and subtree-range
    /// assumptions), this stays true across *order-preserving* mutations: removing a node or
    /// attribute leaves the surviving nodes in the same relative id/document order. It is cleared
    /// only by operations that link a freshly-allocated node (which takes the maximum `NodeHandle`)
    /// somewhere other than document-order-last — mid-tree insertion, attribute addition, or the
    /// synthetic namespace-node materialization — after which comparison uses lazy ranks or,
    /// without `std`, the ancestor-walk. A document built strictly in document order (parse,
    /// [`Self::from_document`]) is intact even though it is `mutated`.
    doc_order_intact: bool,
    /// Local-name and arena-position pairs, built on the first indexed named descendant query.
    /// Pristine trees keep each name's positions ordered. Structural edits clear this cache.
    elem_name_index: NameIndexCell<ElementNameLookup>,
    name_index_status: NameIndexStatus,
    /// Child-axis descendants in preorder for parsed, structurally pristine trees.
    /// The document root, attributes, and namespace nodes are excluded.
    child_order: Option<Vec<NodeIndex>>,
    /// Attribute counts parallel to `child_order`, keeping whole-tree navigation in compact
    /// sequential memory rather than loading one full arena row per child-axis node.
    child_attribute_counts: Option<Vec<u32>>,
    /// An index of elements by the value of their ID-typed attributes: `(value, element)` pairs
    /// sorted by value and then by document order, so equal values list their first bearer first.
    /// Keys are the attributes' own text values, which keeps the whole index in one allocation.
    /// Arena-wide rather than per-tree, so a lookup scoped to one root filters the (almost
    /// always single-entry) run of equal values by [`Document::root_of`]. Built once at parse time,
    /// with the navigation indexes: `None` when never built, and
    /// ignored once `mutated`, in which case the lookup falls back to an allocation-free
    /// early-exit scan.
    id_index: Option<Vec<(TextId, NodeIndex)>>,
    #[cfg(feature = "std")]
    mutated_id_queries: AtomicU8,
    #[cfg(feature = "std")]
    repaired_id_revision: AtomicU64,
    #[cfg(feature = "std")]
    repaired_id_indexes: RwLock<Option<RepairedIdIndexes>>,
    /// Built only after document order stops matching arena order. Detached allocations do not
    /// bump `revision`, so the arena length also participates in cache validation. Moves and
    /// namespace materialization rank their nodes in place rather than dropping the ranks.
    #[cfg(feature = "std")]
    order_ranks: RwLock<Option<OrderRanks>>,
    /// Synthetic per-element in-scope namespace nodes for the `XPath` `namespace` axis, keyed by
    /// element. Populated on demand by [`Document::materialize_namespace_nodes`]. Unlike the
    /// declared-only `first_ns` chain (used by serialization/c14n), these carry every in-scope
    /// binding — inherited plus the implicit `xml` — each parented to *this* element, matching `XPath`
    /// namespace-node semantics. Empty by default so unmaterialized documents are unaffected.
    scope_ns: BTreeMap<NodeIndex, NamespaceRun>,
    /// The runs an edit detached from `scope_ns`, which the next materialization reattaches to
    /// elements whose in-scope bindings have not changed instead of allocating new nodes.
    retired_ns: BTreeMap<NodeIndex, NamespaceRun>,
    /// Unparsed (`NDATA`) general entities declared in the document's DTD as `name -> system-id`,
    /// used to validate `xs:ENTITY`/`xs:ENTITIES` values and to implement XSLT's
    /// `unparsed-entity-uri()` (§12.4). Absorbed from the reader at parse time.
    unparsed_entities: BTreeMap<Box<str>, Box<str>>,
    pub(super) entity_origins: super::entity_origins::EntityOrigins,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "derived index, cache, and synchronization state is intentionally omitted"
)]
impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Document");
        debug.field("nodes", &self.nodes);
        debug.field("limits", &self.limits);
        debug.field("interner", &self.interner);
        debug.field("root", &self.root);
        debug.field("declaration", &self.declaration);
        debug.field("id_attributes", &self.id_attributes);
        debug.field("text_values", &self.text_values.len());
        debug.field("text_arena_bytes", &self.text_arena.len());
        debug.field("text_garbage_bytes", &self.text_garbage);
        debug.field("processing_instructions", &self.pis);
        debug.field("doctypes", &self.doctypes);
        debug.field("parsed_validated", &self.parsed_validated);
        debug.field("serialization_capacity", &self.serialization_capacity);
        debug.field("annotation_nodes", &self.annotations.len());
        debug.field("mutated", &self.mutated);
        debug.field("revision", &self.revision);
        debug.field("doc_order_intact", &self.doc_order_intact);
        debug.field("tag", &self.tag);
        debug.field(
            "child_order_nodes",
            &self.child_order.as_ref().map(Vec::len),
        );
        debug.field(
            "child_attribute_counts",
            &self.child_attribute_counts.as_ref().map(Vec::len),
        );
        debug.field("scope_ns_elems", &self.scope_ns.len());
        debug.field("unparsed_entities", &self.unparsed_entities);
        debug.field(
            "element_names_indexed",
            &self.elem_name_index.get().map(|index| index.nodes.len()),
        );
        debug.field("ids_indexed", &self.id_index.as_ref().map(Vec::len));
        debug.finish()
    }
}

/// Estimate the arena node count of a document from its source byte length, to pre-size the arena
/// for a one-shot string/byte parse.
///
/// A node costs far more than a source byte (a `Node` is 56 B on a 64-bit target), so
/// over-estimating is expensive: reserving a fixed fraction of the input length regardless of
/// actual node count can cost an order of magnitude more arena than the document needs. Real
/// markup averages well over 32 bytes per node, and the reservation is only an
/// optimization (the arena still grows geometrically), so under-estimating is cheap and the hint is
/// additionally capped.
// #[gamma::skip(expr.increment, iter.min_to_max, tag="equivalent", reason="This private return value only preallocates an empty growable node arena. The bounded division and constant increments cannot overflow for an actual source str length.")]
fn node_count_hint(byte_len: usize) -> usize {
    /// Assumed average source bytes per arena node.
    const BYTES_PER_NODE: usize = 32;
    /// Upper bound on the pre-reservation (~4.5 MB of arena on a 64-bit target). Past this the
    /// arena's geometric growth costs only a handful of reallocations, which is far cheaper than
    /// reserving hundreds of megabytes a document may never use.
    const MAX_HINT: usize = 64 * 1024;
    (byte_len / BYTES_PER_NODE).min(
        // #[gamma::skip(expr.decrement, tag="equivalent", reason="Reducing the nonzero reservation ceiling by one changes no nodes, admission limits, or traversal results.")]
        MAX_HINT,
    )
}

fn markup_sample_stride(count: usize, blocks: usize, block: usize) -> Option<usize> {
    let sampled = blocks.checked_mul(block).filter(|&sampled| sampled != 0)?;
    (count > sampled).then_some(count / blocks)
}

fn namespaced_capacity_hints(byte_len: usize) -> (usize, usize, usize) {
    (
        // #[gamma::skip(iter.min_to_max, arith.div_to_rem, tag="equivalent", reason="Preserved reservation-only policy exclusions from parse_str_with_limits; growable collections retain identical document data.")]
        (byte_len /
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag="equivalent", reason="Preserved parse_str reservation-density exclusions; these bounded nearby hints do not change document data.")]
            14)
        .min(
            // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="Preserved parse_str node-reservation ceiling exclusions; subsequent admissions and growth are unchanged.")]
            128 * 1024,
        ),
        // #[gamma::skip(arith.div_to_rem, tag="equivalent", reason="Preserved parse_str atom-reservation hint exclusion.")]
        byte_len /
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag="equivalent", reason="Preserved parse_str atom-density exclusions; the interner grows as required.")]
            64,
        // #[gamma::skip(arith.div_to_rem, tag="equivalent", reason="Preserved parse_str name-byte reservation hint exclusion.")]
        byte_len /
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag="equivalent", reason="Preserved parse_str name-byte density exclusions; the interner grows as required.")]
            4,
    )
}

fn streamed_reservation(requested: usize, held: usize, floor: usize) -> usize {
    (
        // #[gamma::skip(iter.max_to_min, tag="equivalent", reason="Preserved grow_streamed reservation-only exclusion; the arena still grows before each admitted insertion.")]
        requested.max(held)
    )
    .max(
        // #[gamma::skip(expr.increment, tag="equivalent", reason="Preserved grow_streamed bounded spare-capacity floor exclusion.")]
        floor,
    )
}

/// The arena slot of the implicit `xml` namespace node, allocated by [`Document::new`] right after
/// the document node.
const IMPLICIT_XML_NS: u32 = 1;

// Generated conflict prefixes used only when a hand-built tree gives the same element an explicit
// binding and an expanded name that contradicts it. Sixty-four entries keeps the common serializer
// path allocation-free while covering any realistic single start tag; if all candidates are already
// in scope, serialization falls back to the original prefix rather than allocating.
#[cfg(all(test, feature = "readwrite-dom"))]
use super::namespace_repair::GENERATED_NS_PREFIXES;

impl Document {
    /// Creates an empty document that holds only the document node.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// let mut doc = Document::new()?;
    /// assert!(doc.document_element().is_none());
    /// doc.append_element("root")?;
    /// assert_eq!(doc.to_xml_string()?, "<root></root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if no document identity is left.
    pub fn new() -> EditResult<Self> {
        Self::new_inner()
    }

    #[cfg(all(test, feature = "std", feature = "dsig"))]
    pub(crate) fn campaign_rotated_root(&self) -> impl Navigator + '_ {
        super::campaign_source::RotatedRoot(self)
    }

    fn new_inner() -> EditResult<Self> {
        // `XPath` 1.0 §5.4: every element has a namespace node binding the `xml` prefix, in scope
        // without ever being declared. It is represented once per document by a namespace node
        // parked on the *document* node rather than once per element (which would cost a node per
        // element and, worse, put `xmlns:xml` in the declared chain that serialization and
        // canonicalization emit from). The in-scope walks pick it up from the root; nothing that
        // walks elements ever sees it.
        let tag = DocTag::mint()?;
        let mut root = Node::new(NodeData::Document);
        root.first_ns = Some(NodeIndex::new(IMPLICIT_XML_NS));
        let mut xml_ns = Node::new(NodeData::Namespace {
            prefix: Some(Atom::XML),
            uri: Atom::XML_NS_URI,
        });
        xml_ns.parent = Some(NodeIndex::new(
            // #[gamma::skip(literal.int_increment, tag="timeout", reason="Dec10 0ef7be27b1f0 makes the implicit namespace its own parent.")]
            0,
        ));
        let nodes = vec![root, xml_ns];
        Ok(Self {
            nodes,
            limits: DocumentLimits::MAX,
            tag,
            #[cfg(all(test, feature = "readwrite-dom"))]
            cloned_from: None,
            interner: Interner::new(),
            root: NodeHandle::new(0, tag),
            declaration: None,
            base_uri: None,
            id_attributes: Vec::new(),
            text_values: Vec::new(),
            text_arena: String::new(),
            text_garbage: 0,
            pis: Vec::new(),
            doctypes: Vec::new(),
            parsed_validated: false,
            serialization_capacity: 0,
            annotations: BTreeMap::new(),
            mutated: false,
            revision: 0,
            #[cfg(feature = "dsig")]
            edit_epoch: crate::dom::EditEpoch::new(),
            doc_order_intact: true,
            elem_name_index: NameIndexCell::new(),
            name_index_status: NameIndexStatus::Disabled,
            child_order: None,
            child_attribute_counts: None,
            id_index: None,
            #[cfg(feature = "std")]
            mutated_id_queries: AtomicU8::new(0),
            #[cfg(feature = "std")]
            repaired_id_revision: AtomicU64::new(NO_REPAIRED_ID_REVISION),
            #[cfg(feature = "std")]
            repaired_id_indexes: RwLock::new(None),
            #[cfg(feature = "std")]
            order_ranks: RwLock::new(None),
            scope_ns: BTreeMap::new(),
            retired_ns: BTreeMap::new(),
            unparsed_entities: BTreeMap::new(),
            entity_origins: super::entity_origins::EntityOrigins::default(),
        })
    }

    pub(super) fn reserve_parse_capacity(
        &mut self,
        nodes: usize,
        text_values: usize,
        text_bytes: usize,
    ) {
        self.nodes.reserve(nodes.saturating_sub(self.nodes.len()));
        self.text_values.reserve(text_values);
        self.text_arena.reserve(text_bytes);
    }

    /// Returns a counter that changes when the structure or the node names of the tree change.
    ///
    /// Use the counter to find out if a cached result, such as an index or a count, still matches
    /// the tree. Store the counter with the cached result. If the counter changes, calculate the
    /// result again.
    ///
    /// The counter changes when an edit moves, adds, removes, or renames a node in an existing
    /// tree. A rename counts because results indexed by name depend on it. Linking a detached node
    /// into a tree, for example with `append_child`, also changes the counter.
    ///
    /// These operations do not change the counter:
    ///
    /// - Creating a detached node, for example with [`Self::create_element`].
    /// - Adding a separate tree with [`Self::append_document`].
    /// - Replacing an attribute value or other text content.
    ///
    /// So do not use the counter for cached results that depend on values. The counter applies to
    /// all trees that the document holds. A structural edit in one tree makes the cached results of
    /// all trees out of date. If the counter overflows, it starts again from zero and does not
    /// panic. A counter value can repeat only after 2^64 edits.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list size="1"><item/></list>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let list = doc.document_element().ok_or("missing list")?.handle();
    /// let before = doc.revision();
    ///
    /// doc.edit_element(list)?.set_attribute("size", "2")?;
    /// assert_eq!(doc.revision(), before);
    ///
    /// doc.edit_element(list)?.append_element("item")?;
    /// assert_ne!(doc.revision(), before);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Expire signature coverage recorded before this edit and stop trusting the parser's checks
    /// for serialization. Every editor and structural change calls this, so value edits through
    /// an editor are covered too.
    #[inline]
    pub(crate) fn note_edit(&mut self) {
        self.parsed_validated = false;
        #[cfg(feature = "dsig")]
        self.edit_epoch.advance();
    }

    #[cfg(feature = "dsig")]
    pub(super) fn edit_observer(&self) -> crate::dom::EditObserver {
        self.edit_epoch.observe()
    }

    /// Record an in-place structural edit: the sticky `mutated` flag for the document-order and
    /// index fast paths, and the [`Self::revision`] counter for external memoization.
    ///
    /// Inlined and wrapping: this sits on every mutation the DOM performs, including the
    /// per-node/per-attribute appends an XSLT result tree is built from, where the difference
    /// between a bare `add` and a checked one is measurable across a whole transform.
    #[inline]
    fn mark_mutated(&mut self) {
        self.clear_namespace_nodes();
        self.mutated = true;
        self.elem_name_index.take();
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "mark_mutated sets a sticky mutated=true and removes the populated name cache")]
        self.name_index_status = NameIndexStatus::Disabled;
        self.child_order = None;
        self.child_attribute_counts = None;
        self.revision = self.revision.wrapping_add(1);
        self.note_edit();
        #[cfg(feature = "std")]
        let _ = self
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.reset_repaired_id_indexes();
    }

    fn clear_namespace_nodes(&mut self) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With empty scope_ns, the cleanup loop has no members and appending that empty BTreeMap cannot change retired_ns")]
        self.scope_ns.is_empty() {
            return;
        }
        #[cfg(feature = "std")]
        let mut ranks = self
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut();
        for nodes in self.scope_ns.values() {
            for node in nodes.positions() {
                self.nodes[node].parent = None;
                #[cfg(feature = "std")]
                if let Some(ranks) = ranks.as_mut() {
                    ranks.unrank(node);
                }
            }
        }
        self.retired_ns.append(&mut self.scope_ns);
    }

    /// Frees memory that the nodes and the text do not use. Handles stay valid.
    ///
    /// Edits can leave unused memory in the document. Call this method before you keep a document
    /// for a long time. Detached nodes stay available through their handles, because this method
    /// does not delete them. Later inserts can allocate memory again. This method does not shrink
    /// the table of names.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<list><a/><b/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?.handle();
    /// doc.edit_element(list)?.set_text("empty")?;
    /// doc.shrink_to_fit();
    /// assert_eq!(doc.to_xml_string()?, "<list>empty</list>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    pub fn shrink_to_fit(&mut self) {
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::DocumentShrink);
        self.compact_text_arena(true);
        self.nodes.shrink_to_fit();
        self.id_attributes.shrink_to_fit();
        self.text_values.shrink_to_fit();
        self.text_arena.shrink_to_fit();
        if let Some(index) = self.elem_name_index.get_mut() {
            index.shrink_to_fit();
        }
        if let Some(index) = self.id_index.as_mut() {
            index.shrink_to_fit();
        }
        if let Some(order) = self.child_order.as_mut() {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This changes only unused capacity of the private child-order cache, not its entries or any admission budget.")]
            order.shrink_to_fit();
        }
        if let Some(counts) = self.child_attribute_counts.as_mut() {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This changes only unused capacity of the private child-attribute-count cache, not its entries or any admission budget.")]
            counts.shrink_to_fit();
        }
    }

    /// A simple-path capacity estimate avoids geometric growth on adversarial documents, but it
    /// can overestimate very sparse inputs by orders of magnitude. Keep its no-reallocation fast
    /// path unless a single retained arena wastes enough memory to matter to a long-lived document.
    fn has_material_parse_arena_slack(&self) -> bool {
        // Release spare arena capacity only when one arena wastes at least 32 KiB; smaller slack
        // is not worth a reallocation.
        const MATERIAL_SLACK_BYTES: usize = 32 * 1024;

        fn vec_has_material_slack<T>(value: &Vec<T>, threshold: usize) -> bool {
            value
                .capacity()
                .saturating_sub(value.len())
                .saturating_mul(size_of::<T>())
                >= threshold
        }

        fn string_has_material_slack(value: &String, threshold: usize) -> bool {
            value.capacity().saturating_sub(value.len()) >= threshold
        }

        vec_has_material_slack(
            &self.nodes,
            // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "Node occupies 56 bytes (layout pinned by node tests), so attainable slack jumps from 32760 to 32816; all three thresholds 32767/32768/32769 classify identically.")]
            MATERIAL_SLACK_BYTES,
        ) || vec_has_material_slack(
            &self.id_attributes,
            // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "IdAttribute's two-u32 variants plus discriminant occupy 12 bytes on supported targets; attainable slack crosses from 32760 to 32772, never 32767/32768/32769.")]
            MATERIAL_SLACK_BYTES,
        ) || vec_has_material_slack(
            &self.text_values,
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "TextValue occupies eight bytes, so slack below 32768 is at most 32760; lowering the threshold to 32767 changes no classification.")]
            MATERIAL_SLACK_BYTES,
        ) || string_has_material_slack(&self.text_arena, MATERIAL_SLACK_BYTES)
            || self.elem_name_index.get().is_some_and(|index| {
                vec_has_material_slack(
                    &index.nodes,
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "NodeIndex occupies four bytes, so this vector's attainable slack is a multiple of four; thresholds 32767 and 32768 classify every attainable slack identically.")]
                    MATERIAL_SLACK_BYTES,
                )
            })
            || self.child_order.as_ref().is_some_and(|index| {
                vec_has_material_slack(
                    index,
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "child_order stores four-byte NodeIndex values, so no attainable byte slack equals 32767; lowering 32768 by one changes no classification.")]
                    MATERIAL_SLACK_BYTES,
                )
            })
            || self.child_attribute_counts.as_ref().is_some_and(|index| {
                vec_has_material_slack(
                    index,
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "child_attribute_counts stores four-byte u32 values, so no attainable byte slack equals 32767; lowering 32768 by one changes no classification.")]
                    MATERIAL_SLACK_BYTES,
                )
            })
    }

    pub(crate) fn check_node_capacity(&self, additional: usize) -> EditResult<()> {
        self.nodes
            .len()
            .checked_add(additional)
            .filter(|&count| count <= self.limits.nodes)
            .ok_or_else(|| capacity_error("node arena"))?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn limit_campaign_nodes(&mut self, limit: usize) {
        self.limits.nodes = limit;
    }

    #[cfg(test)]
    pub(super) fn limit_campaign_text_length(&mut self, limit: usize) {
        self.limits.text_length = limit;
    }

    fn check_text_capacity(&self, additional_bytes: usize) -> EditResult<()> {
        self.live_text_bytes()
            .checked_add(additional_bytes)
            .filter(|&bytes| bytes <= self.limits.text_bytes)
            .ok_or_else(|| capacity_error("text arena"))?;
        Ok(())
    }

    pub(super) fn check_name_capacity<'a>(
        &self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> EditResult<()> {
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::NameAdmission);
        self.interner
            .check_capacity(names)
            .map_err(|_capacity| capacity_error("name interner"))
    }

    pub(super) fn check_text_batch<'a>(
        &self,
        texts: impl IntoIterator<Item = &'a str>,
    ) -> EditResult<()> {
        let mut offset = self.live_text_bytes();
        let mut values = self.text_values.len();
        for text in texts {
            if offset > self.limits.text_offset || text.len() > self.limits.text_length {
                return Err(capacity_error("text arena"));
            }
            offset = offset
                .checked_add(text.len())
                .filter(|&bytes| bytes <= self.limits.text_bytes)
                .ok_or_else(|| capacity_error("text arena"))?;
            values = values
                .checked_add(1)
                .filter(|&count| count <= self.limits.text_values)
                .ok_or_else(|| capacity_error("text values"))?;
        }
        Ok(())
    }

    fn live_text_bytes(&self) -> usize {
        self.text_arena.len() - self.text_garbage
    }

    /// Make room for `nodes` more nodes during a streamed append, which cannot know its final
    /// size. See [`Self::grow_streamed`] for how `floor` sizes the growth.
    #[inline]
    pub(super) fn reserve_streamed(&mut self, nodes: usize, floor: usize) {
        if self.nodes.capacity() - self.nodes.len() < nodes {
            self.grow_streamed(
                // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Callers admit a positive tag/leaf node count first; changing the growable Vec reservation does not change allocated rows.")]
                nodes,
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The only caller floors are the bounded zero or streamed-growth constant; this changes only spare capacity.")]
                floor,
            );
        }
    }

    /// Grow the node storage by at least `nodes`, its current length, and `floor`, so that
    /// appending a fragment into a small document reallocates once instead of once per doubling.
    /// Text storage keeps its own growth: resizing it here as well would interleave the two
    /// allocations and stop the allocator from extending the node arena in place.
    #[cold]
    #[inline(never)]
    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec12 6d77d26c3010/f8d65c59e157: grow_streamed only reserves a growable node Vec after admission. Raising either finite reservation input by one changes no node budget, stored rows, text, handles or errors from logical limits.")]
    fn grow_streamed(&mut self, nodes: usize, floor: usize) {
        #[cfg(all(test, feature = "std"))]
        super::campaign_work::record(super::campaign_work::Work::StreamedNodeGrowth);
        self.nodes
            .reserve(streamed_reservation(nodes, self.nodes.len(), floor));
    }

    #[inline]
    pub(super) fn store_text(&mut self, text: &str) -> EditResult<TextId> {
        self.check_text_batch([text])?;
        Ok(self.store_checked_text(text))
    }

    /// Store `text` that an earlier [`check_text_batch`](Self::check_text_batch) admitted, with
    /// no text stored since that check other than earlier members of the same batch.
    #[inline]
    pub(super) fn store_checked_text(&mut self, text: &str) -> TextId {
        if self.text_arena.len() > self.limits.text_offset
            || self.text_arena.len().saturating_add(text.len()) > self.limits.text_bytes
        {
            self.compact_text_arena(true);
        }
        let start = self.text_arena.len();
        let value = TextValue::new(start, text.len());
        self.text_arena.push_str(text);
        let id = TextId::new(self.text_values.len());
        self.text_values.push(value);
        id
    }

    fn pi_data(&self, id: PiId) -> &PiData {
        &self.pis[id.index()]
    }

    fn doctype_data(&self, id: DoctypeId) -> &DoctypeData {
        &self.doctypes[id.index()]
    }

    fn store_pi(&mut self, pi: PiData) -> PiId {
        let id = PiId::new(self.pis.len());
        self.pis.push(pi);
        id
    }

    fn store_doctype(&mut self, doctype: DoctypeData) -> DoctypeId {
        let id = DoctypeId::new(self.doctypes.len());
        self.doctypes.push(doctype);
        id
    }

    /// Allocate a detached doctype node.
    pub(super) fn alloc_doctype(&mut self, doctype: DoctypeData) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let id = self.store_doctype(doctype);
        self.alloc(NodeData::Doctype(id))
    }

    pub(crate) fn text_value(&self, id: TextId) -> &str {
        let value = self.text_values[id.index()];
        let start = value.start as usize;
        &self.text_arena[start..start + value.len as usize]
    }

    fn replace_text(&mut self, id: TextId, text: &str) -> EditResult<()> {
        if text.len() > self.limits.text_length {
            return Err(capacity_error("text arena"));
        }
        let old_len = self.text_values[id.index()].len as usize;
        self.live_text_bytes()
            .checked_sub(old_len)
            .and_then(|live| live.checked_add(text.len()))
            .filter(|&bytes| bytes <= self.limits.text_bytes)
            .ok_or_else(|| capacity_error("text arena"))?;
        if self.text_arena.len() > self.limits.text_offset
            || self.text_arena.len().saturating_add(text.len()) > self.limits.text_bytes
        {
            return self.rebuild_text_arena(Some((id, text)));
        }
        let replacement = TextValue::new(self.text_arena.len(), text.len());
        self.text_arena.push_str(text);
        self.text_garbage = self
            .text_garbage
            .saturating_add(self.text_values[id.index()].len as usize);
        self.text_values[id.index()] = replacement;
        self.compact_text_arena(false);
        Ok(())
    }

    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    fn append_text(&mut self, id: TextId, text: &str) -> EditResult<()> {
        self.check_text_capacity(text.len())?;
        let current = self.text_values[id.index()];
        let start = current.start as usize;
        let len = current.len as usize;
        if len
            .checked_add(text.len())
            .is_none_or(|len| len > self.limits.text_length)
        {
            return Err(capacity_error("text arena"));
        }
        if {
            start + len == self.text_arena.len() && {
                // #[gamma::skip(relational.le_to_ge, tag = "timeout", reason = "Reversing the available-byte check forces repeated full text-run copies on normal appends.")]
                self.text_arena.len().saturating_add(text.len()) <= self.limits.text_bytes
            }
        } {
            self.text_arena.push_str(text);
            self.text_values[id.index()].len =
                u32::try_from(len + text.len()).expect("text value overflow");
            return Ok(());
        }
        let mut replacement = String::with_capacity(len + text.len());
        #[cfg(all(test, feature = "std"))]
        latest_campaign_tests::record_text_scratch_capacity(replacement.capacity());
        replacement.push_str(&self.text_arena[start..start + len]);
        replacement.push_str(text);
        self.replace_text(id, &replacement)
    }

    fn compact_text_arena(&mut self, force: bool) {
        // Compact only after 64 KiB of superseded text (DESIGN.md documents it), so small edits do not
        // trigger repeated copies of the arena.
        const MIN_GARBAGE: usize = 64 * 1024;
        if self.text_garbage == 0
            || (!force
                && (self.text_garbage < MIN_GARBAGE
                    || self.text_garbage.saturating_mul(2) < self.text_arena.len()))
        {
            return;
        }
        self.rebuild_text_arena(None)
            .expect("existing text values remain representable when compacted");
    }

    fn rebuild_text_arena(&mut self, replacement: Option<(TextId, &str)>) -> EditResult<()> {
        let length = |index: usize, value: &TextValue| {
            replacement
                .filter(|(id, _)| id.index() == index)
                .map_or(value.len as usize, |(_, text)| text.len())
        };
        let live = replacement.map_or_else(
            || self.live_text_bytes(),
            |(id, text)| {
                self.live_text_bytes() - self.text_values[id.index()].len as usize + text.len()
            },
        );
        let last = self.text_values.len().checked_sub(1);
        let last = if last.is_some_and(|index| {
            live - length(index, &self.text_values[index]) > self.limits.text_offset
        }) {
            self.text_values
                .iter()
                .enumerate()
                .max_by_key(|&(index, value)| length(index, value))
                .map(|(index, _)| index)
        } else {
            last
        };
        if live > self.limits.text_bytes
            || last.is_some_and(|index| {
                live - length(index, &self.text_values[index]) > self.limits.text_offset
            })
        {
            return Err(capacity_error("text arena"));
        }
        let mut compacted = String::with_capacity(live);
        let indices = (0..self.text_values.len())
            .filter(|index| Some(*index) != last)
            .chain(last);
        for index in indices {
            let value = &mut self.text_values[index];
            let start = value.start as usize;
            let text = replacement.filter(|(id, _)| id.index() == index).map_or(
                &self.text_arena[start..start + value.len as usize],
                |(_, text)| text,
            );
            let updated = TextValue::new(compacted.len(), text.len());
            compacted.push_str(text);
            *value = updated;
        }
        self.text_arena = compacted;
        self.text_garbage = 0;
        Ok(())
    }

    /// Parse a UTF-8 XML string into a document.
    ///
    /// # Errors
    /// Returns a parse [`crate::Error`] on malformed input.
    pub(crate) fn parse_str_internal(input: impl AsRef<str>) -> Result<Self> {
        Self::parse_str_with_limits(input.as_ref(), DocumentLimits::MAX)
    }

    fn parse_str_with_limits(input: &str, limits: DocumentLimits) -> Result<Self> {
        if is_simple_raw_candidate(input) {
            #[cfg(all(test, feature = "std"))]
            campaign_work::record(Work::DocumentSimpleFastPath);
            let hints = simple_raw_capacity_hints(input);
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "DocumentSink::with_simple_capacity_hints only mints a u64 DocumentIdentity which cannot exhaust.")]
            let mut builder = DocumentSink::with_simple_capacity_hints(hints)?;
            builder.doc.limits = limits;
            if let Some(result) =
                drive_simple_raw_events_with_capacities(input, &mut builder, hints.max_depth)
            {
                match result {
                    Ok(()) => {
                        let mut doc = builder.into_document();
                        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="This is only the first serialization Vec reservation; the writer grows and produces identical XML without the source-length hint.")]
                        doc.serialization_capacity = input.len();
                        doc.finalize_parse_with_conditional_shrink();
                        return Ok(doc);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        } else if is_namespaced_raw_candidate(input) {
            let (nodes, atoms, name_bytes) =
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "Dec12 5c54b13e6e98/c2f607d1df00: these three values only initialize growable node/name reservations. Replacing the hint tuple with zeros preserves every actual event admission and the produced tree.")]
            namespaced_capacity_hints(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only initial growable node/name reservations change. Admissions use actual event counts and names, not these hints; a str allocation is bounded by isize::MAX, so adding one cannot overflow usize.")]
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec12 534871c8f079: this branch requires a colon in input, so its byte length is positive. Subtracting one only changes bounded initial reservations; all event admissions use actual data.")]
                input.len(),
            );
            let mut builder = DocumentSink::with_capacity(nodes)?;
            // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="The default interner starts with the same predefined atoms and grows before interning each name; only initial reservations change.")]
            builder.doc.interner = Interner::with_capacity(atoms, name_bytes);
            builder.doc.limits = limits;
            if let Some(result) = drive_namespaced_raw_events(input, &mut builder) {
                match result {
                    Ok(()) => {
                        let mut doc = builder.into_document();
                        // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="Only the writer initial reservation loses its source-length hint; XML bytes and validation are unchanged.")]
                        doc.serialization_capacity = input.len();
                        doc.finalize_parse_with_conditional_shrink();
                        return Ok(doc);
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Self::parse_in_memory_reader(StringEventReader::from_str(input), input.len(), limits)
    }

    fn parse_in_memory_reader(
        mut reader: StringEventReader<'_>,
        input_len: usize,
        limits: DocumentLimits,
    ) -> Result<Self> {
        let mut builder = DocumentSink::with_capacity(node_count_hint(input_len))?;
        #[cfg(all(test, feature = "std"))]
        campaign_work::record_amount(
            Work::DocumentReaderReservation,
            builder.doc.nodes.capacity(),
        );
        builder.doc.limits = limits;
        match reader.drive_raw_events(|event, _| builder.parsed_event(event)) {
            Ok(()) => {
                let parser_checked = reader.emits_writer_safe_events();
                let declared_ids: Vec<_> = reader
                    .raw_declared_id_attributes()
                    .map(|declaration| IdAttribute::Scoped {
                        element: declaration.element_qname(),
                        attribute: declaration.attribute_qname(),
                    })
                    .collect();
                let mut unparsed_entities = BTreeMap::new();
                reader.for_each_unparsed_entity(&mut |name, system_id| {
                    unparsed_entities.insert(Box::from(name), Box::from(system_id));
                });
                let interner = reader.into_interner();
                let mut doc = builder.doc;
                doc.interner = interner;
                doc.declare_ids(declared_ids);
                doc.unparsed_entities = unparsed_entities;
                // #[gamma::skip(stmt.delete_assign, tag="equivalent", reason="The writer falls back to its size estimate and still grows as needed; this assignment only stores an allocation hint.")]
                doc.serialization_capacity = input_len;
                doc.finalize_parse(parser_checked);
                Ok(doc)
            }
            Err(error) => match error.into_cause() {
                DriveErrorCause::Parse(error) => Err(*error),
                DriveErrorCause::Sink(error) => Err(error.into()),
            },
        }
    }

    /// The name table used by this document's qualified and expanded names.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        &self.interner
    }

    /// Returns the handle of the document node.
    ///
    /// The document node is the parent of the top element. It is not the top element itself. Use
    /// [`Self::document_element_handle`] for the top element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let document_node = doc.resolve_document(doc.root_handle())?;
    /// assert_eq!(document_node, doc.root());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn root_handle(&self) -> DocumentHandle {
        DocumentHandle::new(self.root)
    }

    /// Returns the URI of the source of this document, or `None` if the URI is not known.
    ///
    /// A document that you load from a file has the absolute `file:` URI of the file. For other
    /// input, set the URI with `DocumentLoadOptions::with_base_uri`. `xml:base` attributes in the
    /// document do not change this value.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// assert_eq!(doc.base_uri(), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    /// Returns the XML declaration of the document, or `None` if the document has no declaration.
    ///
    /// The XML declaration is the `<?xml ...?>` line at the start of a document.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<?xml version="1.0" encoding="UTF-8"?><root/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let declaration = doc.declaration().ok_or("missing declaration")?;
    /// assert_eq!(declaration.version.as_deref(), Some("1.0"));
    /// assert_eq!(declaration.encoding.as_deref(), Some("UTF-8"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn declaration(&self) -> Option<&Declaration> {
        self.declaration.as_ref()
    }

    /// Returns the handle of the top element, or `None` if the document has no element.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<root/>"))?;
    /// let root = doc.document_element_handle().ok_or("missing root")?;
    /// doc.edit_element(root)?.set_text("hello")?;
    /// assert_eq!(doc.to_xml_string()?, "<root>hello</root>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn document_element_handle(&self) -> Option<ElementHandle> {
        self.cursor_children(self.root)
            .find(|&c| self.kind(c) == NodeKind::Element)
            .map(ElementHandle::new)
    }

    // ---- node accessors --------------------------------------------------

    #[inline]
    pub(crate) fn node(&self, id: NodeHandle) -> &Node {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The immediately following call repeats exactly the same provenance validation.")]
        self.check_provenance(id);
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The immediately preceding call already performed exactly the same provenance validation.")]
        self.check_provenance(id);
        &self.nodes[id.index()]
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn node_mut(&mut self, id: NodeHandle) -> &mut Node {
        self.check_provenance(id);
        self.check_provenance(id);
        &mut self.nodes[id.index()]
    }

    /// Mint a handle for arena index `index`, stamped with this document's tag.
    pub(crate) fn node_handle(&self, index: u32) -> NodeHandle {
        NodeHandle::new(index, self.tag)
    }

    pub(super) fn handle_from_index(&self, index: NodeIndex) -> NodeHandle {
        self.node_handle(index.get())
    }

    pub(crate) fn contains_handle(&self, id: NodeHandle) -> bool {
        id.belongs_to(self.tag) && id.index() < self.nodes.len()
    }

    /// Reject a handle minted by a different document.
    ///
    #[inline]
    pub(super) fn check_provenance(&self, id: NodeHandle) {
        assert!(
            self.contains_handle(id),
            "NodeHandle {} came from a different Document; handles are only valid within the document \
             that minted them",
            id.index()
        );
    }

    /// The kind of a node.
    #[must_use]
    #[inline]
    pub(crate) fn kind(&self, id: NodeHandle) -> NodeKind {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following node(id) call performs the same provenance check unconditionally.")]
        self.check_provenance(id);
        self.node(id).data.kind()
    }

    /// The expanded name of an element or attribute node.
    #[must_use]
    #[inline]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn expanded_name(&self, id: NodeHandle) -> Option<ExpandedName> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The unconditional self.node(id) call below repeats provenance validation before reading the node.")]
        self.check_provenance(id);
        match &self.node(id).data {
            NodeData::Element { expanded, .. } | NodeData::Attribute { expanded, .. } => {
                Some(*expanded)
            }
            _ => None,
        }
    }

    /// Materialize the pristine tree's named-descendant cache.
    #[cfg(feature = "xinclude")]
    #[cfg_attr(
        feature = "std",
        expect(
            clippy::needless_pass_by_ref_mut,
            reason = "the no_std name-index cell requires exclusive replacement"
        )
    )]
    pub(super) fn build_element_name_index(&mut self) {
        #[cfg(feature = "std")]
        let _ = self.element_name_rows();
        #[cfg(not(feature = "std"))]
        {
            let rows = self.build_element_name_rows();
            self.elem_name_index.replace(rows);
        }
    }

    #[cfg(any(test, feature = "xpath", all(feature = "xinclude", feature = "std")))]
    fn element_name_rows(&self) -> &ElementNameLookup {
        #[cfg(feature = "std")]
        {
            self.elem_name_index
                .get_or_init(|| self.build_element_name_rows())
        }
        #[cfg(not(feature = "std"))]
        {
            self.elem_name_index
                .get()
                .expect("eligible name index is populated")
        }
    }

    #[cfg(any(test, feature = "xpath", feature = "xinclude", not(feature = "std")))]
    fn build_element_name_rows(&self) -> ElementNameLookup {
        let capacity = self.child_order.as_ref().map_or(self.nodes.len(), Vec::len);
        let mut index = Vec::with_capacity(capacity);
        let mut append = |position: NodeIndex| {
            if let NodeData::Element { expanded, .. } = &self.nodes[position.get() as usize].data {
                index.push((expanded.local, position));
            }
        };
        if let Some(order) = &self.child_order {
            for &position in order {
                append(position);
            }
        } else {
            for position in
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The omitted first fallback scan position is native Document row 0, permanently NodeData::Document")]
                0..self.nodes.len()
            {
                append(NodeIndex::new(
                    u32::try_from(position).expect("node overflow"),
                ));
            }
        }
        // Stable grouping preserves the retained positions' document order within each name.
        index.sort_by_key(|&(name, _)| name);
        let mut rows = Vec::with_capacity(index.len());
        let mut names: Vec<(Atom, Range<usize>)> = Vec::with_capacity(16);
        #[cfg(all(test, feature = "std"))]
        campaign_work::record_max(Work::ElementNameGroupPeak, names.capacity());
        for (name, position) in index {
            if let Some((previous, range)) = names.last_mut()
                && *previous == name
            {
                range.end += 1;
            } else {
                #[cfg(all(test, feature = "std"))]
                if names.len() == names.capacity() {
                    campaign_work::record(Work::ElementNameGroupGrowth);
                }
                names.push((name, rows.len()..rows.len() + 1));
                #[cfg(all(test, feature = "std"))]
                campaign_work::record_max(Work::ElementNameGroupPeak, names.capacity());
            }
            rows.push(position);
        }
        let mut lookup = ElementNameLookup { names, nodes: rows };
        lookup.shrink_to_fit();
        lookup
    }

    /// Build the ID index (see [`Document::element_by_id`]). Iterates all nodes once in
    /// document order, so each per-value list ends up in `NodeHandle` (document) order and the first
    /// entry matching a given root is the first such element in that tree.
    ///
    /// The set of ID-typed names is resolved up front into `names`, so the per-attribute test is a
    /// comparison of two interned atoms rather than the interner resolve and string compare that
    /// [`Document::is_id_attribute`] performs. That matters because this runs over every attribute
    /// in the document at parse time, whereas `is_id_attribute` is called only on candidates.
    ///
    /// [`Document::is_id_attribute`]: Self::is_id_attribute
    fn build_id_index(&mut self) {
        // `xml:id` is ID-typed by definition, on top of any name the DTD or the caller declared.
        // Looking the local name up rather than interning it matters twice over: interning would
        // add "id" to the interner of every document parsed, and a miss here proves no attribute in
        // this document is named `id`, which is what makes the empty case free.
        // No name in this document can be ID-typed, so the scan cannot find anything. Most
        // documents take this path, and it keeps the index off the cost of an ordinary parse.
        let Some(xml_id) = self.interner.get("id") else {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no interned id name and no declarations, bypassing this shortcut creates an empty names vector; build_id_index_for_names immediately sees both inputs empty and installs the identical empty Vec, with no arena traversal or allocation.")]
            self.id_attributes.is_empty() {
                self.id_index = Some(Vec::new());
                return;
            }
            let mut names = Vec::with_capacity(self.id_attributes.len());
            names.extend(self.id_attributes.iter().filter_map(|name| name.global()));
            return self.build_id_index_for_names(&names);
        };
        let names: Vec<_> = once(ExpandedName::new(Some(Atom::XML_NS_URI), xml_id))
            .chain(self.id_attributes.iter().filter_map(|name| name.global()))
            .collect();
        self.build_id_index_for_names(&names);
    }

    fn build_id_index_for_names(&mut self, names: &[ExpandedName]) {
        let mut index = Vec::new();
        if names.is_empty() && self.id_attributes.is_empty() {
            self.install_id_index(index);
            return;
        }
        // A flat pass over the arena rather than the element-by-element attribute chain walk the
        // one-shot scan uses: attributes carry a parent link, so the owning element is available
        // without following sibling pointers, and the arena is in document order either way. The
        // reject test for the overwhelmingly common non-ID attribute compares interned names
        // against the global ID names, then looks the scoped declarations up by atom.
        let ids = IdMatcher::new(&self.id_attributes, &self.interner);
        for (position, node) in self.nodes.iter().enumerate() {
            #[cfg(all(test, feature = "std"))]
            campaign_work::record(Work::NativeIdAttributeScan);
            let NodeData::Attribute {
                expanded, value, ..
            } = &node.data
            else {
                continue;
            };
            if !names.contains(expanded) && !ids.matches_scoped(self, position) {
                continue;
            }
            let Some(elem) = node.parent else {
                continue;
            };
            index.push((*value, elem));
        }
        // Stable, so a repeated ID (malformed, but it must still resolve to the first element
        // bearing it) keeps its bearers in document order.
        index.sort_by(|&(a, _), &(b, _)| self.text_value(a).cmp(self.text_value(b)));
        self.install_id_index(index);
    }

    /// The elements whose ID-typed attribute has the value `id`, in document order.
    fn indexed_id_elements<'a>(
        &'a self,
        index: &'a [(TextId, NodeIndex)],
        id: &'a str,
    ) -> impl Iterator<Item = NodeIndex> + 'a {
        let start = index.partition_point(|&(value, _)| self.text_value(value) < id);
        index[start..]
            .iter()
            .take_while(move |&&(value, _)| self.text_value(value) == id)
            .map(|&(_, elem)| elem)
    }

    fn install_id_index(&mut self, index: Vec<(TextId, NodeIndex)>) {
        self.id_index = Some(index);
    }

    /// Returns `true` if searches for descendants by name can use an index of element names.
    ///
    /// The index makes these searches faster. Without it, the searches give the same results. After
    /// an edit that changes the structure of the tree, this method returns `false`.
    #[must_use]
    pub fn has_element_name_index(&self) -> bool {
        !self.mutated
            && (self.name_index_status == NameIndexStatus::Eligible
                || self.elem_name_index.get().is_some())
    }

    /// The exclusive upper arena index of `id`'s subtree: the first node in document order
    /// that is *not* a descendant of `id` (its next sibling, else the next sibling of the
    /// nearest ancestor that has one, else the end of the arena). Valid only for pristine
    /// (unmutated) trees, where a subtree occupies a contiguous `NodeHandle` range.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn subtree_end(&self, id: NodeHandle) -> usize {
        self.check_provenance(id);
        let mut n = id;
        loop {
            if let Some(sib) = self.node(n).next.map(|index| self.handle_from_index(index)) {
                return sib.index();
            }
            match self
                .node(n)
                .parent
                .map(|index| self.handle_from_index(index))
            {
                Some(p) => n = p,
                None => return self.nodes.len(),
            }
        }
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn descendant_element_handles_named(
        &self,
        ctx: NodeHandle,
        local: Atom,
        include_self: bool,
    ) -> Option<Vec<NodeHandle>> {
        self.check_provenance(ctx);
        if !self.has_element_name_index() {
            return None;
        }
        // Attribute and namespace nodes have no descendants. They must be rejected before the
        // range arithmetic below, because they are not part of their parent's sibling chain:
        // `subtree_end` therefore walks up to the owning element and reports *its* subtree end, so
        // the `lo..hi` window would span the element's children and report them as descendants of
        // the attribute. Every other kind is in the sibling chain and yields an empty window
        // naturally.
        if matches!(self.kind(ctx), NodeKind::Attribute | NodeKind::Namespace) {
            return Some(Vec::new());
        }
        let ids = self.element_name_rows().named(local);
        let lo = ctx.index() + usize::from(!include_self);
        let hi = self.subtree_end(ctx);
        let start = ids.partition_point(|node| (node.get() as usize) < lo);
        let end = ids.partition_point(|node| (node.get() as usize) < hi);
        Some(
            ids[start..end]
                .iter()
                .map(|node| self.handle_from_index(*node))
                .collect(),
        )
    }

    /// The lexical name of an element or attribute node.
    #[must_use]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn qname(&self, id: NodeHandle) -> Option<QName> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The unconditional self.node(id) call below repeats provenance validation before reading the node.")]
        self.check_provenance(id);
        match &self.node(id).data {
            NodeData::Element { name, .. } | NodeData::Attribute { name, .. } => Some(*name),
            _ => None,
        }
    }

    /// The local name string of an element/attribute node.
    #[must_use]
    #[inline]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn local_name(&self, id: NodeHandle) -> Option<&str> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="expanded_name unconditionally calls node(id), which repeats this provenance check.")]
        self.check_provenance(id);
        self.expanded_name(id)
            .map(|e| self.interner.resolve(e.local))
    }

    /// The namespace URI string of an element/attribute node, if in a namespace.
    #[must_use]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn namespace_uri(&self, id: NodeHandle) -> Option<&str> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="expanded_name unconditionally calls node(id), which repeats this provenance check.")]
        self.check_provenance(id);
        self.expanded_name(id)
            .and_then(|e| e.namespace)
            .map(|a| self.interner.resolve(a))
    }

    /// The direct text of a text/CDATA/comment node, PI data, or attribute value.
    #[must_use]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn node_text(&self, id: NodeHandle) -> Option<&str> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The unconditional self.node(id) call below repeats provenance validation before reading the node.")]
        self.check_provenance(id);
        match &self.node(id).data {
            NodeData::Text(value) | NodeData::CData(value) | NodeData::Comment(value) => {
                Some(self.text_value(*value))
            }
            NodeData::Pi(pi) => Some(&self.pi_data(*pi).data),
            NodeData::Attribute { value, .. } => Some(self.text_value(*value)),
            _ => None,
        }
    }

    /// The `(prefix, uri)` binding of a namespace node.
    #[must_use]
    pub(crate) fn namespace_binding(&self, id: NodeHandle) -> Option<(Option<Atom>, Atom)> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following node(id) call performs exactly this provenance check.")]
        self.check_provenance(id);
        match &self.node(id).data {
            NodeData::Namespace { prefix, uri } => Some((*prefix, *uri)),
            _ => None,
        }
    }

    /// The name of a namespace node, which is its prefix (the default-namespace
    /// node has an empty-string name). Returns `None` for other node kinds.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn namespace_node_name(&self, id: NodeHandle) -> Option<&str> {
        self.check_provenance(id);
        match &self.node(id).data {
            NodeData::Namespace { prefix, .. } => {
                Some(prefix.map_or("", |p| self.interner.resolve(p)))
            }
            _ => None,
        }
    }

    /// The concatenation of the direct text and CDATA children of `id` (not descendants).
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn direct_text(&self, id: NodeHandle) -> Cow<'_, str> {
        self.check_provenance(id);
        NodeRef::new(self, id).direct_character_data()
    }

    // ---- navigation primitives ------------------------------------------

    /// The parent of a node.
    #[must_use]
    pub(crate) fn cursor_parent(&self, id: NodeHandle) -> Option<NodeHandle> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following node(id) call performs exactly this provenance check.")]
        self.check_provenance(id);
        self.node(id)
            .parent
            .map(|index| self.handle_from_index(index))
    }

    /// The first child of a node.
    #[must_use]
    #[inline]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn cursor_first_child(&self, id: NodeHandle) -> Option<NodeHandle> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following node(id) call performs exactly this provenance check.")]
        self.check_provenance(id);
        self.node(id)
            .first_child
            .map(|index| self.handle_from_index(index))
    }

    /// The next node on the raw `next` link, whatever the node's kind — the children chain for a
    /// content node, the attribute chain for an attribute, the namespace chain for a namespace
    /// node. This is the link [`Document::cursor_next_sibling`] deliberately hides for element-owned
    /// nodes, so chain iterators use it directly.
    #[inline]
    pub(super) fn next_in_chain(&self, id: NodeHandle) -> Option<NodeHandle> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The following node(id) call performs exactly this provenance check.")]
        self.check_provenance(id);
        self.node(id)
            .next
            .map(|index| self.handle_from_index(index))
    }

    /// The next sibling of a node.
    ///
    /// Always `None` for attribute and namespace nodes.
    /// Their element owns them, but they are not its children and have no siblings.
    /// Internally, attributes use the same `next` link as children, so this method checks the node kind.
    /// To visit an element's attributes, use [`Document::cursor_next_attribute`].
    #[must_use]
    #[inline]
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xinclude"))]
    pub(crate) fn cursor_next_sibling(&self, id: NodeHandle) -> Option<NodeHandle> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 4735339326ad: The unconditional node access below performs the same provenance validation before using this handle.")]
        self.check_provenance(id);
        let node = self.node(id);
        if node.data.is_owned_by_element() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec13 dc262f32ce13: Option::default is exactly None.")]
                None;
        }
        node.next.map(|index| self.handle_from_index(index))
    }

    /// The topmost ancestor of `id`, which is the root of its tree.
    ///
    /// For a document with one tree, this is [`Document::root`].
    /// An arena can also contain several trees, such as an XSLT source and secondary documents loaded through `document()`.
    /// This returns the correct tree's root so absolute `XPath` steps use the right document.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn root_of(&self, id: NodeHandle) -> NodeHandle {
        self.check_provenance(id);
        let mut cur = id;
        while let Some(parent) = self
            .node(cur)
            .parent
            .map(|index| self.handle_from_index(index))
        {
            cur = parent;
        }
        cur
    }

    /// A stable integer that identifies a node within this `Document`, including secondary trees in the same arena.
    ///
    /// Use it to distinguish trees, for example when making `generate-id()` values distinct across documents loaded through `document()`.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn node_ordinal(&self, id: NodeHandle) -> usize {
        self.check_provenance(id);
        self.check_provenance(id);
        id.index()
    }

    /// The previous sibling of a node.
    ///
    /// Always `None` for an attribute or namespace node, for the reason given on
    /// [`Document::cursor_next_sibling`].
    #[must_use]
    #[cfg(any(all(test, feature = "readwrite-dom"), feature = "xinclude"))]
    pub(crate) fn cursor_prev_sibling(&self, id: NodeHandle) -> Option<NodeHandle> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 465a1bffa84d: The unconditional node access below performs the same provenance validation before using this handle.")]
        self.check_provenance(id);
        let node = self.node(id);
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec13 2880388fc575: Attribute and namespace chains use only next links; their prev links remain None, so the subsequent prev lookup also returns None.")]
        node.data.is_owned_by_element() {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec13 ce95ea6c0886: Option::default is exactly None.")]
                None;
        }
        node.prev.map(|index| self.handle_from_index(index))
    }

    /// The number of attributes attached to a node.
    #[must_use]
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn attribute_count(&self, id: NodeHandle) -> usize {
        self.check_provenance(id);
        self.node(id).attribute_count as usize
    }

    /// The attribute value for a given local name in no namespace.
    #[must_use]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn attribute(&self, elem: NodeHandle, local: impl AsRef<str>) -> Option<&str> {
        self.check_provenance(elem);
        let local = local.as_ref();
        // Resolve the query name to its interned atom once: if it was never interned, no attribute
        // can match, so we skip the scan entirely; otherwise each attribute is matched by a cheap
        // atom (u32) comparison instead of resolving and string-comparing every name.
        let want = self.interner.get(local)?;
        self.cursor_attributes(elem).find_map(|a| {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Document cursor_attributes yields owned Attribute nodes, whose expanded_name is always Some")]
            let e = self.expanded_name(a)?;
            if e.namespace.is_none() && e.local == want {
                self.node_text(a)
            } else {
                None
            }
        })
    }

    // ---- axes (see `axes` module for the iterator types) ----------------

    /// The children of a node, in document order.
    pub(crate) fn cursor_children(
        &self,
        id: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Constructing this iterator immediately calls node(id), which repeats exactly this provenance check.")]
        self.check_provenance(id);
        Children::new(
            self,
            self.node(id)
                .first_child
                .map(|index| self.handle_from_index(index)),
        )
    }

    /// The element children of a node.
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn child_elements(
        &self,
        id: NodeHandle,
    ) -> impl Iterator<Item = ElementRef<'_, Self>> + '_ {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="cursor_children unconditionally validates the same handle before constructing its iterator.")]
        self.check_provenance(id);
        self.cursor_children(id)
            .filter(move |&c| self.kind(c) == NodeKind::Element)
            .map(|node| ElementRef::new(NodeRef::new(self, node)))
    }

    /// The attribute nodes of an element.
    #[inline]
    #[cfg(any(test, feature = "xinclude"))]
    pub(crate) fn cursor_attributes(
        &self,
        id: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Constructing this iterator immediately calls node(id), which repeats exactly this provenance check.")]
        self.check_provenance(id);
        Attributes::new(
            self,
            self.node(id)
                .first_attr
                .map(|index| self.handle_from_index(index)),
        )
    }

    /// The namespace nodes of an element.
    pub(crate) fn cursor_namespaces(
        &self,
        id: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Constructing this iterator immediately calls node(id), which repeats exactly this provenance check.")]
        self.check_provenance(id);
        Namespaces::new(
            self,
            self.node(id)
                .first_ns
                .map(|index| self.handle_from_index(index)),
        )
    }

    /// All descendants of a node in document order, as a lazy iterator (no allocation).
    ///
    /// If you need results that outlive the borrow, collect the iterator.
    /// For example, collect before editing the document while visiting the results.
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn cursor_descendants(
        &self,
        id: NodeHandle,
    ) -> impl FusedIterator<Item = NodeHandle> + fmt::Debug + '_ {
        match self.indexed_descendants(id) {
            Some(nodes) => Descendants::indexed(self, nodes),
            None => Descendants::linked(self, id),
        }
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn indexed_descendants(&self, id: NodeHandle) -> Option<&[NodeIndex]> {
        self.check_provenance(id);
        if let Some(order) = &self.child_order
            && matches!(
                self.node(id).data.kind(),
                NodeKind::Document | NodeKind::Element
            )
        {
            let end_id = self.subtree_end(id);
            let start = order.partition_point(|node| node.get() as usize <= id.index());
            let end = order.partition_point(|node| (node.get() as usize) < end_id);
            Some(&order[start..end])
        } else {
            None
        }
    }

    /// Visit every descendant of `id` in document order, calling `f` for each, without
    /// allocating an intermediate collection. Used by the descendant axes.
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_for_each_descendant(
        &self,
        id: NodeHandle,
        f: &mut (impl FnMut(NodeHandle) + ?Sized),
    ) {
        self.check_provenance(id);
        if let Some(order) = &self.child_order
            && matches!(
                self.node(id).data.kind(),
                NodeKind::Document | NodeKind::Element
            )
        {
            let end_id = self.subtree_end(id);
            let start = order.partition_point(|node| node.get() as usize <= id.index());
            let end = order.partition_point(|node| (node.get() as usize) < end_id);
            for &node in &order[start..end] {
                f(self.handle_from_index(node));
            }
            return;
        }
        // Iterative pre-order (document-order) walk of the subtree rooted at `id`, using the
        // parent/child/sibling links so it needs neither recursion (a call per node, including
        // no-op calls at every leaf) nor an explicit stack allocation.
        let Some(mut cur) = self
            .node(id)
            .first_child
            .map(|index| self.handle_from_index(index))
        else {
            return;
        };
        loop {
            f(cur);
            if let Some(child) = self
                .node(cur)
                .first_child
                .map(|index| self.handle_from_index(index))
            {
                cur = child;
                continue;
            }
            // Leaf: advance to the next sibling, climbing until one exists or we return to `id`.
            loop {
                if let Some(sib) = self
                    .node(cur)
                    .next
                    .map(|index| self.handle_from_index(index))
                {
                    cur = sib;
                    break;
                }
                match self
                    .node(cur)
                    .parent
                    .map(|index| self.handle_from_index(index))
                {
                    Some(p) if p != id => cur = p,
                    _ => return,
                }
            }
        }
    }

    /// Visit every child-axis descendant and its attached attribute count in document order.
    #[inline]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn cursor_for_each_descendant_with_attribute_count(
        &self,
        id: NodeHandle,
        f: &mut (impl FnMut(NodeHandle, usize) + ?Sized),
    ) {
        self.check_provenance(id);
        if let (Some(order), Some(counts)) = (&self.child_order, &self.child_attribute_counts) {
            if !matches!(
                self.node(id).data.kind(),
                NodeKind::Document | NodeKind::Element
            ) {
                return;
            }
            let end_id = self.subtree_end(id);
            let start = order.partition_point(|node| node.get() as usize <= id.index());
            let end = order.partition_point(|node| (node.get() as usize) < end_id);
            for (&node, &count) in order[start..end].iter().zip(&counts[start..end]) {
                f(self.handle_from_index(node), count as usize);
            }
            return;
        }
        self.cursor_for_each_descendant(id, &mut |node| {
            f(node, self.attribute_count(node));
        });
    }

    /// Namespace bindings in scope for `elem`, nearest binding wins.
    ///
    /// The implicit `xml` binding (`XPath` 1.0 §5.4) appears last unless an ancestor declares the prefix explicitly.
    /// This matches the set recorded by [`materialize_namespace_nodes`](Self::materialize_namespace_nodes).
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn cursor_namespaces_in_scope(&self, elem: NodeHandle) -> Vec<NodeHandle> {
        self.check_provenance(elem);
        let mut out = Vec::new();
        self.cursor_for_each_namespace_in_scope(elem, &mut |ns| out.push(ns));
        out
    }

    /// Visit the in-scope namespace nodes of `elem` in the order
    /// [`namespaces_in_scope`](Self::cursor_namespaces_in_scope) reports them, without collecting them.
    ///
    /// Use this when you only need to visit the nodes.
    /// After [`materialize_namespace_nodes`](Self::materialize_namespace_nodes), the set is already stored and this method borrows it.
    /// By contrast, `namespaces_in_scope` copies it into a new `Vec`.
    /// This avoids allocating a vector per element, for example when canonicalizing a document subset.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cursor_for_each_namespace_in_scope(
        &self,
        elem: NodeHandle,
        f: &mut (impl FnMut(NodeHandle) + ?Sized),
    ) {
        self.check_provenance(elem);
        if let Some(&nodes) = self.scope_ns.get(&elem.storage_index()) {
            for ns in nodes.indices() {
                f(self.handle_from_index(ns));
            }
            return;
        }
        let mut prefixes: BTreeSet<Option<Atom>> = BTreeSet::new();
        let mut cur = Some(elem);
        while let Some(node) = cur {
            if self.kind(node) == NodeKind::Element {
                for ns in self.cursor_namespaces(node) {
                    let Some((prefix, uri)) = self.namespace_binding(ns) else {
                        continue;
                    };
                    // An `xmlns=""` or XML 1.1 `xmlns:p=""` undeclaration hides outer bindings but
                    // is not a node itself.
                    if prefixes.insert(prefix) && uri != Atom::EMPTY {
                        f(ns);
                    }
                }
            }
            cur = self
                .node(node)
                .parent
                .map(|index| self.handle_from_index(index));
        }
        if prefixes.insert(Some(Atom::XML)) {
            f(self.node_handle(IMPLICIT_XML_NS));
        }
    }

    /// Adds the nodes of the `XPath` namespace axis to every tree in this document.
    ///
    /// In `XPath`, each element has one namespace node for each prefix in scope. This method
    /// creates these nodes for every element. They include the prefixes that the element declares,
    /// the prefixes that it inherits, and the implicit `xml` prefix. Each new node has the element
    /// as its parent, so `namespace::node()/..` gives the element again. `namespace::*` includes
    /// `xml`. A second call without edits between the calls does nothing.
    ///
    /// This method changes the revision of the document. It does not change the XML output or the
    /// canonical form. Structural edits and renames remove the stored namespace nodes from their
    /// elements. After such edits, call this method again. An element whose prefixes in scope did
    /// not change gets its old namespace nodes back, so their handles have that element as their
    /// parent again. Only the other elements get new namespace nodes.
    ///
    /// To read these namespace nodes without a change to the document, use
    /// [`Self::namespace_axis_view`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<a xmlns:p="urn:p"><b/></a>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let b = a.as_node().child_elements().next().ok_or("missing b")?.handle();
    /// let p_parent = |doc: &Document| -> Result<Option<String>, exemel::dom::NodeAccessError> {
    ///     let b = doc.resolve_element(b)?;
    ///     let p = b.namespaces_in_scope().find(|ns| ns.prefix() == Some("p"));
    ///     Ok(p.and_then(|ns| ns.as_node().parent()?.local_name().map(String::from)))
    /// };
    /// // Before the call, the `p` namespace node in scope at `b` belongs to `a`.
    /// assert_eq!(p_parent(&doc)?.as_deref(), Some("a"));
    ///
    /// doc.materialize_namespace_nodes()?;
    /// assert_eq!(p_parent(&doc)?.as_deref(), Some("b"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the new nodes do not fit. The tree does not change in that case.
    pub fn materialize_namespace_nodes(&mut self) -> EditResult<()> {
        if !self.scope_ns.is_empty()
            && self.scope_ns.len()
                == self
                    .nodes
                    .iter()
                    .filter(|node| node.data.kind() == NodeKind::Element)
                    .count()
        {
            return Ok(());
        }
        // Namespace nodes go straight into the arena, which is cut back if a later element does
        // not fit, so a failed call leaves the tree unchanged.
        let original_len = self.nodes.len();
        // The arena holds at most `limits.nodes <= u32::MAX` rows, so every index is a `u32`.
        #[cfg_attr(
            not(feature = "std"),
            expect(
                clippy::needless_collect,
                reason = "The namespace walk mutates the arena, so its roots need a snapshot."
            )
        )]
        let roots: Vec<_> = (0..)
            .zip(&self.nodes)
            .filter(|(_, node)| {
                node.parent.is_none()
                    && matches!(node.data.kind(), NodeKind::Document | NodeKind::Element)
            })
            .map(|(index, _)| self.node_handle(index))
            .collect();
        let mut added_scopes = BTreeMap::new();
        let result: EditResult<()> = roots.into_iter().try_for_each(|root| {
            added_scopes.append(&mut self.materialize_namespace_walk(root)?);
            Ok(())
        });
        match result {
            Ok(()) => {
                self.install_namespace_nodes(added_scopes, original_len);
                Ok(())
            }
            Err(error) => {
                self.nodes.truncate(original_len);
                Err(error)
            }
        }
    }

    /// Make `added` the document's namespace runs: detach the old runs it does not reuse and attach
    /// every run to its element.
    ///
    /// Namespace nodes are on neither the child axis nor any name index, so this keeps every index
    /// that [`Self::mark_mutated`] would drop and ranks the namespace nodes in place.
    fn install_namespace_nodes(
        &mut self,
        added: BTreeMap<NodeIndex, NamespaceRun>,
        original_len: usize,
    ) {
        #[cfg(not(feature = "std"))]
        let _ = original_len;
        #[cfg(feature = "std")]
        let mut ranks = self
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .filter(|ranks| ranks.len() == original_len);
        for (element, run) in mem::take(&mut self.scope_ns)
            .into_iter()
            .chain(mem::take(&mut self.retired_ns))
        {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This whole-block condition wraps the already proved/suppressed inner comparison of the same expression")]
            added.get(&element) == Some(&run) {
                // #[gamma::skip(loop.delete_continue, loop.continue_to_break, tag = "equivalent", reason = "All non-reused retired runs were detached and unranked by clear_namespace_nodes; still-active runs are reused because edits changing scope clear them first. Skipping the remaining cleanup or redundantly cleaning a reused run changes no final public state.")]
                continue;
            }
            for node in run.positions() {
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "This whole-block condition wraps the already proved/suppressed inner ownership comparison")]
                self.nodes[node].parent == Some(element) {
                    self.nodes[node].parent = None;
                }
                #[cfg(feature = "std")]
                if let Some(ranks) = ranks.as_mut() {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Every non-reused retired run was unranked when clear_namespace_nodes detached it; repeating unrank does not change any cached value.")]
                    ranks.unrank(node);
                }
            }
        }
        for (&element, run) in &added {
            for node in run.positions() {
                self.nodes[node].parent = Some(element);
            }
        }
        self.scope_ns = added;
        self.doc_order_intact = false;
        #[cfg(feature = "std")]
        self.carry_repaired_id_indexes(self.revision.wrapping_add(1));
        self.revision = self.revision.wrapping_add(1);
        self.note_edit();
        #[cfg(feature = "std")]
        if let Some(mut ranks) = ranks
            && self.rank_namespace_segments(&mut ranks)
        {
            *self
                .order_ranks
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner) = Some(ranks);
        }
    }

    fn materialize_namespace_walk(
        &mut self,
        root: NodeHandle,
    ) -> EditResult<BTreeMap<NodeIndex, NamespaceRun>> {
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::NamespaceMaterializationWalk);
        let xml_prefix = Atom::XML;
        let mut added_scopes = BTreeMap::new();
        // Single top-down pass: declarations are appended to one reversible scope and truncated
        // when an element subtree is left. This avoids cloning the complete parent binding vector
        // per element while preserving the ordering of each prefix's nearest declaration.
        //
        // The list is ordered by the document position of each prefix's *nearest* declaring
        // element, outermost first: a redeclaration shadows the inherited entry and moves it to the
        // end (its new declaration position). XPath 1.0 §5.4 leaves the relative order of namespace
        // nodes implementation-defined; the implicit `xml` binding is emitted last on every
        // element, matching the conformance corpus convention.
        let mut work = vec![NamespaceWork::Enter(root)];
        let mut scope = NamespaceAxisScope::new();
        let mut first_element = true;
        let mut child_buf: Vec<NodeHandle> = Vec::new();
        while let Some(item) = work.pop() {
            match item {
                NamespaceWork::Enter(node) => {
                    let is_element = self.kind(node) == NodeKind::Element;
                    if is_element {
                        let mark = scope.mark();
                        let base_scope = first_element;
                        first_element =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false value.")]
                            false;
                        for namespace in self.cursor_namespaces(node) {
                            let Some((prefix, uri)) = self.namespace_binding(namespace) else {
                                // #[gamma::skip(loop.continue_to_break, tag = "equivalent", reason = "cursor_namespaces traverses native namespace chains only")]
                                continue;
                            };
                            if prefix != Some(xml_prefix) {
                                let uri = (uri != Atom::EMPTY).then_some(uri);
                                if base_scope {
                                    scope.set_base(prefix, uri);
                                } else {
                                    scope.set(prefix, uri);
                                }
                            }
                        }
                        #[cfg(all(test, feature = "std"))]
                        campaign_work::record_max(Work::NamespaceUndoPeak, scope.mark());
                        let element = node.storage_index();
                        let run = match self.reusable_namespace_run(element, scope.bindings()) {
                            Some(run) => run,
                            None => self.allocate_namespace_run(scope.bindings())?,
                        };
                        added_scopes.insert(element, run);
                        work.push(NamespaceWork::Leave(mark));
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "Retaining old children repeatedly expands completed traversal work.")]
                    child_buf.clear();
                    child_buf.extend(self.cursor_children(node));
                    for &c in child_buf.iter().rev() {
                        work.push(NamespaceWork::Enter(c));
                    }
                }
                NamespaceWork::Leave(mark) => scope.truncate(mark),
            }
        }
        Ok(added_scopes)
    }

    /// The detached or current namespace run of `element` when it holds exactly `bindings` and the
    /// implicit `xml` binding, in that order, so materialization can attach it again.
    fn reusable_namespace_run(
        &self,
        element: NodeIndex,
        bindings: &[(Option<Atom>, Atom)],
    ) -> Option<NamespaceRun> {
        let run = *self
            .scope_ns
            .get(&element)
            .or_else(|| self.retired_ns.get(&element))?;
        let expected = bindings
            .iter()
            .copied()
            .chain(once((Some(Atom::XML), Atom::XML_NS_URI)));
        (
        run.positions().len() == bindings.len() + 1
            && run.positions().zip(expected).all(|(node, (prefix, uri))| {
                #[cfg(all(test, feature = "std"))]
                campaign_work::record(Work::NamespaceReuseComparison);
                let node = &self.nodes[node];
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "A run found under this element key is either active and owned by that element or retired and already detached (None)")]
                matches!(node.data, NodeData::Namespace { prefix: p, uri: u } if p == prefix && u == uri)
                    && node.parent.is_none_or(|parent| parent == element)
            }))
        .then_some(run)
    }

    /// Append one namespace node owned by `element` for each of `bindings` and then the implicit
    /// `xml` binding.
    fn allocate_namespace_run(
        &mut self,
        bindings: &[(Option<Atom>, Atom)],
    ) -> EditResult<NamespaceRun> {
        let count = bindings.len() + 1;
        self.check_node_capacity(count)?;
        // #[gamma::skip(try.propagate_to_unwrap, literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "check_node_capacity proved nodes.len()+count <= limits.nodes <= u32::MAX; neither operand can fail its u32 conversion")]
        let start =
            u32::try_from(self.nodes.len()).map_err(|_overflow| capacity_error("node arena"))?;
        // #[gamma::skip(try.propagate_to_unwrap, literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "the successful combined node-capacity preflight bounds count by u32::MAX")]
        let len = u32::try_from(count).map_err(|_overflow| capacity_error("node arena"))?;
        self.nodes.extend(
            bindings
                .iter()
                .copied()
                .chain(once((Some(Atom::XML), Atom::XML_NS_URI)))
                .map(|(prefix, uri)| Node::new(NodeData::Namespace { prefix, uri })),
        );
        Ok(NamespaceRun::new(NodeIndex::new(start), len))
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn is_descendant_or_self(&self, node: NodeHandle, ancestor: NodeHandle) -> bool {
        self.check_provenance(node);
        self.check_provenance(ancestor);
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self
                .node(id)
                .parent
                .map(|index| self.handle_from_index(index));
        }
        false
    }

    // ---- namespace queries ----------------------------------------------

    /// Makes attributes with this name ID attributes, so that [`Self::element_by_id`] finds them.
    ///
    /// The names are checked and stored in this document only. `namespace` is `None` for attributes
    /// without a namespace. A namespace must not be empty, must contain only valid XML characters,
    /// and must not be the reserved URI of namespace declarations.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list><item key="a"/><item key="b"/></list>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// assert!(doc.element_by_id("b").is_none());
    ///
    /// doc.declare_id_attribute(None, "key")?;
    /// let item = doc.element_by_id("b").ok_or("missing item")?;
    /// assert_eq!(item.attribute("key").as_deref(), Some("b"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// Give the namespace and the local name as two separate strings:
    ///
    /// ```compile_fail,E0061
    /// use exemel::model::ExpandedName;
    /// use exemel::dom::Document;
    /// let mut doc = Document::new().unwrap();
    /// doc.declare_id_attribute(ExpandedName::local("id"));
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`NodeAccessError::InvalidMetadata`] if the local name or the namespace is not
    /// valid. Returns a capacity error if the names do not fit. If an error occurs, the document
    /// does not change.
    pub fn declare_id_attribute(
        &mut self,
        namespace: Option<&str>,
        local: impl AsRef<str>,
    ) -> EditResult<()> {
        let local = local.as_ref();
        if !crate::chars::is_ncname(local)
            || (namespace.is_none() && local == "xmlns")
            || namespace.is_some_and(|uri| {
                uri.is_empty()
                    || uri == crate::XMLNS_NS_URI
                    || !uri.chars().all(crate::chars::is_xml_char_10)
            })
        {
            return Err(NodeAccessError::InvalidMetadata);
        }
        self.check_name_capacity(
            {
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "check_name_capacity only checks the unordered set of distinct names and does not intern them; subsequent interning order is unchanged.")]
                [Some(local), namespace]
            }
            .into_iter()
            .flatten(),
        )?;
        let local = self.interner.intern(local);
        let namespace = namespace.map(|uri| self.interner.intern(uri));
        self.declare_id_attribute_raw(ExpandedName::new(namespace, local));
        self.note_edit();
        Ok(())
    }

    fn declare_id_attribute_raw(&mut self, name: ExpandedName) {
        self.declare_ids(once(IdAttribute::Global(name)));
    }

    /// Add each of `names` that is not ID-typed yet. A short list, or the first few names of a
    /// call, is searched in place; past that, a set keeps a DTD with many `ID` declarations from
    /// costing O(D²).
    fn declare_ids(&mut self, names: impl IntoIterator<Item = IdAttribute>) {
        // Up to 16 known IDs are searched in place; past that, a set avoids O(D²) declarations.
        const LINEAR_DECLARATIONS: usize = 16;
        let before = self.id_attributes.len();
        let mut known = BTreeSet::new();
        for (seen, name) in names.into_iter().enumerate() {
            let fresh = if
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Once known becomes nonempty, it was initialized only when seen>=LINEAR_DECLARATIONS and id_attributes.len()>LINEAR_DECLARATIONS")]
            known.is_empty()
                && (
                    // #[gamma::skip(relational.lt_to_le, relational.le_to_lt, tag = "equivalent", reason = "The exact threshold selects between equivalent linear membership and a set seeded from every existing declaration.")]
                    seen < LINEAR_DECLARATIONS || self.id_attributes.len() <= LINEAR_DECLARATIONS
                ) {
                #[cfg(all(test, feature = "std"))]
                campaign_work::record_amount(Work::DeclaredIdLinearScan, self.id_attributes.len());
                !self.id_attributes.contains(&name)
            } else {
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Reseeding a set with declarations already present in it changes no subsequent freshness decision.")]
                known.is_empty() {
                    #[cfg(all(test, feature = "std"))]
                    campaign_work::record_amount(Work::DeclaredIdSetSeed, self.id_attributes.len());
                    known.extend(self.id_attributes.iter().copied());
                }
                #[cfg(all(test, feature = "std"))]
                campaign_work::record(Work::DeclaredIdSetInsert);
                known.insert(name)
            };
            if fresh {
                self.id_attributes.push(name);
            }
        }
        // Widening the ID-typed name set changes what the index should contain, and does so
        // without touching the tree, so `mutated` would not catch it.
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Invalidating an unchanged ID index only selects equivalent recomputation and does not change revisions or edit observers.")]
        self.id_attributes.len() != before {
            self.invalidate_id_index();
        }
    }

    /// Retain the declaring element and attribute names for DTD ID declarations.
    /// DTD names are lexical `QName`s, not expanded names shared by all elements.
    pub(super) fn absorb_declared_id_atoms(
        &mut self,
        decls: impl IntoIterator<Item = crate::reader::DeclaredIdAttribute>,
        interner: &Interner,
    ) -> EditResult<()> {
        let decls: Vec<_> = decls.into_iter().collect();
        self.check_name_capacity(decls.iter().flat_map(|decl| {
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "check_name_capacity only admits this set of names without interning; their iteration order changes neither capacity nor stored atoms.")]
            [
                interner.resolve(decl.element_qname()),
                interner.resolve(decl.attribute_qname()),
            ]
        }))?;
        let declarations: Vec<_> = decls
            .into_iter()
            .map(|decl| {
                IdAttribute::Scoped {
                    element: decl.element_qname(),
                    attribute: decl.attribute_qname(),
                }
                .remap(interner, &mut self.interner)
            })
            .collect();
        self.declare_ids(declarations);
        Ok(())
    }

    pub(super) fn absorb_declared_id_names(
        &mut self,
        declarations: &[crate::model::DeclaredIdAttribute<'_>],
    ) -> EditResult<()> {
        self.check_name_capacity(declarations.iter().flat_map(|decl|
                    // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "check_name_capacity only admits the set of declaring names and does not intern them or depend on their order.")]
                    [decl.element_qname(), decl.attribute_qname()]))?;
        let declarations: Vec<_> = declarations
            .iter()
            .map(|declaration| IdAttribute::Scoped {
                element: self.interner.intern(declaration.element_qname()),
                attribute: self.interner.intern(declaration.attribute_qname()),
            })
            .collect();
        self.declare_ids(declarations);
        Ok(())
    }

    /// Absorb unparsed (`NDATA`) entities from any front-end, as `(name, system-id)` pairs.
    pub(super) fn absorb_unparsed_entity_pairs<'a>(
        &mut self,
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) {
        self.unparsed_entities = pairs
            .into_iter()
            .map(|(name, system_id)| (name.into(), system_id.into()))
            .collect();
    }

    /// The shared tail of every parse path: build navigation and ID indexes and release spare
    /// capacity. Kept in one place so the in-memory, incremental and push front-ends cannot produce
    /// documents that differ in anything but how the bytes arrived.
    ///
    /// Pass `parser_checked` only when the crate's parser checked every name and content
    /// string in the tree for the unchecked writer used by [`Self::to_bytes_with_options`].
    pub(super) fn finalize_parse(&mut self, parser_checked: bool) {
        self.finalize_parse_inner(true, parser_checked);
    }

    /// Finish a document from a raw fast-path driver. Those drivers accept only declaration-free
    /// XML 1.0 without references, and check what they accept.
    fn finalize_parse_with_conditional_shrink(&mut self) {
        self.finalize_parse_inner(false, true);
    }

    fn finalize_parse_inner(&mut self, shrink: bool, parser_checked: bool) {
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut counts = Vec::with_capacity(self.nodes.len());
        for (index, node) in self.nodes.iter().enumerate() {
            let id = NodeIndex::new(u32::try_from(index).expect("node overflow"));
            if !node.data.is_owned_by_element() && index != self.root.index() {
                order.push(id);
                counts.push(node.attribute_count);
            }
        }
        order.shrink_to_fit();
        counts.shrink_to_fit();
        self.child_order = Some(order);
        self.child_attribute_counts = Some(counts);
        self.name_index_status = NameIndexStatus::Eligible;
        #[cfg(feature = "std")]
        self.elem_name_index.take();
        #[cfg(not(feature = "std"))]
        self.elem_name_index.replace(self.build_element_name_rows());
        self.build_id_index();
        if shrink || self.has_material_parse_arena_slack() {
            self.shrink_to_fit();
        }
        self.parsed_validated = parser_checked;
    }

    /// Returns `true` if the DTD declares `name` as an unparsed entity.
    ///
    /// An unparsed entity has an `NDATA` part, for example `<!ENTITY picture SYSTEM "photo.jpg"
    /// NDATA jpeg>`. Its name is a valid value for the `xs:ENTITY` type (XSD Datatypes §3.4.11).
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// let xml = r#"<!DOCTYPE photo [
    ///   <!NOTATION jpeg SYSTEM "image/jpeg">
    ///   <!ENTITY picture SYSTEM "photo.jpg" NDATA jpeg>
    /// ]>
    /// <photo/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// assert!(doc.is_unparsed_entity("picture"));
    /// assert!(!doc.is_unparsed_entity("other"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn is_unparsed_entity(&self, name: impl AsRef<str>) -> bool {
        let name = name.as_ref();
        self.unparsed_entities.contains_key(name)
    }

    /// Returns the system identifier of the unparsed entity `name`.
    ///
    /// Returns `None` if the DTD does not declare `name`.
    /// The `XSLT` function `unparsed-entity-uri()` (§12.4) uses this value.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// let xml = r#"<!DOCTYPE photo [
    ///   <!NOTATION jpeg SYSTEM "image/jpeg">
    ///   <!ENTITY picture SYSTEM "photo.jpg" NDATA jpeg>
    /// ]>
    /// <photo/>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// assert_eq!(doc.unparsed_entity_uri("picture"), Some("photo.jpg"));
    /// assert_eq!(doc.unparsed_entity_uri("other"), None);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn unparsed_entity_uri(&self, name: impl AsRef<str>) -> Option<&str> {
        let name = name.as_ref();
        self.unparsed_entities.get(name).map(AsRef::as_ref)
    }

    /// Returns the first element with an ID attribute that has the value `id`.
    ///
    /// An ID attribute is an `xml:id` attribute, an attribute that the DTD declares with the `ID`
    /// type, or an attribute that you declare with [`Self::declare_id_attribute`]. An attribute
    /// with the plain name `id` is not an ID attribute.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<list><item xml:id="a">first</item><item xml:id="b">second</item></list>"#;
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let item = doc.element_by_id("b").ok_or("missing item")?;
    /// assert_eq!(item.as_node().string_value(), "second");
    /// assert!(doc.element_by_id("c").is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn element_by_id(&self, id: impl AsRef<str>) -> Option<ElementRef<'_, Self>> {
        let id = id.as_ref();
        self.lookup_id_local(self.root.storage_index(), id)
            .map(|node| ElementRef::new(NodeRef::from_index(self, node)))
    }

    /// Return the first element whose ID-typed attribute has value `id` within the tree containing `context`.
    ///
    /// [`Document::root_of`] identifies that tree.
    /// This limits `id()` to the context node's document when the arena contains several sibling trees, such as XSLT `document()` results.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn element_by_id_in(
        &self,
        context: NodeHandle,
        id: impl AsRef<str>,
    ) -> Option<ElementRef<'_, Self>> {
        self.check_provenance(context);
        let id = id.as_ref();
        self.lookup_id(self.root_of(context), id)
            .map(|node| ElementRef::new(NodeRef::new(self, node)))
    }

    /// Resolve `id` within the tree rooted at `root`, preferring the parse-time index and falling
    /// back to an allocation-free scan when it is absent or has been invalidated by mutation.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn lookup_id(&self, root: NodeHandle, id: &str) -> Option<NodeHandle> {
        self.check_provenance(root);
        self.lookup_id_local(root.storage_index(), id)
            .map(|id| self.handle_from_index(id))
    }

    #[cfg(feature = "std")]
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn lookup_repaired_id(&self, root: NodeHandle, id: &str) -> RepairedIdLookup {
        self.check_provenance(root);
        self.lookup_repaired_id_local(root.storage_index(), id)
    }

    #[cfg(feature = "std")]
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn build_repaired_id_index(&self, root: NodeHandle) -> BTreeMap<Box<str>, NodeHandle> {
        self.check_provenance(root);
        self.build_repaired_id_index_local(root.storage_index())
            .into_iter()
            .map(|(key, id)| (key, self.handle_from_index(id)))
            .collect()
    }

    /// Scan the requested tree in document order, stopping at the first matching ID.
    ///
    /// A mutation disables the parse-time index, but lookup itself only has `&self`; rebuilding a
    /// complete temporary map here would copy every ID and repeat all of that work for every query.
    /// The direct scan has no allocation, returns early for a front-of-tree hit, and naturally
    /// preserves the first-duplicate-wins rule.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn find_id_from(&self, root: NodeHandle, id: &str) -> Option<NodeHandle> {
        self.check_provenance(root);
        self.find_id_from_local(root.storage_index(), id)
            .map(|id| self.handle_from_index(id))
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn is_id_attribute(&self, attr: NodeHandle) -> bool {
        self.check_provenance(attr);
        let Some(name) = self.expanded_name(attr) else {
            return false;
        };
        let xml_id =
            name.namespace == Some(Atom::XML_NS_URI) && self.interner.resolve(name.local) == "id";
        xml_id
            || self.id_attributes.contains(&IdAttribute::Global(name))
            || IdMatcher::new(&self.id_attributes, &self.interner)
                .matches_scoped(self, attr.index())
    }

    // ---- document order --------------------------------------------------

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn ancestors_incl(&self, id: NodeHandle) -> Vec<NodeHandle> {
        self.check_provenance(id);
        let mut chain = Vec::new();
        let mut cur = Some(id);
        while let Some(n) = cur {
            chain.push(n);
            cur = self
                .node(n)
                .parent
                .map(|index| self.handle_from_index(index));
        }
        chain.reverse();
        chain
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn rank_in_parent(&self, id: NodeHandle) -> (u8, usize) {
        self.check_provenance(id);
        let Some(parent) = self
            .node(id)
            .parent
            .map(|index| self.handle_from_index(index))
        else {
            return (0, 0);
        };
        // Synthetic in-scope namespace nodes (materialized for the XPath namespace axis) are not in
        // the declared `first_ns` chain; they rank as namespace nodes (category 0) by their position
        // in the element's in-scope list.
        if let Some(scope) = self.scope_ns.get(&parent.storage_index())
            && let Some(idx) = scope.offset_of(id.storage_index())
        {
            return (0, idx);
        }
        let mut idx = 0;
        let mut cur = self
            .node(parent)
            .first_ns
            .map(|index| self.handle_from_index(index));
        while let Some(n) = cur {
            if n == id {
                return (0, idx);
            }
            idx += 1;
            cur = self.node(n).next.map(|index| self.handle_from_index(index));
        }
        idx = 0;
        cur = self
            .node(parent)
            .first_attr
            .map(|index| self.handle_from_index(index));
        while let Some(n) = cur {
            if n == id {
                return (1, idx);
            }
            idx += 1;
            cur = self.node(n).next.map(|index| self.handle_from_index(index));
        }
        idx = 0;
        cur = self
            .node(parent)
            .first_child
            .map(|index| self.handle_from_index(index));
        while let Some(n) = cur {
            if n == id {
                return (2, idx);
            }
            idx += 1;
            cur = self.node(n).next.map(|index| self.handle_from_index(index));
        }
        (2, usize::MAX)
    }

    /// Whether `id` is the single implicit `xml` namespace node parked on the document node by
    /// [`Self::new`]. The id check short-circuits, so the arena load happens for at most one node.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn is_implicit_xml_ns(&self, id: NodeHandle) -> bool {
        self.check_provenance(id);
        id == self.node_handle(IMPLICIT_XML_NS)
            && matches!(self.node(id).data, NodeData::Namespace { .. })
    }

    #[cfg(feature = "std")]
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn cached_order(&self, a: NodeHandle, b: NodeHandle) -> Option<Ordering> {
        self.check_provenance(a);
        self.check_provenance(b);
        let read = self
            .order_ranks
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(ranks) = read.as_ref()
            && ranks.len() == self.nodes.len()
        {
            return ranks.compare(a.index(), b.index());
        }
        drop(read);
        let mut write = self
            .order_ranks
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if write
            .as_ref()
            .is_none_or(|ranks| ranks.len() != self.nodes.len())
        {
            *write = Some(self.local_order_ranks());
        }
        write
            .as_ref()
            .expect("order ranks just built")
            .compare(a.index(), b.index())
    }

    /// Total document-order comparison of two nodes.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Ordering {
        self.check_provenance(a);
        self.check_provenance(b);
        if a == b {
            return Ordering::Equal;
        }
        // The implicit `xml` namespace node sits in arena slot 1 (on the document node), which would
        // otherwise rank it ahead of the document element. `XPath` 1.0 §5 places an element's
        // namespace nodes *after* the element and leaves their relative order
        // implementation-defined, so this shared node is reported document-order-last instead —
        // matching where materialization puts it. Mapping one node to "greater than everything
        // else" keeps the relation a consistent total order.
        if self.is_implicit_xml_ns(a) {
            return Ordering::Greater;
        }
        if self.is_implicit_xml_ns(b) {
            return Ordering::Less;
        }
        // Fast path: while `NodeHandle` order still coincides with document order, the id is a dense
        // document-order key and the comparison is O(1) with no allocation. This holds for a freshly
        // parsed tree and survives order-preserving mutations (node/attribute removal).
        if self.doc_order_intact {
            return a.index.cmp(&b.index);
        }
        #[cfg(feature = "std")]
        if let Some(order) = self.cached_order(a, b) {
            return order;
            // coverage:off -- consistent std arenas rank every node; no_std uses the structural path, pinned by structural_fallback_agrees_with_pristine_document_order.
        }
        self.compare_document_order_structural(a, b)
        // coverage:on
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn compare_document_order_structural(&self, a: NodeHandle, b: NodeHandle) -> Ordering {
        self.check_provenance(a);
        self.check_provenance(b);
        let ca = self.ancestors_incl(a);
        let cb = self.ancestors_incl(b);
        let common = ca.len().min(cb.len());
        for i in 0..common {
            if ca[i] != cb[i] {
                // The tie-break must depend only on the *diverging* pair, never on `a`/`b`
                // themselves: keying it on the compared nodes' own ids makes the relation
                // intransitive (a detached tree whose root outranks its own child by id yields a
                // 3-cycle), and an inconsistent comparator makes `sort_by` produce garbage — or
                // panic. Distinct trees (e.g. detached roots) share no ranked parent, so at i == 0
                // both ranks are equal and the root ids order the trees.
                return self
                    .rank_in_parent(ca[i])
                    .cmp(&self.rank_in_parent(cb[i]))
                    .then_with(|| ca[i].index.cmp(&cb[i].index));
            }
        }
        // One chain is a prefix of the other: the shorter node is an ancestor of the longer one and
        // therefore precedes it in document order.
        ca.len().cmp(&cb.len())
    }

    // ---- mutation --------------------------------------------------------

    /// Copies any navigator, such as a `ReadOnlyDocument`, into a new editable `Document`.
    ///
    /// The copy keeps the XML declaration, the base URI, and the declared ID attributes. It keeps
    /// the document type details that the source gives through
    /// [`NodeRef::doctype_info`](super::NodeRef::doctype_info). It also keeps the unparsed entities
    /// that the source gives through
    /// [`Navigator::for_each_unparsed_entity`](super::Navigator::for_each_unparsed_entity). A copy
    /// between the native stores also keeps the entity origins.
    ///
    /// The copy has a new identity, so handles from the source do not work in it. Typed annotations
    /// are not copied.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let source = Document::parse(StringEventReader::from_str("<note>hello</note>"))?;
    /// let mut copy = Document::from_document(&source)?;
    /// let note = copy.document_element_handle().ok_or("missing note")?;
    /// copy.edit_element(note)?.set_text("changed")?;
    /// assert_eq!(source.to_xml_string()?, "<note>hello</note>");
    /// assert_eq!(copy.to_xml_string()?, "<note>changed</note>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the copy does not fit in a document, or if no document identity
    /// is left. Returns [`NodeAccessError::InvalidMetadata`] if a declared ID attribute has a name
    /// that is not valid.
    pub fn from_document(doc: &(impl Navigator + ?Sized)) -> EditResult<Self> {
        let mut copy = Self::new()?;
        if let Some((nodes, _)) = doc.storage_copy_capacity() {
            copy.nodes.reserve(nodes.saturating_sub(copy.nodes.len()));
        }
        copy.interner = doc.interner().clone();
        copy.interner.clear_name_limits();
        Self::copy_into(copy, doc)
    }

    /// Copy `doc` into `copy`, a new empty document.
    fn copy_into(mut copy: Self, doc: &(impl Navigator + ?Sized)) -> EditResult<Self> {
        copy.declaration = doc.declaration().cloned();
        copy.base_uri = doc.base_uri().map(String::from);
        let mut declarations = Vec::new();
        doc.raw_for_each_declared_id_attribute(&mut |name| declarations.push(name));
        for name in declarations {
            let names = doc.interner();
            if name.local.index() as usize >= names.len()
                || name
                    .namespace
                    .is_some_and(|atom| atom.index() as usize >= names.len())
            {
                return Err(NodeAccessError::InvalidMetadata);
            }
            let local = names.resolve(name.local);
            let namespace = name.namespace.map(|atom| names.resolve(atom));
            copy.declare_id_attribute(namespace, local)?;
        }
        let mut scoped = Vec::new();
        doc.storage_for_each_scoped_id_attribute(&mut |element, attribute| {
            scoped.push(IdAttribute::Scoped { element, attribute });
        });
        copy.check_name_capacity(
            scoped.iter().flat_map(|declaration| {
                declaration.atoms().map(|atom| doc.interner().resolve(atom))
            }),
        )?;
        let scoped: Vec<_> = scoped
            .into_iter()
            .map(|declaration| declaration.remap(doc.interner(), &mut copy.interner))
            .collect();
        copy.declare_ids(scoped);
        doc.for_each_unparsed_entity(&mut |name, uri| {
            copy.unparsed_entities.insert(name.into(), uri.into());
        });
        let root = copy.root_handle().as_node();
        {
            let mut sink = copy.append_sink(root);
            for child in NodeRef::from_position(doc, doc.storage_root()).children() {
                emit_nav_node(child, &mut sink)?;
            }
        }
        // The whole tree was emitted strictly in document order, so `NodeHandle` order coincides with
        // document order even though `append_sink` marked it mutated. Restore the fast-path flag so
        // document-order comparison over this workspace stays O(1) (it is the XSLT source arena).
        copy.doc_order_intact = true;
        Ok(copy)
    }

    /// Returns a full, independent copy of this document.
    ///
    /// The copy keeps the document order, the XML declaration, the unparsed entities, and the
    /// declared ID attributes. It does not copy typed annotations. The copy has its own identity,
    /// so it rejects handles from the original. An edit to one document does not change the other.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), exemel::dom::NodeAccessError> {
    /// use exemel::dom::{Document, NodeAccessError};
    ///
    /// let mut original = Document::new()?;
    /// let book = original.append_element("book")?.into_handle();
    /// let copy = original.clone_deep()?;
    /// assert_eq!(copy.resolve_element(book).err(), Some(NodeAccessError::InvalidHandle));
    ///
    /// original.edit_element(book)?.set_attribute("id", "edited")?;
    /// assert_eq!(original.resolve_element(book)?.attribute("id").as_deref(), Some("edited"));
    /// let copied_book = copy.document_element().ok_or(NodeAccessError::InvalidHandle)?;
    /// assert!(copied_book.attribute("id").is_none());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the copy does not fit in a document, or if no document identity
    /// is left.
    pub fn clone_deep(&self) -> EditResult<Self> {
        let tag = DocTag::mint()?;
        let rebind = |id: NodeHandle| NodeHandle::new(id.index.get(), tag);
        let mut d = Self {
            nodes: Vec::with_capacity(self.nodes.len()),
            limits: self.limits,
            tag,
            #[cfg(all(test, feature = "readwrite-dom"))]
            cloned_from: Some(self.tag),
            interner: Interner::new(),
            root: rebind(self.root),
            declaration: self.declaration.clone(),
            base_uri: self.base_uri.clone(),
            id_attributes: Vec::new(),
            text_values: Vec::with_capacity(self.text_values.len()),
            text_arena: String::with_capacity(self.text_arena.len() - self.text_garbage),
            text_garbage: 0,
            pis: Vec::with_capacity(self.pis.len()),
            doctypes: Vec::with_capacity(self.doctypes.len()),
            parsed_validated: self.parsed_validated,
            serialization_capacity: self.serialization_capacity,
            annotations: BTreeMap::new(),
            mutated: self.mutated,
            revision: self.revision,
            #[cfg(feature = "dsig")]
            edit_epoch: crate::dom::EditEpoch::new(),
            doc_order_intact: self.doc_order_intact,
            elem_name_index: NameIndexCell::new(),
            name_index_status: NameIndexStatus::Disabled,
            child_order: self.child_order.clone(),
            child_attribute_counts: self.child_attribute_counts.clone(),
            id_index: None,
            #[cfg(feature = "std")]
            mutated_id_queries: AtomicU8::new(0),
            #[cfg(feature = "std")]
            repaired_id_revision: AtomicU64::new(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The cloned repaired-ID cache is None. A different initial revision cannot supply a cache hit: lookup also checks that the locked cache exists and has the current revision, and rebuilding publishes both together.")]
                NO_REPAIRED_ID_REVISION,
            ),
            #[cfg(feature = "std")]
            repaired_id_indexes: RwLock::new(None),
            #[cfg(feature = "std")]
            order_ranks: RwLock::new(None),
            scope_ns: self.scope_ns.clone(),
            retired_ns: self.retired_ns.clone(),
            unparsed_entities: self.unparsed_entities.clone(),
            entity_origins: self.entity_origins.clone(),
        };
        d.check_copy_capacity(self)?;
        // A clone of the interner keeps every atom valid, so names copy without a lookup.
        d.interner = self.interner.clone();
        for onode in &self.nodes {
            let data =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_copy_capacity admitted the complete copied node/text payload before this loop; identity atom mapping is infallible.")]
            d.clone_node_data(&onode.data, self, &mut |_, atom| atom)?;
            d.nodes.push(Node {
                data,
                parent: onode.parent,
                prev: onode.prev,
                next: onode.next,
                first_child: onode.first_child,
                last_child: onode.last_child,
                first_attr: onode.first_attr,
                first_ns: onode.first_ns,
                attribute_count: onode.attribute_count,
            });
        }
        d.id_attributes.clone_from(&self.id_attributes);
        Ok(d)
    }

    /// Rebind a source node only for an explicitly cloned arena with matching slots.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn remap_cloned_handle(&self, source: &Self, id: NodeHandle) -> NodeHandle {
        source.check_provenance(id);
        assert_eq!(
            self.cloned_from,
            Some(source.tag),
            "not a clone of this source"
        );
        assert_eq!(
            self.nodes.len(),
            source.nodes.len(),
            "cloned arena length changed"
        );
        let mapped = self.node_handle(id.index.get());
        assert_eq!(
            self.kind(mapped),
            source.kind(id),
            "cloned arena node kind changed"
        );
        mapped
    }

    /// Copies `doc` into this document as a separate tree.
    ///
    /// Returns the handle of the copied document node.
    /// The new tree is not a child of the main tree. To add content to the main tree, use
    /// [`Self::append_events`].
    ///
    /// Names and handles in the copy belong to this document. The copy keeps the order of the nodes
    /// in the source tree. In comparisons of document order, older trees come before newer trees.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut doc = Document::parse(StringEventReader::from_str("<main/>"))?;
    /// let other = Document::parse(StringEventReader::from_str("<extra>text</extra>"))?;
    /// let extra = doc.append_document(&other)?;
    ///
    /// // The main tree does not change.
    /// assert_eq!(doc.to_xml_string()?, "<main></main>");
    /// assert_eq!(doc.resolve_document(extra)?.as_node().string_value(), "text");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the copied data does not fit. This document does not change in
    /// that case.
    pub fn append_document(&mut self, doc: &Self) -> EditResult<DocumentHandle> {
        self.check_copy_capacity(doc)?;
        // #[gamma::skip(try.propagate_to_unwrap, literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "check_copy_capacity already proved self.nodes.len()+doc.nodes.len() <= the u32::MAX node limit")]
        let base =
            u32::try_from(self.nodes.len()).map_err(|_overflow| capacity_error("node arena"))?;
        self.note_edit();
        let tag = self.tag;
        let remap = move |id: NodeHandle| {
            NodeHandle::new(
                // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "this closure is called only with doc.root, whose index is always zero: constructors set zero and clone only rebinds its tag")]
                base + id.index.get(),
                tag,
            )
        };
        let remap_index = |index: NodeIndex| NodeIndex::new(base + index.get());
        for (node, origin) in doc.entity_origins.iter() {
            self.entity_origins.insert(base as usize + node, origin);
        }
        // Each distinct source name is interned once; later uses are a table load.
        let mut atoms = vec![None; doc.interner.len()];
        let mut import = |names: &mut Interner, atom: Atom| {
            *atoms[atom.index() as usize]
                .get_or_insert_with(|| names.intern(doc.interner.resolve(atom)))
        };
        for onode in &doc.nodes {
            let data =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding check_copy_capacity admits all source node text in this same arena order, checking every length, offset, total byte and value-count bound. clone_node_data can return Err only from store_text for those admitted texts; intervening name imports do not change text budgets.")]
                self.clone_node_data(&onode.data, doc, &mut import)?;
            self.nodes.push(Node {
                data,
                parent: onode.parent.map(remap_index),
                prev: onode.prev.map(remap_index),
                next: onode.next.map(remap_index),
                first_child: onode.first_child.map(remap_index),
                last_child: onode.last_child.map(remap_index),
                first_attr: onode.first_attr.map(remap_index),
                first_ns: onode.first_ns.map(remap_index),
                attribute_count: onode.attribute_count,
            });
        }
        if !doc.scope_ns.is_empty() {
            self.mark_mutated();
            for (&element, &nodes) in &doc.scope_ns {
                self.scope_ns
                    .insert(remap_index(element), nodes.shifted(base));
            }
        }
        // Re-intern the other document's id-attribute names so id() resolves in the copied tree.
        let declarations: Vec<_> = doc
            .id_attributes
            .iter()
            .map(|en| en.remap(&doc.interner, &mut self.interner))
            .collect();
        self.declare_ids(declarations);
        // The name index would only cover the elements added before this copy; drop it so it
        // rebuilds lazily on demand. The ID index goes with it, for the same reason and because
        // the copy may have widened the ID-typed name set above.
        self.elem_name_index.take();
        self.name_index_status = NameIndexStatus::Disabled;
        self.child_order = None;
        self.child_attribute_counts = None;
        self.invalidate_id_index();
        // The copy keeps the source's arena order, so arena order stays document order only when
        // it already was in the source.
        self.doc_order_intact &= doc.doc_order_intact;
        Ok(DocumentHandle::new(remap(doc.root)))
    }

    fn check_copy_capacity(&self, other: &Self) -> EditResult<()> {
        self.check_node_capacity(other.nodes.len())?;
        let texts = other
            .nodes
            .iter()
            .filter_map(|node| node.data.text_id())
            .map(|value| other.text_value(value));
        self.check_text_batch(texts)?;
        // The copied names are a subset of the other table, so it fitting whole needs no lookups.
        if self.interner.can_merge_without_lookup(&other.interner) {
            return Ok(());
        }
        let names = other
            .nodes
            .iter()
            .flat_map(|node| match node.data {
                NodeData::Element { name, expanded }
                | NodeData::Attribute { name, expanded, .. } =>
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This iterator feeds only the name-capacity check, which deduplicates missing strings and adds their lengths; permutations of the same four optional names preserve admission and its mapped error.")]
                {
                    [
                        name.prefix,
                        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Document elements/attributes have name.local == expanded.local; the later Some(expanded.local) therefore supplies this identical name to the deduplicating capacity check.")]
                        Some(name.local),
                        expanded.namespace,
                        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Document elements/attributes have expanded.local == name.local; the preceding Some(name.local) already supplies this identical name to the deduplicating capacity check.")]
                        Some(expanded.local),
                    ]
                }
                NodeData::Namespace { prefix, uri } =>
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Prefix and URI strings feed only a deduplicating capacity check; reversing these four entries leaves the set, total missing bytes and mapped capacity error unchanged.")]
                {
                    [prefix, Some(uri), None, None]
                }
                _ => [None; 4],
            })
            .flatten()
            .chain(other.id_attributes.iter().flat_map(|name| name.atoms()));
        self.check_name_capacity(names.map(|atom| other.interner.resolve(atom)))
    }

    #[cfg(any(feature = "xslt", test))]
    pub(crate) fn arena_len(&self) -> usize {
        self.nodes.len()
    }

    /// Clone a node's payload from `src`, storing its text here and mapping each of its atoms into
    /// this document's interner with `atom`.
    fn clone_node_data(
        &mut self,
        data: &NodeData,
        src: &Self,
        atom: &mut impl FnMut(&mut Interner, Atom) -> Atom,
    ) -> EditResult<NodeData> {
        let mut names = |qname: QName, expanded: ExpandedName, interner: &mut Interner| {
            (
                QName {
                    prefix: qname.prefix.map(|value| atom(interner, value)),
                    local: atom(interner, qname.local),
                },
                ExpandedName::new(
                    expanded.namespace.map(|value| atom(interner, value)),
                    atom(interner, expanded.local),
                ),
            )
        };
        Ok(match data {
            NodeData::Document => NodeData::Document,
            NodeData::Element { name, expanded } => {
                let (name, expanded) = names(*name, *expanded, &mut self.interner);
                NodeData::Element { name, expanded }
            }
            NodeData::Attribute {
                name,
                expanded,
                value,
            } => {
                let value = self.store_text(src.text_value(*value))?;
                let (name, expanded) = names(*name, *expanded, &mut self.interner);
                NodeData::Attribute {
                    name,
                    expanded,
                    value,
                }
            }
            NodeData::Text(value) => NodeData::Text(self.store_text(src.text_value(*value))?),
            NodeData::CData(value) => NodeData::CData(self.store_text(src.text_value(*value))?),
            NodeData::Comment(value) => NodeData::Comment(self.store_text(src.text_value(*value))?),
            NodeData::Pi(p) => NodeData::Pi(self.store_pi(src.pi_data(*p).clone())),
            NodeData::Doctype(d) => {
                NodeData::Doctype(self.store_doctype(src.doctype_data(*d).clone()))
            }
            NodeData::Namespace { prefix, uri } => NodeData::Namespace {
                prefix: prefix.map(|value| atom(&mut self.interner, value)),
                uri: atom(&mut self.interner, *uri),
            },
        })
    }

    #[inline]
    pub(crate) fn alloc(&mut self, data: NodeData) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let id = self.node_handle(u32::try_from(self.nodes.len()).expect("node overflow"));
        self.nodes.push(Node::new(data));
        Ok(id)
    }

    /// Copy `holder` and its descendants into a standalone document with its own identity,
    /// returning the isolated document, its holder handle, and a map from isolated handles back
    /// to their original handles in `self`.
    #[cfg(feature = "xinclude")]
    pub(super) fn xi_isolate_subtree(
        &self,
        holder: NodeHandle,
        base_uri: Option<String>,
    ) -> crate::Result<super::xinclude::IsolatedSelection> {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Document::new_inner only mints a u64 DocumentIdentity which cannot exhaust.")]
        let mut isolated = Self::new_inner()?;
        isolated.limits = self.limits;
        isolated.base_uri = base_uri;
        let mut atoms = BTreeMap::new();
        let mut map_atom = |interner: &mut Interner, atom: Atom| -> Atom {
            *atoms
                .entry(atom)
                .or_insert_with(|| interner.intern(self.interner.resolve(atom)))
        };
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Preallocation hint only; the immediately following loop pushes the exact same declared ID entries.")]
        isolated.id_attributes.reserve(self.id_attributes.len());
        for &decl in &self.id_attributes {
            isolated
                .id_attributes
                .push(decl.remap(&self.interner, &mut isolated.interner));
        }

        let copy_node = |isolated: &mut Self,
                         src: NodeHandle,
                         map_atom: &mut dyn FnMut(&mut Interner, Atom) -> Atom|
         -> crate::Result<NodeHandle> {
            let data =
                isolated.clone_node_data(&self.nodes[src.index()].data, self, &mut |i, a| {
                    map_atom(i, a)
                })?;
            let dst = isolated.alloc(data)?;
            if let Some(origin) = self.entity_origins.get(src.index()) {
                isolated.entity_origins.insert(dst.index(), origin);
            }
            let mut prev_ns = None;
            for ns in self.cursor_namespaces(src) {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "NodeData::Namespace stores only interned atoms with no text arena writes, so clone_node_data is infallible for namespaces.")]
                let ns_data =
                    isolated.clone_node_data(&self.nodes[ns.index()].data, self, &mut |i, a| {
                        map_atom(i, a)
                    })?;
                // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                prev_ns = Some(isolated.alloc_owned(dst, prev_ns, ns_data)?);
            }
            let mut prev_attr = None;
            for attr in self.cursor_attributes(src) {
                let attr_data = isolated.clone_node_data(
                    &self.nodes[attr.index()].data,
                    self,
                    &mut |i, a| map_atom(i, a),
                )?;
                prev_attr = Some(isolated.alloc_owned(dst, prev_attr, attr_data)?);
            }
            Ok(dst)
        };

        let isolated_holder = copy_node(&mut isolated, holder, &mut map_atom)?;
        isolated.append_child(isolated.root, isolated_holder);
        let mut handles = BTreeMap::new();
        handles.insert(isolated_holder, holder);

        let mut stack = vec![(isolated_holder, self.nodes[holder.index()].first_child)];
        while let Some((dst_parent, next_child)) = stack.last_mut() {
            let Some(child_idx) = *next_child else {
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                stack.pop();
                continue;
            };
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
            *next_child = self.nodes[child_idx.get() as usize].next;
            let dst_parent = *dst_parent;
            let src_child = self.handle_from_index(child_idx);
            let dst_child = copy_node(&mut isolated, src_child, &mut map_atom)?;
            isolated.append_child(dst_parent, dst_child);
            handles.insert(dst_child, src_child);
            // #[gamma::skip(expr.decrement, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
            let grandchild = self.nodes[child_idx.get() as usize].first_child;
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Pushing (dst_child, None) pops immediately on the next loop iteration without altering nodes or handle maps.")]
            if grandchild.is_some() {
                stack.push((dst_child, grandchild));
            }
        }

        Ok(super::xinclude::IsolatedSelection {
            document: isolated,
            holder: isolated_holder,
            handles,
        })
    }

    /// Allocate an attribute or namespace node owned by the fresh element `owner`, and link
    /// it after `prev` or as the head of the owner's chain for its kind. Both handles come
    /// from this document's own allocations, so they need no provenance check.
    #[inline]
    pub(super) fn alloc_owned(
        &mut self,
        owner: NodeHandle,
        prev: Option<NodeHandle>,
        data: NodeData,
    ) -> EditResult<NodeHandle> {
        let attribute = matches!(data, NodeData::Attribute { .. });
        let mut node = Node::new(data);
        node.parent = Some(owner.storage_index());
        self.check_node_capacity(1)?;
        let id = self.node_handle(u32::try_from(self.nodes.len()).expect("node overflow"));
        self.nodes.push(node);
        let link = Some(id.storage_index());
        if let Some(prev) = prev {
            self.nodes[prev.index()].next = link;
        }
        let owner = &mut self.nodes[owner.index()];
        if attribute {
            owner.attribute_count += 1;
            if prev.is_none() {
                owner.first_attr = link;
            }
        } else if prev.is_none() {
            owner.first_ns = link;
        }
        Ok(id)
    }

    /// Create a detached element node in no namespace.
    pub(crate) fn create_element_handle(
        &mut self,
        local: impl AsRef<str>,
    ) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        self.check_name_capacity([local.as_ref()])?;
        let atom = self.interner.intern(local.as_ref());
        self.alloc(NodeData::Element {
            name: QName::local(atom),
            expanded: ExpandedName::no_namespace(atom),
        })
    }

    /// Create a detached text node.
    #[expect(
        clippy::inline_always,
        reason = "keep text-node creation inside the event sinks' text handlers"
    )]
    #[inline(always)]
    pub(crate) fn create_text_handle(&mut self, text: impl AsRef<str>) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let value = self.store_text(text.as_ref())?;
        self.alloc(NodeData::Text(value))
    }

    /// Create a detached comment node.
    pub(crate) fn create_comment_handle(
        &mut self,
        text: impl AsRef<str>,
    ) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let value = self.store_text(text.as_ref())?;
        self.alloc(NodeData::Comment(value))
    }

    /// Create a detached CDATA section node.
    pub(crate) fn create_cdata_handle(&mut self, text: impl AsRef<str>) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let value = self.store_text(text.as_ref())?;
        self.alloc(NodeData::CData(value))
    }

    /// Create a detached processing-instruction node.
    pub(super) fn create_pi_handle(
        &mut self,
        target: impl AsRef<str>,
        data: impl AsRef<str>,
    ) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        let id = self.store_pi(PiData {
            target: CompactString::from(target.as_ref()),
            data: CompactString::from(data.as_ref()),
        });
        self.alloc(NodeData::Pi(id))
    }

    /// Coalesce `text` into `top`'s last child when that child is a `Text` or `CData` node,
    /// returning `true` (the two together form one logical text node — `XPath` 1.0 §5.7 — and the run
    /// keeps the existing node's kind). Returns `false` when there is nothing to merge into, so the
    /// caller allocates a fresh node. Shared by the event sinks ([`crate::dom::DocumentSink`] and
    /// `AppendSink`), which otherwise emit character data in separate chunks.
    pub(super) fn coalesce_into_last_char_data(
        &mut self,
        top: NodeHandle,
        text: &str,
    ) -> EditResult<bool> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The unconditional self.node(top) call below repeats provenance validation before reading the node.")]
        self.check_provenance(top);
        if let Some(last) = self
            .node(top)
            .last_child
            .map(|index| self.handle_from_index(index))
            && let NodeData::Text(value) | NodeData::CData(value) = &self.node(last).data
        {
            self.append_text(*value, text)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Append `later`'s character data to `earlier` and unlink `later`, returning `true`; the run
    /// keeps `earlier`'s kind. Returns `false` and changes nothing unless both nodes are `Text` or
    /// `CData` nodes.
    #[cfg(feature = "xinclude")]
    pub(super) fn merge_char_data(
        &mut self,
        earlier: NodeHandle,
        later: NodeHandle,
    ) -> EditResult<bool> {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 6f827d968d5e: The unconditional node access below performs the same provenance validation before using this handle.")]
        self.check_provenance(earlier);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec13 2362865347d5: The unconditional node access below performs the same provenance validation before using this handle.")]
        self.check_provenance(later);
        let (
            NodeData::Text(target) | NodeData::CData(target),
            NodeData::Text(source) | NodeData::CData(source),
        ) = (self.node(earlier).data, self.node(later).data)
        else {
            return Ok(false);
        };
        let text = String::from(self.text_value(source));
        self.append_text(target, &text)?;
        self.detach(later);
        Ok(true)
    }

    /// Create a detached element node with namespace URI, optional prefix, and local name.
    pub(crate) fn create_element_ns_handle(
        &mut self,
        uri: Option<impl AsRef<str>>,
        prefix: Option<impl AsRef<str>>,
        local: impl AsRef<str>,
    ) -> EditResult<NodeHandle> {
        self.check_node_capacity(1)?;
        self.check_name_capacity(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The capacity check deduplicates this bounded set of at most three strings and sums missing-name byte lengths; changing their visitation order changes neither admission nor the mapped capacity error.")]
            [
                Some(local.as_ref()),
                prefix.as_ref().map(AsRef::as_ref),
                uri.as_ref().map(AsRef::as_ref),
            ]
            .into_iter()
            .flatten(),
        )?;
        let local = self.interner.intern(local.as_ref());
        let prefix = prefix.map(|value| self.interner.intern(value.as_ref()));
        let namespace = uri.map(|value| self.interner.intern(value.as_ref()));
        self.alloc(NodeData::Element {
            name: QName { prefix, local },
            expanded: ExpandedName::new(namespace, local),
        })
    }

    /// Whether every attribute and namespace node owned by `elem` is itself childless, i.e. nothing
    /// below `elem` can be reached other than through its child list.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn members_are_leaves(&self, elem: NodeHandle) -> bool {
        self.check_provenance(elem);
        self.members_are_leaves_local(elem.storage_index())
    }

    /// Append `child` as the last child of `parent`.
    #[cfg(any(test, feature = "dsig", feature = "xinclude", feature = "xslt"))]
    pub(crate) fn append_child(&mut self, parent: NodeHandle, child: NodeHandle) {
        self.check_provenance(parent);
        self.check_provenance(child);
        self.append_child_local(parent.storage_index(), child.storage_index());
    }

    /// Append a freshly-allocated `child` (no parent, siblings, or children) as the last
    /// child of `parent`, in O(1). Skips the cycle check and detach that `append_child`
    /// needs for arbitrary reparenting — used by the builder, where every appended node is
    /// brand new and can never be an ancestor of `parent`.
    #[inline]
    pub(super) fn append_child_fresh(&mut self, parent: NodeHandle, child: NodeHandle) {
        self.check_provenance(parent);
        self.check_provenance(child);
        self.append_child_fresh_local(parent.storage_index(), child.storage_index());
    }

    /// Like [`append_child_fresh`](Self::append_child_fresh), but `parent` can be anywhere in
    /// the tree, so the new node can break document order.
    #[inline]
    pub(super) fn append_child_fresh_anywhere(&mut self, parent: NodeHandle, child: NodeHandle) {
        self.doc_order_intact = false;
        self.append_child_fresh(parent, child);
    }

    /// Prepend `child` as the first child of `parent`.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn prepend_child(&mut self, parent: NodeHandle, child: NodeHandle) {
        self.check_provenance(parent);
        self.check_provenance(child);
        self.prepend_child_local(parent.storage_index(), child.storage_index());
    }

    /// Insert `new_node` before `node`.
    ///
    /// This does nothing if `node` has no parent or either node is an attribute or namespace node.
    /// Attributes and namespaces belong to separate lists, not child lists.
    /// It also does nothing if insertion creates a cycle.
    #[cfg(any(test, feature = "xinclude"))]
    pub(super) fn insert_before(&mut self, node: NodeHandle, new_node: NodeHandle) {
        self.check_provenance(node);
        self.check_provenance(new_node);
        self.insert_before_local(node.storage_index(), new_node.storage_index());
    }

    /// Insert `new_node` after `node`.
    ///
    /// Refused in the same cases as [`insert_before`](Self::insert_before).
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn insert_after(&mut self, node: NodeHandle, new_node: NodeHandle) {
        self.check_provenance(node);
        self.check_provenance(new_node);
        self.insert_after_local(node.storage_index(), new_node.storage_index());
    }

    /// Unlink `node` from its current parent and siblings, if linked.
    #[cfg(any(test, feature = "xinclude", feature = "xslt"))]
    pub(crate) fn detach(&mut self, node: NodeHandle) {
        self.check_provenance(node);
        self.detach_local(node.storage_index());
    }

    /// Rename an element or attribute using an expanded name.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn rename(&mut self, node: NodeHandle, name: ExpandedName) {
        self.check_provenance(node);
        self.rename_local(node.storage_index(), name);
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn rename_local(&mut self, node: NodeIndex, name: ExpandedName) {
        let qname = QName::local(name.local);
        // Not `mark_mutated`: a rename moves nothing, so document order and the subtree-range
        // assumptions survive it. Only the revision counter needs to move, for artifacts keyed on
        // node names.
        self.revision = self.revision.wrapping_add(1);
        self.clear_namespace_nodes();
        let invalidates_name_index = matches!(
            self.nodes[node.get() as usize].data,
            NodeData::Element { .. }
        );
        match &mut self.nodes[node.get() as usize].data {
            NodeData::Element {
                name: node_name,
                expanded,
            }
            | NodeData::Attribute {
                name: node_name,
                expanded,
                ..
            } => {
                *node_name = qname;
                *expanded = name;
            }
            _ => {}
        }
        if invalidates_name_index {
            self.elem_name_index.take();
            self.name_index_status = NameIndexStatus::Disabled;
        }
        self.invalidate_id_index();
    }

    /// Rename an element or attribute using lexical and namespace strings.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn rename_qualified(
        &mut self,
        node: NodeHandle,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> EditResult<()> {
        self.check_provenance(node);
        self.rename_qualified_local(node.storage_index(), uri, prefix, local)
    }

    /// Replace an element's children with a single text node containing `text`.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn set_element_text(
        &mut self,
        elem: NodeHandle,
        text: impl AsRef<str>,
    ) -> EditResult<NodeHandle> {
        self.check_provenance(elem);
        self.set_element_text_local(elem.storage_index(), text)
            .map(|id| self.handle_from_index(id))
    }

    /// Drop the parse-time ID index after a change that can alter what it should contain but does
    /// not disturb document order: an attribute's value/name or its owner's name changes.
    ///
    /// Such a change cannot be signalled through `mutated`, which additionally forces document-order
    /// comparison onto its slow structural path and disables the element-name index; neither is
    /// warranted here, since no node was added, moved or removed.
    fn invalidate_id_index(&mut self) {
        self.id_index = None;
        self.reset_repaired_id_indexes();
    }

    #[cfg_attr(
        not(feature = "std"),
        expect(
            clippy::unused_self,
            clippy::needless_pass_by_ref_mut,
            reason = "the cache is available only with std"
        )
    )]
    fn reset_repaired_id_indexes(&mut self) {
        #[cfg(feature = "std")]
        {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A zero saturated query counter implies no repaired table was published since construction/reset: publishing requires reaching the positive threshold")]
            self.mutated_id_queries.load(AtomicOrdering::Relaxed) == 0 {
                return;
            }
            self.mutated_id_queries.store(0, AtomicOrdering::Relaxed);
            if self
                .repaired_id_revision
                .swap(NO_REPAIRED_ID_REVISION, AtomicOrdering::AcqRel)
                == NO_REPAIRED_ID_REVISION
            {
                return;
            }
            let repaired = self
                .repaired_id_indexes
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            *repaired = None;
        }
    }

    /// Keep a current repaired ID index current at `revision`, for an edit that changes no element
    /// or attribute.
    #[cfg(feature = "std")]
    fn carry_repaired_id_indexes(&mut self, revision: u64) {
        let published = self.repaired_id_revision.get_mut();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A completed repaired cache is published with its own revision; resets clear the cache and sentinel, and namespace-only carrying updates both together under exclusive &mut access")]
        *published != self.revision {
            return;
        }
        if let Some(repaired) = self
            .repaired_id_indexes
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            && repaired.revision == self.revision
        {
            repaired.revision = revision;
            *published = revision;
        }
    }

    /// Set (add or update) an attribute in no namespace on `elem`.
    #[cfg(any(test, feature = "xslt"))]
    pub(crate) fn set_attribute(
        &mut self,
        elem: NodeHandle,
        local: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> EditResult<()> {
        self.set_attribute_qualified(elem, None, None, local.as_ref(), value.as_ref())
    }

    /// Set (add or update) an attribute with a namespace URI and optional prefix on `elem`.
    ///
    /// An unprefixed attribute has no namespace.
    /// If `uri` is set, specify a prefix.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn set_attribute_ns(
        &mut self,
        elem: NodeHandle,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) -> EditResult<()> {
        self.check_provenance(elem);
        self.set_attribute_qualified(elem, uri, prefix, local, value)
    }

    /// Set (add or update) an attribute with an explicit lexical/expanded name on `elem`.
    #[cfg(any(test, feature = "xinclude", feature = "xslt"))]
    pub(super) fn set_attribute_qualified(
        &mut self,
        elem: NodeHandle,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) -> EditResult<()> {
        self.check_provenance(elem);
        self.set_attribute_qualified_local(elem.storage_index(), uri, prefix, local, value)
            .map(|_| ())
    }

    /// Remove an attribute in no namespace from `elem`.
    #[rustfmt::skip]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn remove_attribute(&mut self, elem: NodeHandle, local: impl AsRef<str>) -> Option<NodeHandle> {
        self.check_provenance(elem);
        self.remove_attribute_local(elem.storage_index(), local).map(|id| self.handle_from_index(id))
    }

    /// Set an element/attribute/character node from a displayable scalar value.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn set_typed<T: fmt::Display>(&mut self, node: NodeHandle, value: T) -> EditResult<()> {
        self.check_provenance(node);
        self.set_typed_local(node.storage_index(), value)
    }

    /// Add or replace a typed annotation on `node`.
    ///
    /// `T` must be `Send + Sync` so that `Document` stays `Send + Sync`.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn add_annotation<T: Any + Send + Sync>(&mut self, node: NodeHandle, value: T) {
        self.check_provenance(node);
        self.add_annotation_local(node.storage_index(), value);
    }

    pub(super) fn add_annotation_local<T: Any + Send + Sync>(&mut self, node: NodeIndex, value: T) {
        self.annotations
            .entry(node)
            .or_default()
            .insert(TypeId::of::<T>(), Box::new(value));
    }

    /// Get a typed annotation on `node`.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(crate) fn annotation<T: 'static>(&self, node: NodeHandle) -> Option<&T> {
        self.check_provenance(node);
        self.annotation_local(node.storage_index())
    }

    pub(super) fn annotation_local<T: 'static>(&self, node: NodeIndex) -> Option<&T> {
        self.annotations
            .get(&node)?
            .get(&TypeId::of::<T>())?
            .downcast_ref()
    }

    /// Remove and return a typed annotation from `node`.
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn remove_annotation<T: 'static>(&mut self, node: NodeHandle) -> Option<T> {
        self.check_provenance(node);
        self.remove_annotation_local(node.storage_index())
    }

    pub(super) fn remove_annotation_local<T: 'static>(&mut self, node: NodeIndex) -> Option<T> {
        let (boxed, empty) = {
            let map = self.annotations.get_mut(&node)?;
            let boxed = map.remove(&TypeId::of::<T>())?;
            (boxed, map.is_empty())
        };
        if empty {
            self.annotations.remove(&node);
        }
        boxed.downcast::<T>().ok().map(|value| *value)
    }

    /// Create a sink that appends incoming events under `parent`.
    pub(crate) fn append_sink(&mut self, parent: NodeHandle) -> AppendSink<'_> {
        self.check_provenance(parent);
        self.mark_mutated();
        self.doc_order_intact = false;
        AppendSink::new(self, parent)
    }

    /// Compare the structure and content of two subtrees in this document.
    ///
    /// The comparison stores pending node pairs on the heap instead of using recursive calls.
    /// Deep subtrees therefore cannot overflow the call stack.
    #[must_use]
    #[cfg(all(test, feature = "readwrite-dom"))]
    pub(super) fn deep_equals(&self, a: NodeHandle, b: NodeHandle) -> bool {
        self.check_provenance(a);
        self.check_provenance(b);
        self.deep_equals_local(a.storage_index(), b.storage_index())
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn unlink_namespace(&mut self, parent: NodeHandle, node: NodeHandle) -> bool {
        self.check_provenance(parent);
        self.check_provenance(node);
        self.unlink_namespace_local(parent.storage_index(), node.storage_index())
    }

    // ---- serialization ---------------------------------------------------

    /// Serialize this document (or a subtree) into `sink`.
    ///
    /// # Errors
    /// Returns the sink's error.
    ///
    /// # Panics
    /// Panics if the tree contains an attribute node without a lexical name, which
    /// cannot occur for documents produced by this crate.
    fn write_to<S: Sink<Error: From<crate::Error>>>(
        &self,
        id: NodeHandle,
        sink: &mut S,
    ) -> result::Result<(), S::Error> {
        self.check_provenance(id);
        self.write_to_local(id.storage_index(), sink)
    }

    /// Emit an element's start tag (attributes + namespace declarations) and push the declarations
    /// onto `scope`. Returns the element's lexical name and the number of `scope` entries pushed,
    /// which the deferred `Close` frame truncates back off (see the driver in [`Self::write_to`]).
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn write_element_open<'a, S: Sink<Error: From<crate::Error>>>(
        &'a self,
        id: NodeHandle,
        sink: &mut S,
        scope: &mut NamespaceScope<&'a str, &'a str>,
        attrs: &mut Vec<SinkAttr<'a>>,
        ns: &mut Vec<SinkNs<'a>>,
    ) -> result::Result<(Option<&'a str>, &'a str, usize), S::Error> {
        self.check_provenance(id);
        self.write_element_open_local(id.storage_index(), sink, scope, attrs, ns)
    }

    /// Add a synthesized namespace declaration for `(prefix, uri)` used by an element or
    /// attribute when the nearest in-scope binding does not already match. This lets elements built
    /// with [`Document::create_element_ns`] (which carry an expanded name but no
    /// namespace-declaration node) serialize with a valid `xmlns`, and emits `xmlns=""` for
    /// no-namespace elements under an inherited default namespace.
    ///
    /// `in_use` reports the prefixes that names already written on this element use.
    ///
    /// # Errors
    /// Returns a resource-limit error when a needed generated prefix is unavailable.
    fn synthesize_namespace<'a>(
        &'a self,
        namespace: Option<Atom>,
        prefix: Option<&'a str>,
        is_element_name: bool,
        scope: &NamespaceScope<&'a str, &'a str>,
        ns: &mut Vec<SinkNs<'a>>,
        in_use: impl Fn(&str) -> bool,
    ) -> Result<Option<&'a str>> {
        super::namespace_repair::synthesize_namespace_for(
            &self.interner,
            namespace,
            prefix,
            is_element_name,
            scope,
            ns,
            in_use,
        )
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn same_prefix(left: Option<&str>, right: Option<&str>) -> bool {
        super::namespace_repair::same_prefix(left, right)
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn generated_namespace_prefix<'a>(
        uri: &str,
        scope: &NamespaceScope<&str, &str>,
        ns: &[SinkNs<'a>],
    ) -> Option<&'a str> {
        super::namespace_repair::generated_namespace_prefix(uri, scope, ns, |_| false)
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn is_generated_namespace_prefix(prefix: Option<&str>) -> bool {
        super::namespace_repair::is_generated_namespace_prefix(prefix)
    }

    /// Returns the whole document written as an XML string.
    ///
    /// The string starts with an XML declaration only if the source document has one.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b>text</b></a>"))?;
    /// assert_eq!(doc.to_xml_string()?, "<a><b>text</b></a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the document holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_xml_string(&self) -> result::Result<String, crate::Error> {
        self.to_xml_string_with_options(&self.serialization_options())
    }

    /// Returns the whole document written as an XML string with the given writer options.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let options = WriterOptions::new()
    ///     .with_write_declaration(false)
    ///     .with_indent(Some("  ".into()));
    /// assert_eq!(doc.to_xml_string_with_options(&options)?, "<a>\n  <b></b>\n</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the options select an encoding other than UTF-8. Use
    /// [`Self::to_bytes_with_options`] for other encodings. Also returns an error if the document
    /// holds content that is not valid XML.
    pub fn to_xml_string_with_options(&self, options: &WriterOptions) -> Result<String> {
        super::serialization::utf8_string(options, |options| self.to_bytes_with_options(options))
    }

    fn serialization_options(&self) -> WriterOptions {
        WriterOptions::default().with_write_declaration(self.declaration.is_some())
    }

    /// Estimate the serialized size of a tree with no structural edit, or return 0 for a small tree.
    ///
    /// Text bytes are exact. In a large tree, markup comes from evenly spread blocks of nodes in
    /// document order, because an exact pass over every node costs more than the presized buffer
    /// saves. Each element costs exactly `<q>` and `</q>`, because the writer never collapses an
    /// empty element. An estimate that is low, for example from escaped text or uneven markup,
    /// makes the output grow.
    fn serialization_size_hint(&self) -> usize {
        const BLOCKS: usize = 16;
        const BLOCK: usize = 64;
        let count = self.nodes.len();
        let text = self.live_text_bytes();
        // For a small tree the default 4 KiB start and growth cost less than the sample.
        if count < 4 * BLOCKS * BLOCK && text < 64 * 1024 {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This complete return block evaluates only the integer literal zero, which is its typed default.")]
            {
                0
            };
        }
        let len = |atom: Atom| self.interner.resolve(atom).len();
        let qname =
            |name: &QName| name.prefix.map_or(0, |prefix| len(prefix) + 1) + len(name.local);
        let markup = |node: &Node| match &node.data {
            NodeData::Element { name, .. } => 2 * qname(name) + 5,
            NodeData::Attribute { name, .. } => qname(name) + 4,
            NodeData::Namespace { prefix, uri } => {
                prefix.map_or(9, |prefix| len(prefix) + 10) + len(*uri)
            }
            NodeData::CData(_) => 12,
            NodeData::Comment(_) => 7,
            NodeData::Pi(id) => {
                let pi = &self.pis[id.index()];
                pi.target.len() + pi.data.len() + 5
            }
            NodeData::Doctype(id) => {
                let doctype = &self.doctypes[id.index()];
                doctype.name.len()
                    + doctype.public_id.as_ref().map_or(0, CompactString::len)
                    + doctype.system_id.as_ref().map_or(0, CompactString::len)
                    + 32
            }
            NodeData::Document | NodeData::Text(_) => 0,
        };
        let markup = if let Some(stride) = markup_sample_stride(
            count,
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec12 df1681b8bf63: using count/17 for sixteen 64-row windows remains in bounds whenever the 17*64 threshold admits sampling. Only a growable writer reservation estimate changes.")]
            BLOCKS,
            // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Dec12 81edd55d0fd0/a8c20f1e9b81: 63 or 65 changes only the sampling admission threshold; stride stays count/16. At its smallest admitted count 1009, the last actual 64-row window ends at 15*63+64=1009, so no slice becomes invalid.")]
            BLOCK,
        ) {
            let sampled: usize = (0..BLOCKS)
                .flat_map(|block| &self.nodes[block * stride..block * stride + BLOCK])
                .map(markup)
                .sum();
            sampled * count / (BLOCKS * BLOCK)
        } else {
            self.nodes.iter().map(markup).sum()
        };
        let bytes = text + markup;
        bytes + bytes / 32 + 64
    }

    /// Returns the whole document written as UTF-8 XML bytes.
    ///
    /// The bytes start with an XML declaration only if the source document has one.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// assert_eq!(doc.to_bytes()?, b"<a>text</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the document holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.to_bytes_with_options(&self.serialization_options())
    }

    /// Returns the whole document written as XML bytes with the given writer options.
    ///
    /// The options choose the encoding of the bytes, the indentation, and the XML declaration.
    /// By default, exactly one top-level element is required. With
    /// [`WriterOptions::with_fragments`], empty and multi-root content is accepted without
    /// document boundaries, a declaration, or a doctype. Byte, chunk, and file output use
    /// the same structural rules.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// let bytes = doc.to_bytes_with_options(&WriterOptions::new())?;
    /// assert!(bytes.starts_with(b"<?xml"));
    /// assert!(bytes.ends_with(b"<a>text</a>"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the document holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_bytes_with_options(&self, options: &WriterOptions) -> Result<Vec<u8>> {
        if options.fragments() {
            return self.root().as_node().to_bytes_with_options(options);
        }
        super::serialization::validate_document(self.root().as_node(), options)?;
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Public edits always call note_edit and clear parsed_validated; no public operation can restore trust on that published instance")]
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The only path setting parsed_validated=true is fresh parse finalization")]
        self.parsed_validated && !self.mutated && self.revision == 0 {
            #[cfg(all(test, feature = "std"))]
            campaign_work::record(Work::DocumentUncheckedWrite);
            let capacity =
            // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "The only mutable arm selects a reservation hint instead of its existing capacity; the growable writer emits identical events for either capacity.")]
            match self.serialization_capacity {
                0 => self.serialization_size_hint(),
                capacity => capacity,
            };
            let mut writer = PrevalidatedPushWriter::with_options_and_capacity(options, capacity);
            self.write_to(self.root, &mut writer)?;
            Ok(writer.into_pending())
        } else {
            // A structural edit leaves detached nodes in the arena, which the hint would count.
            let capacity = if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Skipping an optional reservation hint does not change the checked writer or the XML events it receives.")]
            self.mutated {
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A growable writer initially reserving zero or one byte emits the same XML.")]
                0
            } else {
                self.serialization_size_hint()
            };
            #[cfg(all(test, feature = "std"))]
            campaign_work::record_amount(Work::DocumentCheckedReservation, capacity);
            let mut writer = PushWriter::with_options_and_capacity(options, capacity);
            self.write_to(self.root, &mut writer)?;
            writer.finish()
        }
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
    /// # #[cfg(all(feature = "std", feature = "readwrite-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// for chunk in doc.to_chunks(&memory) {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<a>text</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(feature = "std", feature = "readwrite-dom")))]
    /// # fn main() {}
    /// ```
    pub fn to_chunks<'a>(&'a self, memory: &'a (dyn Memory + Sync)) -> WriterChunks<'a> {
        self.to_chunks_with_options(self.serialization_options(), memory)
    }

    /// Returns an iterator that serializes this document in XML chunks.
    ///
    /// Uses the given writer `options`.
    /// If an error occurs, the iterator returns it once and then stops. The writer keeps only about
    /// one event of output in memory, not the whole document.
    /// Uses the same document and fragment rules as [`Self::to_bytes_with_options`].
    pub fn to_chunks_with_options<'a>(
        &'a self,
        options: WriterOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> WriterChunks<'a> {
        WriterChunks::new(self, options, memory)
    }

    /// Serialize and flush a synchronous I/O destination with explicit options.
    ///
    /// # Errors
    /// Returns the original write or flush error; XML errors retain their source.
    #[cfg(feature = "std")]
    pub(super) fn to_io_writer_with_options(
        &self,
        sink: impl Write,
        options: &WriterOptions,
    ) -> io::Result<()> {
        super::serialization::validate_document(self.root().as_node(), options)
            .map_err(super::serialization::into_io_error)?;
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::with_options(sink, options.clone(), &memory);
        let result = (|| {
            let mut events = self.events();
            while let Some(event) = events.next_raw_event() {
                let event = event?;
                if options.fragments()
                    && matches!(
                        event,
                        crate::XmlEvent::StartDocument { .. } | crate::XmlEvent::EndDocument
                    )
                {
                    continue;
                }
                writer.push_raw(&event, events.interner())?;
            }
            writer.finish()
        })();
        result.map_err(super::serialization::into_io_error)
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
    /// # #[cfg(all(feature = "std", feature = "readwrite-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<note>hello</note>"))?;
    /// doc.write_file("note.xml")?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(feature = "std", feature = "readwrite-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`std::io::Error`] if the file cannot be created, written, or flushed.
    #[cfg(feature = "std")]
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
    /// Returns the I/O error if the file cannot be created, written, or flushed. If the document
    /// holds content that is not valid XML, the returned I/O error holds the writer error as its
    /// source.
    #[cfg(feature = "std")]
    pub fn write_file_with_options(
        &self,
        path: impl AsRef<Path>,
        options: &WriterOptions,
    ) -> io::Result<()> {
        self.write_file_with_options_and_creator(path.as_ref(), options, |path| {
            fs::File::create(path).map(io::BufWriter::new)
        })
    }

    #[cfg(feature = "std")]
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
}

mod source;

#[cfg(all(test, feature = "readwrite-dom"))]
mod document_mutation_tests {
    #![expect(clippy::unwrap_used, reason = "test assertions use unwrap")]
    use super::*;
    use crate::XML_NS_URI;
    #[cfg(feature = "std")]
    use std::error::Error;
    #[cfg(feature = "std")]
    use std::thread;

    #[test]
    #[cfg(feature = "std")]
    fn write_file_with_options_returns_create_errors_without_starting_serialization() {
        use alloc::string::ToString as _;
        use alloc::vec::Vec;

        let mut invalid_doc = Document::parse_str_internal("<r/>").unwrap();
        let root = invalid_doc.document_element_handle().unwrap().as_node();
        let invalid_comment = invalid_doc.create_comment_handle("bad--comment").unwrap();
        invalid_doc.append_child(root, invalid_comment);

        let path = Path::new("injected-doc.xml");
        let error = invalid_doc
            .write_file_with_options_and_creator(path, &WriterOptions::default(), |requested| {
                assert_eq!(requested, path);
                Err::<Vec<u8>, _>(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected document create failure",
                ))
            })
            .expect_err("create failure must be returned directly");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            error
                .to_string()
                .contains("injected document create failure")
        );
        assert!(
            Error::source(&error).is_none(),
            "serialization must not run after file creation fails"
        );

        let valid_doc = Document::parse_str_internal("<r><a/></r>").unwrap();
        let mut output = Vec::new();
        valid_doc
            .write_file_with_options_and_creator(path, &WriterOptions::default(), |requested| {
                assert_eq!(requested, path);
                Ok(&mut output)
            })
            .unwrap();
        assert_eq!(output, b"<?xml version=\"1.0\"?><r><a></a></r>");
    }

    #[test]
    #[cfg(all(feature = "std", feature = "xpath"))]
    fn xpath_named_queries_initialize_the_lazy_index_once() {
        let document = Document::parse(StringEventReader::from_str(
            "<r><item/><group><item/></group></r>",
        ))
        .unwrap();
        let query = crate::xpath::XPath::compile("//item").unwrap();
        assert!(document.elem_name_index.get().is_none());
        let selected = query.select_nodes(document.root().as_node()).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected.capacity(), 2);
        let pointer = document.elem_name_index.get().unwrap().nodes.as_ptr();
        assert_eq!(
            query.select_nodes(document.root().as_node()).unwrap().len(),
            2
        );
        assert_eq!(
            pointer,
            document.elem_name_index.get().unwrap().nodes.as_ptr()
        );
    }

    #[test]
    #[cfg(all(feature = "std", feature = "xpath"))]
    fn indexed_namespace_misses_do_not_preallocate_result_storage() {
        let document = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:other'><p:item/></r>",
        ))
        .unwrap();
        let query = crate::xpath::XPath::compile("//item").unwrap();
        let selected = query.select_nodes(document.root().as_node()).unwrap();
        assert_eq!(selected.len(), 0);
        assert_eq!(selected.capacity(), 0);
    }

    #[test]
    #[cfg(feature = "std")]
    fn named_rows_are_lazy_reused_and_invalidated_by_structural_edits() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r><item/><group><item/></group></r>",
        ))
        .unwrap();
        let root = document.root_handle().as_node();
        let name = document.interner.get("item").unwrap();
        assert!(document.elem_name_index.get().is_none());
        assert!(document.has_element_name_index());
        assert_eq!(
            document
                .descendant_element_handles_named(root, name, false)
                .unwrap()
                .len(),
            2
        );
        let pointer = document.elem_name_index.get().unwrap().nodes.as_ptr();
        assert_eq!(
            document
                .descendant_element_handles_named(root, name, false)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            pointer,
            document.elem_name_index.get().unwrap().nodes.as_ptr()
        );
        let clone = document.clone_deep().unwrap();
        assert!(clone.elem_name_index.get().is_none());
        let cloned = clone
            .root()
            .as_node()
            .descendant_elements_named("item")
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>();
        assert_eq!(cloned.len(), 2);
        assert!(
            cloned
                .iter()
                .all(|&handle| !document.contains_handle(handle))
        );
        let appended = document.create_element_handle("item").unwrap();
        let element = document.document_element_handle().unwrap().as_node();
        document.append_child(element, appended);
        assert!(document.elem_name_index.get().is_none());
        assert!(!document.has_element_name_index());
        assert_eq!(
            document
                .root()
                .as_node()
                .descendant_elements_named("item")
                .count(),
            3
        );
    }

    #[test]
    #[cfg(feature = "xpath")]
    fn a_lazy_named_query_never_indexes_a_detached_post_parse_allocation() {
        let mut document = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let detached = document.create_element_handle("item").unwrap();
        let query = crate::xpath::XPath::compile("//item").unwrap();
        let nodes = query.select_nodes(document.root().as_node()).unwrap();
        assert_eq!(nodes.len(), 1);
        assert!(!nodes.contains(&detached));
    }

    fn indexed_ids(doc: &Document, id: &str) -> Vec<NodeHandle> {
        let index = doc.id_index.as_deref().expect("completed ID index");
        doc.indexed_id_elements(index, id)
            .map(|elem| doc.handle_from_index(elem))
            .collect()
    }

    fn set_qualified_attribute(
        doc: &mut Document,
        elem: NodeHandle,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) {
        let local_atom = doc.interner.intern(local);
        let namespace = uri.map(|uri| doc.interner.intern(uri));
        let expanded = ExpandedName::new(namespace, local_atom);
        let existing = doc
            .cursor_attributes(elem)
            .find(|&attr| doc.expanded_name(attr) == Some(expanded));
        if let Some(attr) = existing {
            doc.rename_qualified(attr, uri, prefix, local).unwrap();
            doc.set_typed(attr, value).unwrap();
        } else {
            let temporary = format!("__test_attr_{}", doc.nodes.len());
            doc.set_attribute(elem, temporary, value).unwrap();
            let attr = doc.cursor_attributes(elem).last().expect("new attribute");
            doc.rename_qualified(attr, uri, prefix, local).unwrap();
        }
    }

    struct EndSink {
        ended: bool,
    }

    impl Sink for EndSink {
        type Error = crate::Error;

        fn start_document(&mut self, _: Option<&Declaration>) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn doctype(
            &mut self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn start_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: &[SinkAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn end_element(&mut self, _: Option<&str>, _: &str) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn text(&mut self, _: &str) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn cdata(&mut self, _: &str) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn comment(&mut self, _: &str) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn processing_instruction(&mut self, _: &str, _: &str) -> result::Result<(), Self::Error> {
            Ok(())
        }
        fn end_document(&mut self) -> result::Result<(), Self::Error> {
            self.ended = true;
            Ok(())
        }
    }

    #[test]
    fn empty_document_state_and_debug_are_exact() {
        let doc = Document::new().unwrap();
        assert_eq!(doc.root.index(), 0);
        assert_eq!(doc.nodes.len(), 2);
        assert_eq!(doc.text_garbage, 0);
        assert!(!doc.parsed_validated);
        assert_eq!(doc.serialization_capacity, 0);
        assert!(!doc.mutated);
        assert_eq!(doc.revision, 0);
        assert!(doc.doc_order_intact);
        assert!(doc.elem_name_index.get().is_none());
        assert!(doc.child_order.is_none());
        assert!(doc.child_attribute_counts.is_none());
        assert!(doc.id_index.is_none());

        let debug = format!("{doc:?}");
        assert!(debug.contains("Document { nodes:"));
        assert!(debug.contains("doc_order_intact: true, tag: DocTag"));
        let after_order = debug
            .split_once("doc_order_intact: true")
            .expect("top-level order field")
            .1;
        assert!(after_order.contains(", tag:"));

        let mut sink = EndSink { ended: false };
        doc.write_to(doc.root_handle().as_node(), &mut sink)
            .unwrap();
        assert!(sink.ended);
        let populated = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r><r><![CDATA[cdata]]><!--comment--><?pi data?><child>text</child></r>",
        ))
        .unwrap();
        let mut sink = EndSink { ended: false };
        populated
            .write_to(populated.root_handle().as_node(), &mut sink)
            .unwrap();
        assert!(sink.ended);

        let mut slack = Document::new().unwrap();
        slack.nodes.reserve(1_024);
        assert!(slack.has_material_parse_arena_slack());
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "different Document")]
    fn mutable_node_access_checks_provenance() {
        let mut document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let foreign = Document::parse(StringEventReader::from_str("<x/>")).unwrap();
        let _ = document.node_mut(
            foreign
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap(),
        );
    }

    #[test]
    #[cfg(feature = "xpath")]
    fn nested_name_index_ranges_preserve_document_order() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><item id='outer'><item id='inner'/></item><item id='last'/></r>",
        ))
        .unwrap();
        let name = doc.interner.get("item").unwrap();
        let lookup = doc.element_name_rows();
        assert!(
            lookup
                .named(name)
                .windows(2)
                .all(|pair| pair[0].get() < pair[1].get())
        );
        let query = crate::xpath::XPath::compile("/r/item[1]/descendant::item").unwrap();
        let selected = query.select_nodes(doc.root().as_node()).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(doc.attribute(selected[0], "id"), Some("inner"));
    }

    #[test]
    fn structural_mutations_update_links_flags_counts_and_indexes() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut children = doc
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let a = children.next().unwrap();
        let b = children.next().unwrap();
        drop(children);
        assert!(doc.parsed_validated);
        assert_eq!(doc.elem_name_index.get().is_some(), !cfg!(feature = "std"));
        assert!(doc.child_order.is_some());
        assert!(doc.child_attribute_counts.is_some());

        let c = doc.create_element_handle("c").unwrap();
        assert!(doc.parsed_validated);
        #[cfg(feature = "dsig")]
        let observer = doc.edit_observer();
        doc.prepend_child(root, c);
        assert!(!doc.parsed_validated);
        #[cfg(feature = "dsig")]
        assert!(!observer.unchanged());
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), [c, a, b]);
        assert_eq!(doc.cursor_prev_sibling(c), None);
        assert_eq!(doc.cursor_next_sibling(c), Some(a));
        assert_eq!(
            doc.node(root)
                .last_child
                .map(|index| doc.handle_from_index(index)),
            Some(b)
        );
        assert!(doc.mutated);
        assert!(!doc.doc_order_intact);
        assert_eq!(doc.revision, 1);
        assert!(doc.child_order.is_none());
        assert!(doc.child_attribute_counts.is_none());

        let revision = doc.revision();
        doc.insert_before(a, b);
        assert_eq!(doc.revision(), revision + 1);
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), [c, b, a]);
        let revision = doc.revision();
        doc.insert_after(a, c);
        assert_eq!(doc.revision(), revision + 1);
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), [b, a, c]);
        assert_eq!(doc.cursor_next_sibling(c), None);
        assert_eq!(doc.cursor_prev_sibling(c), Some(a));

        doc.detach(a);
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), [b, c]);
        assert_eq!(doc.cursor_parent(a), None);
        assert_eq!(doc.cursor_prev_sibling(a), None);
        assert_eq!(doc.cursor_next_sibling(a), None);
        doc.append_child(root, a);
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), [b, c, a]);
        assert_eq!(doc.cursor_prev_sibling(a), Some(c));
        assert_eq!(doc.cursor_next_sibling(a), None);

        doc.set_attribute(a, "one", "1").unwrap();
        doc.set_attribute(a, "two", "2").unwrap();
        assert_eq!(doc.attribute_count(a), 2);
        let attrs: Vec<_> = doc.cursor_attributes(a).collect();
        assert_eq!(doc.cursor_parent(attrs[0]), Some(a));
        assert_eq!(doc.cursor_next_attribute(attrs[0]), Some(attrs[1]));
        assert_eq!(doc.cursor_next_sibling(attrs[0]), None);
        assert!(doc.remove_attribute(a, "one").is_some());
        assert_eq!(doc.attribute_count(a), 1);
        assert_eq!(
            doc.local_name(doc.cursor_attributes(a).next().unwrap()),
            Some("two")
        );

        let revision = doc.revision();
        set_qualified_attribute(&mut doc, a, Some("urn:q"), Some("q"), "two", "updated");
        assert_eq!(doc.attribute_count(a), 2);
        let qualified = doc
            .cursor_attributes(a)
            .find(|&attr| doc.namespace_uri(attr) == Some("urn:q"))
            .unwrap();
        assert_eq!(
            doc.qname(qualified)
                .and_then(|name| name.prefix)
                .map(|prefix| doc.interner.resolve(prefix)),
            Some("q")
        );
        assert_eq!(doc.revision(), revision + 2);
        assert_eq!(doc.namespace_uri(qualified), Some("urn:q"));
        assert_eq!(doc.node_text(qualified), Some("updated"));

        doc.rename_qualified(a, None, None, "renamed").unwrap();
        assert_eq!(doc.local_name(a), Some("renamed"));
        assert!(doc.elem_name_index.get().is_none());
    }

    #[test]
    fn direct_id_index_builder_stores_the_completed_index() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:id="root"><a xml:id="child"/></r>"#,
        ))
        .unwrap();
        let xml_id = ExpandedName::new(
            Some(Atom::XML_NS_URI),
            doc.interner.get("id").expect("xml:id local is interned"),
        );
        doc.id_index = None;
        doc.build_id_index_for_names(&[xml_id]);
        assert_eq!(
            indexed_ids(&doc, "root"),
            [doc.document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap()]
        );
        assert_eq!(
            doc.element_by_id("child")
                .map(|element| element.as_node().handle()),
            doc.child_elements(
                doc.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap()
            )
            .map(|element| element.as_node().handle())
            .next()
        );
        doc.id_index = None;
        doc.install_id_index(Vec::new());
        assert!(doc.id_index.as_ref().is_some_and(Vec::is_empty));
        doc.id_index = None;
        doc.build_id_index_for_names(&[]);
        assert!(doc.id_index.as_ref().is_some_and(Vec::is_empty));
    }

    #[cfg(feature = "std")]
    fn assert_cached_order_matches_structure(doc: &Document) {
        let structural = |a, b| {
            if a == b {
                return Ordering::Equal;
            }
            if doc.is_implicit_xml_ns(a) {
                return Ordering::Greater;
            }
            if doc.is_implicit_xml_ns(b) {
                return Ordering::Less;
            }
            let a_chain = doc.ancestors_incl(a);
            let b_chain = doc.ancestors_incl(b);
            for (&left, &right) in a_chain.iter().zip(&b_chain) {
                if left != right {
                    return doc
                        .rank_in_parent(left)
                        .cmp(&doc.rank_in_parent(right))
                        .then_with(|| left.index.cmp(&right.index));
                }
            }
            a_chain.len().cmp(&b_chain.len())
        };
        let ids: Vec<_> = (0..doc.nodes.len())
            .map(|index| doc.node_handle(u32::try_from(index).unwrap()))
            .collect();
        for &a in &ids {
            for &b in &ids {
                assert_eq!(
                    doc.document_order(a, b),
                    structural(a, b),
                    "comparing {a:?} and {b:?}"
                );
            }
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn repaired_id_lookup_replaces_a_stale_cached_revision() {
        let mut doc =
            Document::parse(StringEventReader::from_str(r#"<r xml:id="root"/>"#)).unwrap();
        let root = doc.root_handle().as_node();
        doc.mutated = true;
        doc.revision = 7;
        *doc.repaired_id_indexes
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(RepairedIdIndexes {
            revision: 6,
            roots: BTreeMap::new(),
        });
        doc.mutated_id_queries
            .store(MUTATED_ID_INDEX_THRESHOLD, AtomicOrdering::Relaxed);
        assert!(matches!(
            doc.lookup_repaired_id(root, "root"),
            RepairedIdLookup::Ready(Some(_))
        ));
        let element_root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert!(matches!(
            doc.lookup_repaired_id(element_root, "root"),
            RepairedIdLookup::Ready(Some(found)) if found == element_root.storage_index()
        ));
        assert_eq!(
            doc.repaired_id_indexes
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .expect("repaired index")
                .roots
                .len(),
            2
        );
        assert_eq!(
            doc.repaired_id_indexes
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .expect("repaired index")
                .revision,
            7
        );
        assert!(matches!(
            doc.lookup_repaired_id(root, "root"),
            RepairedIdLookup::Ready(Some(_))
        ));
    }

    #[cfg(feature = "std")]
    #[test]
    fn repaired_id_index_ignores_a_named_non_text_attribute_slot() {
        let mut doc =
            Document::parse(StringEventReader::from_str(r#"<r xml:id="valid"/>"#)).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attr = doc.cursor_attributes(root).next().unwrap();
        let spare = doc.create_element_handle("spare").unwrap();
        let element_data = mem::replace(&mut doc.node_mut(spare).data, NodeData::Document);
        doc.node_mut(attr).data = element_data;
        let name = doc.expanded_name(attr).unwrap();
        doc.id_attributes.push(IdAttribute::Global(name));
        assert!(doc.is_id_attribute(attr));
        assert_eq!(doc.node_text(attr), None);
        assert!(
            doc.build_repaired_id_index(doc.root_handle().as_node())
                .is_empty()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_ignore_a_detached_implicit_namespace() {
        let mut doc = Document::new().unwrap();
        let implicit = doc.node_handle(IMPLICIT_XML_NS);
        doc.node_mut(implicit).parent = None;
        let ranks = doc.local_order_ranks();
        assert_eq!(ranks.rank(implicit.index()), None);
        assert!(ranks.rank(doc.root_handle().as_node().index()).is_some());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture covers each namespace synthesis branch"
    )]
    fn namespace_synthesis_reuses_an_existing_generated_binding() {
        let mut doc = Document::new().unwrap();
        let uri = doc.interner.intern("urn:desired");
        let scope = NamespaceScope::new();
        let mut declarations = vec![SinkNs {
            prefix: Some("p"),
            uri: "urn:wrong",
        }];
        assert_eq!(
            doc.synthesize_namespace(
                Some(uri),
                Some("p"),
                true,
                &scope,
                &mut declarations,
                |_| false
            )
            .unwrap(),
            Some("ns0")
        );
        assert_eq!(declarations.len(), 2);

        let mut none = Vec::new();
        assert_eq!(
            doc.synthesize_namespace(None, None, false, &scope, &mut none, |_| false)
                .unwrap(),
            None
        );
        assert!(none.is_empty());

        let mut inherited_default = NamespaceScope::new();
        inherited_default.extend([(None, "urn:inherited")]);
        let mut no_attribute_namespace = Vec::new();
        assert_eq!(
            doc.synthesize_namespace(
                None,
                None,
                false,
                &inherited_default,
                &mut no_attribute_namespace,
                |_| false,
            )
            .unwrap(),
            None
        );
        assert!(no_attribute_namespace.is_empty());

        let unrelated = [SinkNs {
            prefix: Some("p"),
            uri: "urn:desired",
        }];
        assert_eq!(
            Document::generated_namespace_prefix("urn:desired", &scope, &unrelated),
            Some("ns0")
        );
        let occupied = [
            SinkNs {
                prefix: Some("ns0"),
                uri: "urn:other",
            },
            SinkNs {
                prefix: Some("p"),
                uri: "urn:p",
            },
        ];
        assert_eq!(
            Document::generated_namespace_prefix("urn:new", &scope, &occupied),
            Some("ns1")
        );
        assert!(Document::is_generated_namespace_prefix(Some("ns0")));
        assert!(!Document::is_generated_namespace_prefix(Some("p")));
        assert!(!Document::is_generated_namespace_prefix(None));

        let mut same_uri_other_prefix = vec![SinkNs {
            prefix: Some("q"),
            uri: "urn:desired",
        }];
        assert_eq!(
            doc.synthesize_namespace(
                Some(uri),
                None,
                false,
                &scope,
                &mut same_uri_other_prefix,
                |_| false
            )
            .unwrap(),
            Some("ns0")
        );
        assert_eq!(same_uri_other_prefix.len(), 2);

        let mut conflict_with_same_uri = vec![
            SinkNs {
                prefix: Some("p"),
                uri: "urn:wrong",
            },
            SinkNs {
                prefix: Some("q"),
                uri: "urn:desired",
            },
        ];
        assert_eq!(
            doc.synthesize_namespace(
                Some(uri),
                Some("p"),
                true,
                &scope,
                &mut conflict_with_same_uri,
                |_| false,
            )
            .unwrap(),
            Some("ns0")
        );
        assert_eq!(conflict_with_same_uri.len(), 3);

        let mut serialized = Document::new().unwrap();
        let root = serialized.create_element_handle("r").unwrap();
        serialized.append_child(serialized.root_handle().as_node(), root);
        set_qualified_attribute(&mut serialized, root, Some("urn:attr"), None, "a", "v");
        let xml = serialized.to_xml_string().unwrap();
        assert!(xml.contains(r#"xmlns:ns0="urn:attr""#), "{xml}");
        assert!(xml.contains(r#"ns0:a="v""#), "{xml}");
        assert_eq!(
            doc.synthesize_namespace(
                Some(uri),
                Some("p"),
                true,
                &scope,
                &mut declarations,
                |_| false
            )
            .unwrap(),
            Some("ns0")
        );
        assert_eq!(declarations.len(), 2);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one fixture covers related private navigation boundaries"
    )]
    fn private_navigation_helpers_cover_exact_boundaries() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" a="1"><x/><y xml:id="target"/></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        let x = children[0];
        let y = children[1];
        let attr = doc.cursor_attributes(root).next().unwrap();
        assert_eq!(doc.nodes.len(), 8);
        assert_eq!(
            doc.ancestors_incl(y),
            [doc.root_handle().as_node(), root, y]
        );
        assert_eq!(doc.rank_in_parent(doc.root_handle().as_node()), (0, 0));
        assert_eq!(doc.cursor_prev_sibling(attr), None);
        assert_eq!(
            LegacyNavigator::cursor_element_by_id_in(&doc, root, "target"),
            Some(y)
        );
        assert_eq!(doc.subtree_end(y), doc.nodes.len());
        assert!(doc.members_are_leaves(root));
        assert!(!doc.node_equals_shallow_local(root.storage_index(), x.storage_index()));
        let text = doc.create_text_handle("text").unwrap();
        assert!(!doc.node_equals_shallow_local(root.storage_index(), text.storage_index()));

        let mut visited = Vec::new();
        doc.cursor_for_each_descendant(root, &mut |node| visited.push(node));
        assert_eq!(visited, [x, y]);
        let mut nested = Document::parse(StringEventReader::from_str(
            "<r><x><leaf/></x><outside/></r>",
        ))
        .unwrap();
        let nested_root = nested
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let selected = nested
            .child_elements(nested_root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let leaf = nested
            .child_elements(selected)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let outside = nested
            .child_elements(nested_root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let mut pristine_selected = Vec::new();
        nested.cursor_for_each_descendant(selected, &mut |node| pristine_selected.push(node));
        assert_eq!(pristine_selected, [leaf]);
        let marker = nested.create_element_handle("marker").unwrap();
        nested.append_child(selected, marker);
        let mut selected_nodes = Vec::new();
        nested.cursor_for_each_descendant(selected, &mut |node| selected_nodes.push(node));
        assert_eq!(selected_nodes, [leaf, marker]);
        assert!(!selected_nodes.contains(&outside));
        let mut counted = Vec::new();
        doc.cursor_for_each_descendant_with_attribute_count(
            doc.root_handle().as_node(),
            &mut |node, count| {
                counted.push((node, count));
            },
        );
        assert_eq!(counted.first(), Some(&(root, 1)));
        assert_eq!(counted.last(), Some(&(y, 1)));
        assert_eq!(counted.len(), 3);
        assert_eq!(counted[1], (x, 0));
        let mut root_counts = Vec::new();
        doc.cursor_for_each_descendant_with_attribute_count(root, &mut |node, count| {
            root_counts.push((node, count));
        });
        assert_eq!(root_counts, [(x, 0), (y, 1)]);

        let mut namespaces = Vec::new();
        doc.cursor_for_each_namespace_in_scope(root, &mut |node| namespaces.push(node));
        assert!(
            namespaces
                .iter()
                .any(|&node| doc.namespace_node_name(node) == Some("xml"))
        );

        let missing = doc.interner.get("missing").unwrap_or(Atom::EMPTY);
        assert_eq!(
            doc.descendant_element_handles_named(y, missing, false),
            Some(Vec::new())
        );
        assert_eq!(
            doc.descendant_element_handles_named(attr, missing, false),
            Some(Vec::new())
        );
        assert!(!Document::same_prefix(None, Some("p")));
        assert!(Document::same_prefix(Some("p"), Some("p")));
        assert!(!Document::same_prefix(Some("p"), Some("q")));
        assert!(!Document::same_prefix(Some(""), None));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario verifies index repair and cloned identities"
    )]
    fn rebuilt_indexes_and_clones_preserve_exact_queries() {
        let mut disordered = Document::new().unwrap();
        let b_atom = disordered.interner.intern("b");
        let a_atom = disordered.interner.intern("a");
        let a_node = disordered.create_element_handle("a").unwrap();
        let b_node = disordered.create_element_handle("b").unwrap();
        disordered.append_child(disordered.root_handle().as_node(), a_node);
        disordered.append_child(disordered.root_handle().as_node(), b_node);
        disordered.finalize_parse(false);
        disordered.mutated = false;
        let index = disordered.element_name_rows();
        assert_eq!(
            index.names.iter().map(|entry| entry.0).collect::<Vec<_>>(),
            [b_atom, a_atom]
        );
        assert_eq!(
            disordered.descendant_element_handles_named(
                disordered.root_handle().as_node(),
                a_atom,
                false
            ),
            Some(vec![a_node])
        );
        assert_eq!(
            disordered.descendant_element_handles_named(
                disordered.root_handle().as_node(),
                b_atom,
                false
            ),
            Some(vec![b_node])
        );

        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:id="root"><a/><a xml:id="child"/></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        doc.elem_name_index.take();
        doc.finalize_parse(false);
        assert!(doc.has_element_name_index());
        let a_name = doc.expanded_name(a).unwrap().local;
        assert_eq!(
            doc.descendant_element_handles_named(root, a_name, false)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            doc.descendant_element_handles_named(root, a_name, false)
                .unwrap(),
            doc.child_elements(root)
                .map(|element| element.as_node().handle())
                .collect::<Vec<_>>()
        );
        doc.id_index = None;
        doc.build_id_index();
        assert_eq!(
            doc.element_by_id("root")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert!(
            doc.element_by_id("child")
                .map(|element| element.as_node().handle())
                .is_some()
        );

        let mut no_ids = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        no_ids.id_index = None;
        no_ids.build_id_index();
        assert!(no_ids.id_index.as_ref().is_some_and(Vec::is_empty));

        let duplicates = Document::parse(StringEventReader::from_str(
            r#"<r><a xml:id="same"/><c xml:id="z"/><b xml:id="same"/><d xml:id="m"/></r>"#,
        ))
        .unwrap();
        let children: Vec<_> = duplicates
            .child_elements(
                duplicates
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(indexed_ids(&duplicates, "same"), [children[0], children[2]]);
        assert_eq!(indexed_ids(&duplicates, "z"), [children[1]]);
        assert_eq!(indexed_ids(&duplicates, "m"), [children[3]]);
        assert_eq!(indexed_ids(&duplicates, "sam"), []);

        let declared = Document::parse(StringEventReader::from_str(
            r#"<!DOCTYPE r [<!ATTLIST a code ID #IMPLIED>]><r><a code="declared"/></r>"#,
        ))
        .unwrap();
        assert!(
            declared
                .element_by_id("declared")
                .map(|element| element.as_node().handle())
                .is_some()
        );
        assert!(
            declared
                .id_index
                .as_ref()
                .is_some_and(|index| !index.is_empty())
        );
        assert_eq!(
            indexed_ids(&declared, "declared"),
            [declared
                .element_by_id("declared")
                .unwrap()
                .as_node()
                .handle()]
        );

        let clone = doc.clone_deep().unwrap();
        let root = clone.remap_cloned_handle(&doc, root);
        assert_eq!(
            clone
                .element_by_id("root")
                .map(|element| element.as_node().handle()),
            Some(root)
        );
        assert_eq!(
            clone.descendant_element_handles_named(root, a_name, false),
            None
        );
        assert_eq!(
            clone
                .cursor_descendants(root)
                .filter(|&node| clone.local_name(node) == Some("a"))
                .count(),
            2
        );

        let mut host = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
        let appended = host
            .append_document(&doc)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        assert!(host.elem_name_index.get().is_none());
        assert!(host.child_attribute_counts.is_none());
        assert_eq!(
            host.element_by_id_in(appended, "root")
                .map(|element| element.as_node().handle())
                .map(|node| host.local_name(node)),
            Some(Some("r"))
        );

        {
            let mut parser = crate::dom::ByteParser::new().unwrap();
            assert!(parser.push("<r><a/></r>").unwrap().next_item().is_none());
            let mut completion = parser.finish().unwrap();
            let crate::dom::ParserItem::Complete(streamed) =
                completion.next_item().unwrap().unwrap()
            else {
                unreachable!("no resources requested");
            };
            assert!(streamed.has_element_name_index());
            assert!(streamed.child_order.is_some());
            assert!(streamed.child_attribute_counts.is_some());
            assert!(streamed.parsed_validated);
        }
    }

    #[test]
    fn only_parser_checked_events_enable_unchecked_serialization() {
        fn complete(parser: crate::dom::EventParser) -> Document {
            let crate::dom::ParserItem::Complete(doc) =
                parser.finish().unwrap().next_item().unwrap().unwrap()
            else {
                unreachable!("inclusion is disabled");
            };
            doc
        }

        let strict = crate::reader::ReaderOptions::default();
        for (input, options, checked) in [
            ("<r>t</r>", strict, true),
            ("<?xml version='1.1'?><r>t</r>", strict, false),
            ("<r>t</r>", strict.with_recover(true), false),
        ] {
            let parsed =
                Document::parse(StringEventReader::from_str_with_options(input, &options)).unwrap();
            assert_eq!(parsed.parsed_validated, checked, "{input}");
            let reimported = Document::parse(parsed.events()).unwrap();
            assert!(!reimported.parsed_validated, "{input}");

            let mut forwarded = crate::dom::EventParser::new().unwrap();
            let mut substituted = crate::dom::EventParser::new().unwrap();
            let mut reader = StringEventReader::from_str_with_options(input, &options);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                forwarded.push(&event).unwrap();
                if matches!(event.kind(), crate::model::EventKind::Text(_)) {
                    substituted
                        .push(&crate::model::XmlEvent::text("t"))
                        .unwrap();
                } else {
                    substituted.push(&event).unwrap();
                }
            }
            assert_eq!(complete(forwarded).parsed_validated, checked, "{input}");
            assert!(!complete(substituted).parsed_validated, "{input}");
        }
    }

    #[test]
    fn removing_the_last_typed_annotation_removes_its_node_bucket() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        doc.add_annotation(root, 7_u32);
        assert_eq!(doc.annotation::<u32>(root), Some(&7));
        assert_eq!(doc.remove_annotation::<u32>(root), Some(7));
        assert_eq!(doc.annotation::<u32>(root), None);
        assert!(!doc.annotations.contains_key(&root.storage_index()));
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one mutation fixture verifies all related link and cache transitions"
    )]
    fn mutation_entry_points_cover_reparenting_and_in_place_updates() {
        let mut inserted = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let root = inserted
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let b = inserted
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let c = inserted.create_element_handle("c").unwrap();
        inserted.insert_before(b, c);
        assert!(!inserted.doc_order_intact);
        assert_eq!(inserted.document_order(c, b), Ordering::Less);
        assert_eq!(inserted.revision(), 1);

        let mut inserted_after =
            Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let root_after = inserted_after
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a_after = inserted_after
            .child_elements(root_after)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let c_after = inserted_after.create_element_handle("c").unwrap();
        inserted_after.insert_after(a_after, c_after);
        assert!(!inserted_after.doc_order_intact);
        assert_eq!(
            inserted_after.document_order(a_after, c_after),
            Ordering::Less
        );
        assert_eq!(inserted_after.revision(), 1);

        let mut doc = Document::parse(StringEventReader::from_str(
            "<r><left><x/><y/></left><right/></r>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut top = doc
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let left = top.next().unwrap();
        let right = top.next().unwrap();
        drop(top);
        let x = doc
            .child_elements(left)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let revision = doc.revision();
        doc.append_child(right, x);
        assert_eq!(doc.child_elements(left).count(), 1);
        assert_eq!(doc.cursor_children(right).collect::<Vec<_>>(), [x]);
        assert_eq!(doc.cursor_prev_sibling(x), None);
        assert_eq!(doc.cursor_next_sibling(x), None);
        assert_eq!(doc.revision(), revision + 1);
        assert!(doc.mutated);
        assert!(!doc.doc_order_intact);
        assert_eq!(doc.document_order(right, x), Ordering::Less);

        let empty = doc.create_element_handle("empty").unwrap();
        doc.append_child(root, empty);
        let only = doc.create_element_handle("only").unwrap();
        doc.prepend_child(empty, only);
        assert_eq!(
            doc.node(empty)
                .first_child
                .map(|index| doc.handle_from_index(index)),
            Some(only)
        );
        assert_eq!(
            doc.node(empty)
                .last_child
                .map(|index| doc.handle_from_index(index)),
            Some(only)
        );

        set_qualified_attribute(
            &mut doc,
            right,
            Some("urn:one"),
            Some("old"),
            "value",
            "before",
        );
        let count = doc.attribute_count(right);
        set_qualified_attribute(
            &mut doc,
            right,
            Some("urn:one"),
            Some("new"),
            "value",
            "after",
        );
        assert_eq!(doc.attribute_count(right), count);
        let attr = doc.cursor_attributes(right).next().unwrap();
        assert_eq!(doc.cursor_parent(attr), Some(right));
        assert_eq!(doc.namespace_uri(attr), Some("urn:one"));
        assert_eq!(
            doc.qname(attr)
                .and_then(|name| name.prefix)
                .map(|prefix| doc.interner.resolve(prefix)),
            Some("new")
        );
        assert_eq!(doc.node_text(attr), Some("after"));

        let revision = doc.revision();
        doc.set_attribute(right, "first", "1").unwrap();
        assert_eq!(doc.revision(), revision + 1);
        doc.set_attribute(right, "target", "before").unwrap();
        doc.set_attribute(right, "target", "after").unwrap();
        assert_eq!(
            doc.cursor_attributes(right)
                .find(|&node| doc.local_name(node) == Some("target"))
                .and_then(|node| doc.node_text(node)),
            Some("after")
        );

        let text = doc.create_text_handle("old").unwrap();
        doc.append_child(right, text);
        doc.parsed_validated = true;
        doc.set_typed(text, "new").unwrap();
        assert!(!doc.parsed_validated);
        assert_eq!(doc.node_text(text), Some("new"));

        let multi = doc.create_element_handle("multi").unwrap();
        doc.append_child(root, multi);
        let first = doc.create_element_handle("first").unwrap();
        let second = doc.create_element_handle("second").unwrap();
        doc.append_child(multi, first);
        doc.append_child(multi, second);
        let text = doc.set_element_text(multi, "only").unwrap();
        assert_eq!(doc.cursor_children(multi).collect::<Vec<_>>(), [text]);
        assert_eq!(doc.node_text(text), Some("only"));

        let mut ids = Document::parse(StringEventReader::from_str(r#"<r xml:id="old"/>"#)).unwrap();
        let root = ids
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attr = ids.cursor_attributes(root).next().unwrap();
        let renamed = ids.interner.intern("renamed");
        ids.rename(attr, ExpandedName::no_namespace(renamed));
        assert_eq!(ids.local_name(attr), Some("renamed"));
        assert_eq!(
            ids.qname(attr).map(|name| ids.interner.resolve(name.local)),
            Some("renamed")
        );
        assert_eq!(
            ids.element_by_id("old")
                .map(|element| element.as_node().handle()),
            None
        );
        let element = ids.create_element_handle("before").unwrap();
        ids.append_child(root, element);
        ids.finalize_parse(false);
        let after = ids.interner.intern("after");
        ids.rename(element, ExpandedName::no_namespace(after));
        assert_eq!(ids.local_name(element), Some("after"));
        assert!(ids.elem_name_index.get().is_none());

        let mut attrs =
            Document::parse(StringEventReader::from_str("<r a='old' b='keep'/>")).unwrap();
        let attrs_root = attrs
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        attrs.set_attribute(attrs_root, "a", "new").unwrap();
        assert!(!attrs.parsed_validated);
        assert_eq!(attrs.attribute_count(attrs_root), 2);
        assert_eq!(
            attrs
                .cursor_attributes(attrs_root)
                .find(|&node| attrs.local_name(node) == Some("a"))
                .and_then(|node| attrs.node_text(node)),
            Some("new")
        );

        let revision = attrs.revision();
        assert!(attrs.remove_attribute(attrs_root, "a").is_some());
        assert_eq!(attrs.revision(), revision + 1);
        assert_eq!(attrs.attribute_count(attrs_root), 1);
        assert!(attrs.remove_attribute(attrs_root, "b").is_some());
        assert_eq!(attrs.attribute_count(attrs_root), 0);
        let mut remove_later =
            Document::parse(StringEventReader::from_str("<r a='1' b='2'/>")).unwrap();
        let remove_root = remove_later
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let removed = remove_later.remove_attribute(remove_root, "b").unwrap();
        assert_eq!(remove_later.cursor_parent(removed), None);
        assert_eq!(remove_later.attribute_count(remove_root), 1);
        assert_eq!(
            remove_later.local_name(remove_later.cursor_attributes(remove_root).next().unwrap()),
            Some("a")
        );

        let mut fresh_attribute = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let fresh_root = fresh_attribute
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        fresh_attribute
            .set_attribute(fresh_root, "new", "value")
            .unwrap();
        assert_eq!(fresh_attribute.revision(), 1);
        assert!(!fresh_attribute.doc_order_intact);
        assert_eq!(
            fresh_attribute.cursor_parent(
                fresh_attribute
                    .cursor_attributes(fresh_root)
                    .next()
                    .unwrap()
            ),
            Some(fresh_root)
        );

        let mut qualified_update = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:q="urn:q" plain="0" q:value="old"/>"#,
        ))
        .unwrap();
        let qualified_root = qualified_update
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        set_qualified_attribute(
            &mut qualified_update,
            qualified_root,
            Some("urn:q"),
            Some("p"),
            "value",
            "new",
        );
        assert!(!qualified_update.parsed_validated);
        assert_eq!(qualified_update.attribute_count(qualified_root), 2);
        let updated = qualified_update
            .cursor_attributes(qualified_root)
            .find(|&node| qualified_update.namespace_uri(node) == Some("urn:q"))
            .unwrap();
        assert_eq!(qualified_update.node_text(updated), Some("new"));
        assert_eq!(
            qualified_update
                .qname(updated)
                .and_then(|name| name.prefix)
                .map(|prefix| qualified_update.interner.resolve(prefix)),
            Some("p")
        );
        let mut qualified_id =
            Document::parse(StringEventReader::from_str(r#"<r xml:id="old"/>"#)).unwrap();
        let id_root = qualified_id
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        set_qualified_attribute(
            &mut qualified_id,
            id_root,
            Some(XML_NS_URI),
            Some("xml"),
            "id",
            "new",
        );
        assert_eq!(
            qualified_id
                .element_by_id("old")
                .map(|element| element.as_node().handle()),
            None
        );
        assert_eq!(
            qualified_id
                .element_by_id("new")
                .map(|element| element.as_node().handle()),
            Some(id_root)
        );

        let mut qualified_new =
            Document::parse(StringEventReader::from_str("<r><child/></r>")).unwrap();
        let qualified_root = qualified_new
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let child = qualified_new
            .child_elements(qualified_root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        set_qualified_attribute(
            &mut qualified_new,
            qualified_root,
            Some("urn:new"),
            Some("n"),
            "a",
            "v",
        );
        let attr = qualified_new
            .cursor_attributes(qualified_root)
            .next()
            .unwrap();
        assert_eq!(qualified_new.cursor_parent(attr), Some(qualified_root));
        assert!(!qualified_new.doc_order_intact);
        assert_eq!(qualified_new.document_order(attr, child), Ordering::Less);

        let mut namespace_doc =
            Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:p"/>"#)).unwrap();
        let root = namespace_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let namespace = namespace_doc.cursor_namespaces(root).next().unwrap();
        namespace_doc.detach(namespace);
        assert_eq!(namespace_doc.cursor_namespaces(root).count(), 0);
        assert_eq!(namespace_doc.cursor_parent(namespace), None);

        let revision = attrs.revision();
        let sink = attrs.append_sink(attrs_root);
        drop(sink);
        assert_eq!(attrs.revision(), revision + 1);
        assert!(attrs.mutated);
        assert!(!attrs.doc_order_intact);
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_track_reparenting_namespaces_detached_nodes_and_appended_trees() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><a/><b x="1"><c/></b></r>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc
            .child_elements(r)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let b = doc
            .child_elements(r)
            .map(|element| element.as_node().handle())
            .last()
            .unwrap();
        assert_eq!(doc.document_order(a, b), Ordering::Less);
        assert!(doc.order_ranks.read().unwrap().is_none());
        doc.insert_before(a, b);
        assert_cached_order_matches_structure(&doc);
        assert!(doc.order_ranks.read().unwrap().is_some());

        doc.materialize_namespace_nodes().unwrap();
        assert!(doc.order_ranks.read().unwrap().is_some());
        assert_cached_order_matches_structure(&doc);
        doc.set_attribute(a, "new", "value").unwrap();
        assert_cached_order_matches_structure(&doc);

        doc.detach(b);
        assert_cached_order_matches_structure(&doc);
        let detached = doc.create_element_handle("detached").unwrap();
        assert_cached_order_matches_structure(&doc);
        let child = doc.create_element_handle("leaf").unwrap();
        doc.append_child(detached, child);
        assert_cached_order_matches_structure(&doc);

        let mut other =
            Document::parse(StringEventReader::from_str("<other><child/></other>")).unwrap();
        other.materialize_namespace_nodes().unwrap();
        let _ = doc
            .append_document(&other)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        assert_cached_order_matches_structure(&doc);
        assert_cached_order_matches_structure(&doc.clone_deep().unwrap());
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_survive_inserts_detaches_and_namespace_materialization() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><a/><b x="1"><c/></b><d p:y="2"/></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let [a, b, d]: [_; 3] = doc
            .cursor_children(root)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let c = doc.cursor_children(b).next().unwrap();
        let ranked = |doc: &Document| doc.order_ranks.read().unwrap().is_some();

        doc.materialize_namespace_nodes().unwrap();
        assert_cached_order_matches_structure(&doc);
        let scope = doc.cursor_namespaces_in_scope(b);
        let len = doc.nodes.len();
        doc.materialize_namespace_nodes().unwrap();
        assert!(ranked(&doc));
        assert_eq!(doc.nodes.len(), len);
        assert_eq!(doc.cursor_namespaces_in_scope(b), scope);

        let front = doc.create_element_handle("front").unwrap();
        doc.prepend_child(root, front);
        assert!(ranked(&doc));
        assert!(scope.iter().all(|&node| doc.cursor_parent(node).is_none()));
        let before_front = doc.create_element_handle("before-front").unwrap();
        doc.insert_before(front, before_front);
        let middle = doc.create_element_handle("middle").unwrap();
        doc.insert_after(a, middle);
        let tail = doc.create_element_handle("tail").unwrap();
        doc.append_child(root, tail);
        let inner_tail = doc.create_element_handle("inner-tail").unwrap();
        doc.append_child(b, inner_tail);
        assert!(ranked(&doc));
        assert_cached_order_matches_structure(&doc);

        doc.insert_before(a, d);
        doc.append_child(c, b);
        assert!(ranked(&doc));
        doc.append_child(a, b);
        doc.detach(c);
        assert!(ranked(&doc));
        assert_cached_order_matches_structure(&doc);

        doc.materialize_namespace_nodes().unwrap();
        assert!(ranked(&doc));
        assert_eq!(doc.cursor_namespaces_in_scope(b), scope);
        assert!(scope.iter().all(|&node| doc.cursor_parent(node) == Some(b)));
        assert_cached_order_matches_structure(&doc);
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_survive_repeated_front_inserts_and_materializations() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><a/><b/></r>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        assert_cached_order_matches_structure(&doc);
        for _ in 0..32 {
            let len = doc.nodes.len();
            let first = doc.cursor_children(r).next().unwrap();
            let inserted = doc.create_element_handle("inserted").unwrap();
            doc.insert_before(first, inserted);
            doc.materialize_namespace_nodes().unwrap();
            assert!(doc.order_ranks.read().unwrap().is_some());
            // The new element and its `p` and `xml` namespace nodes; the others reuse theirs.
            assert_eq!(doc.nodes.len(), len + 3);
        }
        assert_cached_order_matches_structure(&doc);
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_unrank_a_tree_inserted_into_a_detached_fragment() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let fragment = doc.create_element_handle("fragment").unwrap();
        let leaf = doc.create_element_handle("leaf").unwrap();
        doc.append_child(fragment, leaf);
        assert_cached_order_matches_structure(&doc);
        let a = doc.cursor_children(r).next().unwrap();
        doc.append_child(fragment, a);
        doc.insert_before(leaf, r);
        assert!(doc.order_ranks.read().unwrap().is_some());
        assert_cached_order_matches_structure(&doc);
    }

    #[cfg(feature = "std")]
    #[test]
    fn order_ranks_are_shared_safely_between_readers() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc
            .child_elements(r)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let b = doc
            .child_elements(r)
            .map(|element| element.as_node().handle())
            .last()
            .unwrap();
        doc.insert_before(a, b);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..32 {
                        assert_eq!(doc.document_order(b, a), Ordering::Less);
                    }
                });
            }
        });
    }

    #[test]
    fn element_name_index_compacts_descending_preinterned_names() {
        use core::fmt::Write;

        let mut source = String::from("<root>");
        for number in (0..1_024).chain((0..1_024).rev()) {
            write!(source, "<name-{number:04}/>").unwrap();
        }
        source.push_str("</root>");
        let doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let index = doc.build_element_name_rows();
        assert_eq!(index.names.len(), 1_025);
        assert!(index.names.windows(2).all(|names| names[0].0 < names[1].0));
        for number in 0..1_024 {
            let name = doc.interner.get(format!("name-{number:04}")).unwrap();
            let ids = index.named(name);
            assert_eq!(ids.len(), 2);
            assert!(ids[0].get() < ids[1].get());
        }
    }

    #[test]
    fn write_element_open_is_a_noop_for_a_non_element_node() {
        let doc = Document::parse(StringEventReader::from_str("<r>text</r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let text = doc.cursor_children(root).next().unwrap();
        assert_eq!(doc.kind(text), NodeKind::Text);
        let mut writer = crate::writer::PushWriter::new();
        let mut scope = NamespaceScope::new();
        let mut attrs = Vec::new();
        let mut ns = Vec::new();
        let (prefix, local, pushed) = doc
            .write_element_open(text, &mut writer, &mut scope, &mut attrs, &mut ns)
            .unwrap();
        assert_eq!((prefix, local, pushed), (None, "", 0));
        assert_eq!(scope.len(), 0);
    }

    #[test]
    fn long_text_values_share_the_arena_and_compact_after_rewrites() {
        let original = "a".repeat(4_096);
        let replacement = "b".repeat(4_096);
        let mut doc = Document::new().unwrap();
        let text = doc.create_text_handle(&original).unwrap();
        doc.append_child(doc.root_handle().as_node(), text);
        assert_eq!(doc.node_text(text), Some(original.as_str()));

        for _ in 0..64 {
            doc.set_typed(text, &replacement).unwrap();
            doc.set_typed(text, &original).unwrap();
        }
        assert_eq!(doc.node_text(text), Some(original.as_str()));
        assert!(
            doc.text_arena.len() < 128 * 1024,
            "garbage threshold must bound repeated rewrites"
        );

        doc.shrink_to_fit();
        assert_eq!(doc.text_garbage, 0);
        assert_eq!(doc.text_arena.len(), original.len());
        assert_eq!(doc.node_text(text), Some(original.as_str()));
    }

    #[test]
    fn appending_to_a_non_tail_text_span_rehomes_the_value() {
        let mut doc = Document::new().unwrap();
        let first = doc.create_text_handle("a").unwrap();
        doc.append_child(doc.root_handle().as_node(), first);
        let second = doc.create_text_handle("tail").unwrap();

        assert!(
            doc.coalesce_into_last_char_data(doc.root_handle().as_node(), "b")
                .unwrap()
        );

        assert_eq!(doc.node_text(first), Some("ab"));
        assert_eq!(doc.node_text(second), Some("tail"));

        let mut direct = Document::new().unwrap();
        let _prefix = direct.store_text("zz").unwrap();
        let target = direct.store_text("abc").unwrap();
        let _tail = direct.store_text("x").unwrap();
        direct.append_text(target, "!").unwrap();
        assert_eq!(direct.text_value(target), "abc!");
    }

    #[test]
    fn compaction_rewrites_every_live_text_offset() {
        let mut doc = Document::new().unwrap();
        let first = doc.store_text("first").unwrap();
        let second = doc.store_text("second").unwrap();
        doc.replace_text(first, "updated").unwrap();
        doc.compact_text_arena(true);
        assert_eq!(doc.text_value(first), "updated");
        assert_eq!(doc.text_value(second), "second");
        assert_eq!(doc.text_garbage, 0);
    }

    #[test]
    fn clone_and_append_copy_text_values_between_arenas() {
        let xml = format!(
            r#"<root long="{}"><![CDATA[{}]]><!--{}--></root>"#,
            "a".repeat(128),
            "b".repeat(128),
            "c".repeat(128)
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(doc.clone_deep().unwrap().to_xml_string().unwrap(), xml);

        let mut host = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
        let copied = host
            .append_document(&doc)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        assert_eq!(host.resolve(copied).unwrap().to_xml_string().unwrap(), xml);
    }

    #[test]
    fn append_child_falls_back_to_the_ancestor_walk_for_a_corrupted_attribute() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut kids = doc.cursor_children(r);
        let a = kids.next().unwrap();
        let b = kids.next().unwrap();
        drop(kids);
        doc.set_attribute(a, "x", "1").unwrap();
        let attr = doc.cursor_attributes(a).next().unwrap();
        // Corrupt the invariant that attribute nodes are always childless: `members_are_leaves`
        // must detect the (illegal) child and return false, so `is_inclusive_ancestor` falls back
        // to the O(depth) ancestor walk instead of the leaf shortcut. `a` is not an ancestor of `b`
        // on that walk, so no cycle is reported.
        let ghost = doc.create_text_handle("ghost").unwrap();
        doc.node_mut(ghost).parent = Some(attr.storage_index());
        doc.node_mut(attr).first_child = Some(ghost.storage_index());
        assert!(!doc.members_are_leaves(a));
        doc.append_child(b, a);
        assert_eq!(doc.cursor_parent(a), Some(b));
    }

    #[test]
    fn append_child_falls_back_to_the_ancestor_walk_for_a_corrupted_namespace_node() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r><a xmlns:x="urn:x" xmlns:y="urn:y"/><b/></r>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut kids = doc.cursor_children(r);
        let a = kids.next().unwrap();
        let b = kids.next().unwrap();
        drop(kids);
        let mut nss = doc.cursor_namespaces(a);
        let _ns_x = nss.next().unwrap();
        let ns_y = nss.next().unwrap();
        drop(nss);
        // `a` has no attributes (the first loop in `members_are_leaves` sees an empty chain and
        // passes cleanly). Its namespace chain has two entries: `ns_x` is left untouched so the
        // second loop's `first_child.is_some()` check is false and the loop advances to `ns_y`,
        // which is corrupted with an illegal child, forcing `return false`. This exercises both
        // the "advance to next namespace" fall-through and the "found a non-leaf" return, so
        // `is_inclusive_ancestor` falls back to the O(depth) ancestor walk instead of the leaf
        // shortcut. `a` is not an ancestor of `b` on that walk, so no cycle is reported.
        let ghost = doc.create_text_handle("ghost").unwrap();
        doc.node_mut(ghost).parent = Some(ns_y.storage_index());
        doc.node_mut(ns_y).first_child = Some(ghost.storage_index());
        assert!(!doc.members_are_leaves(a));
        doc.append_child(b, a);
        assert_eq!(doc.cursor_parent(a), Some(b));
    }

    #[test]
    fn prefix_for_namespace_falls_back_to_xml_when_explicit_binding_is_overridden() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let xml_prefix = doc.interner.intern("xml");
        let wrong_uri = doc.interner.intern("urn:wrong");
        // A namespace node built directly (bypassing the parser's well-formedness check that
        // rejects an `xmlns:xml` redeclaration to a non-canonical URI) that shadows the implicit
        // `xml` binding: `namespaces_in_scope` reports only this entry for the `xml` prefix, so the
        // loop in `prefix_for_namespace` never matches the true XML namespace URI and the function
        // must fall back to its unconditional `Some("xml")`.
        let wrong_xml_ns = doc
            .alloc(NodeData::Namespace {
                prefix: Some(xml_prefix),
                uri: wrong_uri,
            })
            .unwrap();
        doc.node_mut(wrong_xml_ns).parent = Some(r.storage_index());
        doc.node_mut(r).first_ns = Some(wrong_xml_ns.storage_index());
        assert_eq!(
            doc.resolve(r)
                .unwrap()
                .as_element()
                .unwrap()
                .prefix_for_namespace("http://www.w3.org/XML/1998/namespace"),
            Some("xml")
        );
    }

    #[test]
    fn materialize_namespace_nodes_skips_explicit_xml_declarations_and_non_namespace_links() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let xml_prefix = doc.interner.intern("xml");
        let xml_uri = doc.interner.intern("http://www.w3.org/XML/1998/namespace");
        // An explicit `xmlns:xml="..."` declaration node: the loop must skip it (it is implicit
        // and always re-appended at the end), not push a duplicate `xml` binding.
        let explicit_xml_ns = doc
            .alloc(NodeData::Namespace {
                prefix: Some(xml_prefix),
                uri: xml_uri,
            })
            .unwrap();
        doc.node_mut(explicit_xml_ns).parent = Some(r.storage_index());
        // A non-namespace node spliced into the `first_ns` chain: `namespace_binding` returns
        // `None` for it, so the loop must skip it rather than panicking.
        let bogus = doc.create_text_handle("bogus").unwrap();
        doc.node_mut(bogus).next = Some(explicit_xml_ns.storage_index());
        doc.node_mut(r).first_ns = Some(bogus.storage_index());

        let mut before = Vec::new();
        doc.cursor_for_each_namespace_in_scope(r, &mut |node| before.push(node));
        assert_eq!(
            before
                .iter()
                .filter(|&&node| doc.namespace_node_name(node) == Some("xml"))
                .count(),
            1
        );

        doc.materialize_namespace_nodes().unwrap();

        let scope = doc.cursor_namespaces_in_scope(r);
        assert_eq!(
            scope.len(),
            1,
            "only the single implicit `xml` binding is in scope, not a duplicate"
        );
        assert_eq!(doc.namespace_node_name(scope[0]), Some("xml"));
        assert_eq!(
            doc.namespace_binding(scope[0]),
            Some((Some(xml_prefix), xml_uri))
        );
    }

    #[test]
    fn materialized_namespace_scopes_restore_shadowed_bindings() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="outer"><inner xmlns:p="inner"><leaf/></inner><after/></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut children = doc
            .child_elements(root)
            .map(|element| element.as_node().handle());
        let inner = children.next().unwrap();
        let after = children.next().unwrap();
        drop(children);
        let leaf = doc
            .child_elements(inner)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        doc.materialize_namespace_nodes().unwrap();

        for (element, expected) in [
            (root, "outer"),
            (inner, "inner"),
            (leaf, "inner"),
            (after, "outer"),
        ] {
            let scope = doc.cursor_namespaces_in_scope(element);
            assert!(
                scope
                    .iter()
                    .all(|&node| doc.cursor_parent(node) == Some(element))
            );
            let p = scope
                .iter()
                .copied()
                .find(|&node| doc.namespace_node_name(node) == Some("p"))
                .unwrap();
            assert_eq!(doc.string_value(p), expected);
            assert_eq!(
                scope
                    .iter()
                    .filter(|&&node| doc.namespace_node_name(node) == Some("xml"))
                    .count(),
                1
            );
        }
        assert!(!doc.mutated);
        assert!(!doc.doc_order_intact);
    }

    #[test]
    fn is_descendant_or_self_walks_ancestors() {
        let doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc.cursor_children(r).next().unwrap();
        assert!(doc.is_descendant_or_self(a, r));
        assert!(doc.is_descendant_or_self(r, r));
        assert!(!doc.is_descendant_or_self(r, a));
    }

    #[test]
    fn node_ordinal_is_a_distinct_per_node_discriminator() {
        let doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc.cursor_children(r).next().unwrap();
        // Ordinals must uniquely discriminate nodes (they back generate-id()); a constant would
        // collapse distinct nodes onto the same id.
        assert_ne!(doc.node_ordinal(r), doc.node_ordinal(a));
        assert_eq!(doc.node_ordinal(a), a.index());
    }

    #[test]
    fn is_id_attribute_recognises_only_xml_id_and_declared_ids() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:id="v" xml:lang="en" plain="w"/>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attrs: Vec<_> = doc.cursor_attributes(r).collect();
        let find = |local: &str, ns: Option<&str>| {
            attrs
                .iter()
                .copied()
                .find(|&a| {
                    doc.local_name(a) == Some(local)
                        && doc.expanded_name(a).and_then(|e| e.namespace)
                            == ns.map(|u| doc.interner().get(u).unwrap())
                })
                .unwrap()
        };
        let xml_id = find("id", Some("http://www.w3.org/XML/1998/namespace"));
        let xml_lang = find("lang", Some("http://www.w3.org/XML/1998/namespace"));
        let plain = find("plain", None);
        assert!(doc.is_id_attribute(xml_id));
        // An xml-namespace attribute that is not `id` is not an id attribute (kills `&&`->`||`).
        assert!(!doc.is_id_attribute(xml_lang));
        assert!(!doc.is_id_attribute(plain));
    }

    #[test]
    fn many_repeated_scoped_id_declarations_keep_one_entry_and_their_prefixes() {
        use core::fmt::Write as _;
        fn assert_ids(source: &(impl crate::dom::Navigator + ?Sized)) {
            use crate::dom::NavigatorExt as _;
            for n in 0..40 {
                let plain = source.element_by_id(&format!("plain{n}")).unwrap();
                assert_eq!(format!("{}", plain.qname()), format!("e{n}"));
                let prefixed = source.element_by_id(&format!("prefixed{n}")).unwrap();
                assert_eq!(format!("{}", prefixed.qname()), format!("p:e{n}"));
                assert!(source.element_by_id(&format!("other{n}")).is_none());
            }
        }

        let mut subset = String::new();
        let mut body = String::new();
        for n in 0..40 {
            for _ in 0..2 {
                write!(
                    subset,
                    "<!ATTLIST e{n} code ID #IMPLIED><!ATTLIST p:e{n} p:code ID #IMPLIED>"
                )
                .unwrap();
            }
            write!(
                body,
                "<e{n} code='plain{n}'/><p:e{n} p:code='prefixed{n}'/><q:e{n} p:code='other{n}'/>"
            )
            .unwrap();
        }
        let xml =
            format!(r#"<!DOCTYPE r [{subset}]><r xmlns:p="urn:p" xmlns:q="urn:p">{body}</r>"#);
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(doc.id_attributes.len(), 80);
        for n in 0..40 {
            doc.declare_id_attribute(None, format!("g{n}")).unwrap();
            doc.declare_id_attribute(None, format!("g{n}")).unwrap();
        }
        assert_eq!(doc.id_attributes.len(), 120);
        assert_ids(&doc);
        #[cfg(feature = "readonly-dom")]
        assert_ids(&crate::dom::ReadOnlyDocument::from_document(&doc).unwrap());
        let root = doc.document_element_handle().unwrap();
        doc.edit_element(root)
            .unwrap()
            .set_attribute("edited", "yes")
            .unwrap();
        assert_ids(&doc);
    }

    #[test]
    fn scoped_id_declaration_matches_an_element_name_interned_after_many_others() {
        use core::fmt::Write as _;
        fn assert_ids(source: &(impl crate::dom::Navigator + ?Sized)) {
            use crate::dom::NavigatorExt as _;
            let late = source.element_by_id("late").unwrap();
            assert_eq!(format!("{}", late.qname()), "p:late");
            assert!(source.element_by_id("unprefixed").is_none());
            assert!(source.element_by_id("other").is_none());
        }

        let mut body = String::new();
        for n in 0..3000 {
            write!(body, "<f{n}/>").unwrap();
        }
        let xml = format!(
            r#"<!DOCTYPE r [<!ATTLIST p:late p:code ID #IMPLIED>]><r xmlns:p="urn:p" xmlns:q="urn:p">{body}<p:late p:code="late"/><late p:code="unprefixed"/><q:late p:code="other"/></r>"#
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert!(doc.interner.get("late").unwrap().index() > 3000);
        assert_ids(&doc);
        #[cfg(feature = "readonly-dom")]
        assert_ids(&crate::dom::ReadOnlyDocument::from_document(&doc).unwrap());
    }

    #[test]
    fn rank_in_parent_orders_namespaces_then_attributes_then_children() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="u" xmlns:q="v" a="1" b="2"><x/><y/></r>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ns: Vec<_> = doc.cursor_namespaces(r).collect();
        assert_eq!(doc.rank_in_parent(ns[0]), (0, 0));
        assert_eq!(doc.rank_in_parent(ns[1]), (0, 1));
        let attrs: Vec<_> = doc.cursor_attributes(r).collect();
        assert_eq!(doc.rank_in_parent(attrs[0]), (1, 0));
        assert_eq!(doc.rank_in_parent(attrs[1]), (1, 1));
        let kids: Vec<_> = doc.cursor_children(r).collect();
        assert_eq!(doc.rank_in_parent(kids[0]), (2, 0));
        assert_eq!(doc.rank_in_parent(kids[1]), (2, 1));
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn node_count_reports_the_arena_size() {
        let doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        assert!(doc.arena_len() > 3);
    }

    #[test]
    fn id_indexes_ignore_detached_and_wrong_axis_nodes() {
        let mut doc =
            Document::parse(StringEventReader::from_str(r#"<r xml:id="live"/>"#)).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let id = doc.cursor_attributes(r).next().unwrap();

        doc.detach(id);
        doc.build_id_index();
        assert_eq!(
            doc.element_by_id("live")
                .map(|element| element.as_node().handle()),
            None
        );

        let child = doc.create_element_handle("child").unwrap();
        doc.append_child(r, child);
        let not_an_attribute = doc.create_element_handle("not-an-attribute").unwrap();
        doc.node_mut(child).first_attr = Some(not_an_attribute.storage_index());
        assert_eq!(doc.find_id_from(r, "not-an-attribute"), None);

        let text = doc.create_text_handle("not-an-id").unwrap();
        assert!(!doc.is_id_attribute(text));
        doc.node_mut(child).first_attr = Some(text.storage_index());
        assert_eq!(doc.find_id_from(r, "not-an-id"), None);
    }

    #[cfg(feature = "std")]
    #[test]
    fn repaired_id_index_is_thresholded_and_invalidated_by_value_changes() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE root [<!ATTLIST item ref ID #IMPLIED>]><root>\
             <item ordinary=\"x\" ref=\"i0\"/><item ordinary=\"y\" ref=\"i0\"/></root>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let first = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let second = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let marker = doc.create_element_handle("mutation").unwrap();
        doc.append_child(root, marker);

        for _ in 0..MUTATED_ID_INDEX_THRESHOLD - 1 {
            assert_eq!(
                doc.element_by_id("i0")
                    .map(|element| element.as_node().handle()),
                Some(first)
            );
            assert_eq!(
                doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
                NO_REPAIRED_ID_REVISION
            );
        }
        assert_eq!(
            doc.element_by_id("i0")
                .map(|element| element.as_node().handle()),
            Some(first)
        );
        assert_eq!(
            doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
            doc.revision()
        );

        doc.set_attribute(first, "ref", "changed").unwrap();
        assert_eq!(
            doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
            NO_REPAIRED_ID_REVISION
        );
        assert_eq!(
            doc.element_by_id("i0")
                .map(|element| element.as_node().handle()),
            Some(second)
        );
        assert_eq!(
            doc.element_by_id("changed")
                .map(|element| element.as_node().handle()),
            Some(first)
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn materializing_namespace_nodes_does_not_carry_a_revision_without_its_index() {
        let mut doc =
            Document::parse(StringEventReader::from_str("<root xmlns:p='urn:p'/>")).unwrap();
        let before = doc.revision();
        *doc.repaired_id_revision.get_mut() = before;
        doc.materialize_namespace_nodes().unwrap();
        assert_ne!(doc.revision(), before);
        assert_eq!(
            doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
            before
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn materializing_namespace_nodes_keeps_a_current_repaired_id_index() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE root [<!ATTLIST item ref ID #IMPLIED>]>\
             <root xmlns:p='urn:p'><item ref='i0'/></root>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let item = doc.cursor_first_child(root).unwrap();
        let marker = doc.create_element_handle("mutation").unwrap();
        doc.append_child(root, marker);
        for _ in 0..MUTATED_ID_INDEX_THRESHOLD {
            assert!(doc.element_by_id("i0").is_some());
        }
        let before = doc.revision();
        assert_eq!(
            doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
            before
        );

        doc.materialize_namespace_nodes().unwrap();
        assert_ne!(doc.revision(), before);
        assert_eq!(
            doc.repaired_id_revision.load(AtomicOrdering::Relaxed),
            doc.revision()
        );
        let repaired = doc
            .repaired_id_indexes
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .revision;
        assert_eq!(repaired, doc.revision());
        assert_eq!(
            doc.element_by_id("i0")
                .map(|element| element.as_node().handle()),
            Some(item)
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn shrinking_and_slack_checks_include_the_lazy_name_index() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
        let _ = doc.element_name_rows();
        assert!(!doc.has_material_parse_arena_slack());
        doc.elem_name_index
            .get_mut()
            .unwrap()
            .nodes
            .reserve(32 * 1024);
        assert!(doc.has_material_parse_arena_slack());
        doc.shrink_to_fit();
        let index = doc.elem_name_index.get().unwrap();
        assert_eq!(index.nodes.capacity(), index.nodes.len());
        assert!(!doc.has_material_parse_arena_slack());
    }

    #[test]
    fn size_hint_counts_cdata_comment_processing_instruction_and_doctype_markup() {
        let text = "x".repeat(64 * 1024);
        let doc = Document::parse(StringEventReader::from_str_with_options(
            &format!("<!DOCTYPE r PUBLIC 'p' 's'><r><![CDATA[c]]><!--k--><?t d?>{text}</r>"),
            &crate::stream::ReaderOptions::default().with_coalesce_character_data(false),
        ))
        .unwrap();
        let bytes = text.len()
            + "c".len()
            + ("r".len() + "p".len() + "s".len() + 32)
            + (2 * "r".len() + 5)
            + 12
            + "k".len()
            + 7
            + ("t".len() + "d".len() + 5)
            + ("xml".len() + 10 + XML_NS_URI.len());
        assert_eq!(doc.serialization_size_hint(), bytes + bytes / 32 + 64);
    }

    #[test]
    fn serialization_hint_switches_at_the_large_tree_node_boundary() {
        for count in [4095, 4096] {
            let input = format!("<r>{}</r>", "<a/>".repeat(count - 3));
            let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
            assert_eq!(doc.nodes.len(), count);
            let output = doc.to_xml_string().unwrap();
            assert_eq!(output, input.replace("<a/>", "<a></a>"));
            let hint = doc.serialization_size_hint();
            if count == 4095 {
                assert_eq!(hint, 0, "small trees avoid a sampling pass");
            } else {
                assert!(
                    hint >= output.len(),
                    "large trees receive a useful reservation: {hint} for {} bytes",
                    output.len()
                );
            }
        }
    }

    #[test]
    fn document_debug_identifies_its_effective_resource_limits() {
        let mut limits = DocumentLimits::MAX;
        limits.nodes = 17;
        limits.text_bytes = 123;
        let doc = Document::parse_str_with_limits("<r/>", limits).unwrap();
        let debug = format!("{doc:?}");
        assert!(
            debug.contains(&format!("limits: {limits:?}")),
            "debug output must label and retain the effective limits: {debug}"
        );
    }

    #[test]
    fn installing_namespace_runs_detaches_current_runs_that_are_not_reused() {
        let mut doc = Document::parse_str_internal("<r xmlns:p='urn:p'/>").unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let element = doc
            .document_element_handle()
            .unwrap()
            .as_node()
            .storage_index();
        let run = doc.scope_ns[&element];
        assert!(
            run.positions()
                .all(|node| doc.nodes[node].parent == Some(element))
        );
        let len = doc.nodes.len();
        doc.install_namespace_nodes(BTreeMap::new(), len);
        assert!(doc.scope_ns.is_empty());
        assert!(run.positions().all(|node| doc.nodes[node].parent.is_none()));
    }

    #[test]
    fn copying_rejects_a_declared_id_name_outside_the_source_names() {
        let mut source = Document::new().unwrap();
        let mut other = Interner::new();
        let mut local = other.intern("n");
        for index in 0..source.interner.len() {
            local = other.intern(format!("n{index}"));
        }
        assert!(local.index() as usize >= source.interner.len());
        source
            .id_attributes
            .push(IdAttribute::Global(ExpandedName::new(None, local)));
        assert!(matches!(
            Document::from_document(&source),
            Err(NodeAccessError::InvalidMetadata)
        ));
    }

    #[test]
    fn namespace_synthesis_fails_when_generated_prefixes_are_exhausted() {
        let mut doc = Document::new().unwrap();
        let attr_uri = doc.interner.intern("urn:attribute");
        let mut occupied = NamespaceScope::new();
        occupied.extend(
            GENERATED_NS_PREFIXES
                .iter()
                .map(|&prefix| (Some(prefix), "urn:occupied")),
        );
        let empty_scope = NamespaceScope::new();

        let mut declarations = Vec::new();
        let error = doc
            .synthesize_namespace(
                Some(attr_uri),
                None,
                false,
                &occupied,
                &mut declarations,
                |_| false,
            )
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(declarations.is_empty());

        declarations.push(SinkNs {
            prefix: Some("p"),
            uri: "urn:old",
        });
        let error = doc
            .synthesize_namespace(
                Some(attr_uri),
                Some("p"),
                false,
                &occupied,
                &mut declarations,
                |_| false,
            )
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(declarations.len(), 1);

        declarations.clear();
        let mut one_free = NamespaceScope::new();
        one_free.extend(
            GENERATED_NS_PREFIXES[..63]
                .iter()
                .map(|&prefix| (Some(prefix), "urn:occupied")),
        );
        let error = doc
            .synthesize_namespace(
                Some(attr_uri),
                None,
                false,
                &one_free,
                &mut declarations,
                |prefix| prefix == "ns63",
            )
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(declarations.is_empty());

        declarations.push(SinkNs {
            prefix: None,
            uri: "urn:declared",
        });
        assert_eq!(
            doc.synthesize_namespace(None, None, true, &empty_scope, &mut declarations, |_| false)
                .unwrap(),
            None
        );
        assert!(declarations.is_empty());
    }

    #[test]
    fn defensive_links_ignore_nodes_in_the_wrong_axis() {
        let mut indexed = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let indexed_root = indexed
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let root_name = indexed.interner.intern("absent");
        assert_eq!(
            indexed.descendant_element_handles_named(indexed_root, root_name, false),
            Some(Vec::new())
        );

        let mut doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc
            .child_elements(r)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let not_attr = doc.create_element_handle("not-attribute").unwrap();
        doc.node_mut(r).first_attr = Some(not_attr.storage_index());
        assert_eq!(
            doc.element_by_id("not-an-attribute")
                .map(|element| element.as_node().handle()),
            None
        );
        let text_attr = doc.create_text_handle("not-an-id").unwrap();
        doc.node_mut(r).first_attr = Some(text_attr.storage_index());
        assert_eq!(
            doc.element_by_id("not-an-id")
                .map(|element| element.as_node().handle()),
            None
        );
        doc.set_attribute(r, "x", "1").unwrap();
        assert_eq!(doc.remove_attribute(r, "r"), None);
        let ghost = doc.create_text_handle("ghost").unwrap();
        doc.node_mut(ghost).parent = Some(r.storage_index());
        assert_eq!(doc.rank_in_parent(ghost), (2, usize::MAX));
        let bogus_ns = doc.create_text_handle("bogus").unwrap();
        doc.node_mut(a).first_ns = Some(bogus_ns.storage_index());
        // The bogus (non-namespace) node in the chain is ignored; what remains is the
        // document-wide implicit `xml` binding, which is in scope on every element.
        let scope = doc.cursor_namespaces_in_scope(a);
        assert_eq!(scope.len(), 1);
        assert_eq!(doc.namespace_node_name(scope[0]), Some("xml"));
        doc.scope_ns.insert(
            a.storage_index(),
            NamespaceRun::new(bogus_ns.storage_index(), 1),
        );
        assert_eq!(
            doc.resolve(a)
                .unwrap()
                .as_element()
                .unwrap()
                .prefix_for_namespace("urn:none"),
            None
        );
        assert!(!doc.unlink_namespace(a, ghost));
        assert!(!doc.deep_equals(r, text_attr));
        assert!(
            doc.resolve(a)
                .unwrap()
                .to_xml_string()
                .unwrap()
                .contains("<a")
        );
        let attr_doc = Document::parse(StringEventReader::from_str(r#"<r x="1"/>"#)).unwrap();
        let attr_root = attr_doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let attr = attr_doc.cursor_attributes(attr_root).next().unwrap();
        assert_eq!(attr_doc.resolve(attr).unwrap().to_xml_string().unwrap(), "");
        assert_eq!(
            doc.resolve(not_attr).unwrap().to_xml_string().unwrap(),
            "<not-attribute></not-attribute>"
        );
        let mut ns = Vec::new();
        let empty_scope = NamespaceScope::new();
        doc.synthesize_namespace(None, Some("p"), false, &empty_scope, &mut ns, |_| false)
            .unwrap();
        assert!(ns.is_empty());
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod local_compare;
mod local_edit;

mod local_output;

mod local_id;

#[cfg(all(test, feature = "readwrite-dom"))]
mod test_capacity {
    #![expect(clippy::unwrap_used, reason = "bounded test fixtures")]
    #![cfg_attr(
        all(feature = "dsig", feature = "std"),
        expect(clippy::panic, reason = "test assertions")
    )]

    use super::Document;
    use crate::dom::NodeAccessError;
    use crate::sink::{Sink, SinkAttr};
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn imported_events_preflight_node_and_text_storage_before_mutating_the_tree() {
        use crate::{Attribute, ExpandedName, Interner, QName, XmlEvent, XmlText};
        use alloc::vec;

        let mut names = Interner::new();
        let root = names.intern("root");
        let attribute = names.intern("attribute");
        let event = XmlEvent::StartElement {
            name: QName::local(root),
            expanded: ExpandedName::no_namespace(root),
            attributes: vec![Attribute {
                name: QName::local(attribute),
                expanded: ExpandedName::no_namespace(attribute),
                value: XmlText::from("value"),
            }],
            namespaces: vec![],
            empty: false,
        };
        for nodes_exhausted in [false, true] {
            let mut sink = crate::dom::DocumentSink::new().unwrap();
            if nodes_exhausted {
                sink.doc.limits.nodes = sink.doc.nodes.len();
            } else {
                sink.doc.limits.text_bytes = 0;
            }
            let nodes = sink.doc.nodes.len();
            let names_before = sink.doc.interner.len();
            assert!(matches!(
                sink.imported_event(&event, &names),
                Err(NodeAccessError::CapacityExceeded { .. })
            ));
            assert_eq!(sink.doc.nodes.len(), nodes);
            assert_eq!(sink.doc.interner.len(), names_before);
            assert!(sink.doc.document_element().is_none());
        }
    }

    #[test]
    fn copies_check_scoped_id_names_against_the_name_capacity() {
        let source =
            Document::parse_str_internal("<!DOCTYPE r [<!ATTLIST r id ID #IMPLIED>]><r id='a'/>")
                .unwrap();
        let mut copy = Document::new().unwrap();
        copy.interner
            .set_capacity_limits(copy.interner.len(), usize::MAX);
        assert_eq!(
            Document::copy_into(copy, &source).err(),
            Some(NodeAccessError::CapacityExceeded {
                resource: "name interner"
            })
        );
        let copy = Document::from_document(&source).unwrap();
        assert!(copy.element_by_id("a").is_some());
    }

    #[test]
    fn every_string_parse_path_reports_node_capacity() {
        let mut limits = crate::dom::document_limits::DocumentLimits::MAX;
        limits.nodes = 2;
        for input in [
            "<r><a/><b/></r>",
            "<p:r xmlns:p='urn:p'><p:a/><p:b/></p:r>",
            "<!DOCTYPE p:r><p:r xmlns:p='urn:p'><p:a/><p:b/></p:r>",
            "<r>&amp;<a/><b/></r>",
        ] {
            let error = Document::parse_str_with_limits(input, limits).unwrap_err();
            assert!(error.is_capacity_exceeded(), "{input}: {error}");
            assert_eq!(
                Document::parse_str_internal(input)
                    .unwrap()
                    .document_element()
                    .unwrap()
                    .as_node()
                    .children()
                    .count(),
                if input.contains('&') { 3 } else { 2 }
            );
        }
    }

    #[test]
    fn parsed_doctype_checks_node_capacity_before_writing() {
        let mut reader = crate::stream::adapters::StringEventReader::from_str("<!DOCTYPE r><r/>");
        reader.next_raw_event().unwrap().unwrap();
        let event = reader.next_raw_event().unwrap().unwrap();
        assert!(matches!(event, crate::XmlEvent::Doctype(_)));
        let mut sink = crate::dom::DocumentSink::new().unwrap();
        let nodes = sink.doc.nodes.len();
        sink.doc.limits.nodes = nodes;
        assert_eq!(
            sink.parsed_event(&event),
            Err(super::capacity_error("node arena"))
        );
        assert_eq!(sink.doc.nodes.len(), nodes);
    }

    #[test]
    fn parsed_and_resolved_starts_check_capacity_before_writing() {
        use crate::dom::document_sink::NamespacedRawSink as _;

        let mut reader = crate::stream::adapters::StringEventReader::from_str("<root/>");
        reader.next_raw_event().unwrap().unwrap();
        let event = reader.next_raw_event().unwrap().unwrap();
        let mut sink = crate::dom::DocumentSink::new().unwrap();
        let nodes = sink.doc.nodes.len();
        sink.doc.limits.nodes = nodes;
        assert_eq!(
            sink.parsed_event(&event),
            Err(super::capacity_error("node arena"))
        );
        assert_eq!(
            sink.start_resolved_element(None, "root", None, &[], &[]),
            Err(super::capacity_error("node arena"))
        );
        sink.doc.limits.nodes = nodes + 1;
        let names = sink.doc.interner.len();
        let bytes = sink.doc.interner.stored_bytes();
        sink.doc.interner.set_capacity_limits(names, bytes);
        assert_eq!(
            sink.start_resolved_element(None, "root", None, &[], &[]),
            Err(super::capacity_error("name interner"))
        );
        assert_eq!(sink.doc.nodes.len(), nodes);
        assert_eq!(sink.doc.interner.len(), names);
        assert!(sink.doc.document_element().is_none());
    }

    #[cfg(feature = "xinclude")]
    #[test]
    fn filtering_preserves_lexically_scoped_dtd_id_declarations() {
        let input = r#"<!DOCTYPE root [
        <!ATTLIST p:note p:key ID #IMPLIED>
        <!ATTLIST p:ref p:key IDREF #IMPLIED>
        <!ATTLIST root p:global ID #IMPLIED>
        ]><root xmlns:p="urn:ids" p:global="global-id"><p:ref p:key="chosen"/>
        <p:note p:key="chosen"/><!-- removed --></root>"#;
        let options = crate::dom::DocumentLoadOptions::new().with_document_options(
            crate::dom::DocumentOptions::default()
                .with_filter(crate::dom::DocumentFilter::XSD)
                .with_xinclude(crate::dom::XIncludeOptions::default()),
        );
        let filtered = Document::parse_with_options(
            crate::stream::adapters::StringEventReader::from_str(input),
            &options,
            None,
        )
        .unwrap();
        assert_eq!(
            filtered.element_by_id("chosen").unwrap().local_name(),
            "note"
        );
        assert_eq!(
            filtered.element_by_id("global-id").unwrap().local_name(),
            "root"
        );
        assert!(!filtered.to_xml_string().unwrap().contains("removed"));
    }

    fn capacity(resource: &'static str) -> NodeAccessError {
        NodeAccessError::CapacityExceeded { resource }
    }

    #[test]
    fn mixed_content_capacity_errors_restore_mapping_depth() {
        use crate::XmlName;
        use crate::serialization::{
            Content, Context, Error, Limits, MixedContent, PreserveContent, ToXmlElement,
        };

        let mut doc = Document::new().unwrap();
        let nodes = doc.nodes.len();
        doc.limits.nodes = nodes + 1;
        let value =
            MixedContent::<String, PreserveContent>::new(vec![Content::Comment("kept".into())]);
        let mut context = Context::new(Limits::default().with_depth(1));
        let parent = doc.root;
        let error = value
            .append_xml_element_with_context(
                &mut doc.edit(parent).unwrap(),
                XmlName::new("mixed"),
                &mut context,
            )
            .unwrap_err();
        assert!(matches!(
            error.cause(),
            Error::Node(NodeAccessError::CapacityExceeded {
                resource: "node arena"
            })
        ));
        assert_eq!(context.depth(), 0);
        assert_eq!(doc.nodes.len(), nodes + 1);
        let wrapper = doc.document_element().unwrap();
        assert_eq!(wrapper.local_name(), "mixed");
        assert_eq!(wrapper.as_node().children().count(), 0);
    }

    #[cfg(all(feature = "dsig", feature = "std"))]
    #[test]
    fn signature_insertion_capacity_failures_leave_the_document_unchanged() {
        use crate::dom::NodeHandle;
        use crate::dsig::{
            self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference,
            SignatureMethod, SignatureStep, SigningOptions,
        };
        use alloc::vec;
        use bytesbuf::mem::GlobalPool;

        fn drive(mut step: SignatureStep<'_, NodeHandle>) -> crate::Result<NodeHandle> {
            loop {
                step = match step {
                    SignatureStep::Complete(node) => return Ok(node),
                    SignatureStep::Crypto(request) => match request {
                        CryptoRequest::Digest(request) => request.provide(vec![1])?,
                        CryptoRequest::DigestStart(request) => request.provide(())?,
                        CryptoRequest::DigestUpdate(request) => request.provide(())?,
                        CryptoRequest::DigestFinish(request) => request.provide(vec![1])?,
                        CryptoRequest::Sign(request) => request.provide(vec![2])?,
                        CryptoRequest::Verify(_) => panic!("signing must not request verification"),
                    },
                };
            }
        }

        for incremental in [false, true] {
            for names in [false, true] {
                let mut doc = Document::parse_str_internal(
                    "<root><payload Id='p'>value</payload><signatures/></root>",
                )
                .unwrap();
                let parent = doc
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .nth(1)
                    .unwrap()
                    .as_node()
                    .handle();
                if names {
                    doc.interner
                        .set_capacity_limits(doc.interner.len(), usize::MAX);
                } else {
                    doc.limits.text_bytes = doc.live_text_bytes();
                }
                let before = doc.to_xml_string().unwrap();
                let nodes = doc.nodes.len();
                let name_count = doc.interner.len();
                let revision = doc.revision;
                let options = SigningOptions::new(
                    CanonicalizationMethod::Exclusive,
                    SignatureMethod::from_uri("urn:test:signature"),
                )
                .with_references(vec![SignReference::new(
                    "#p",
                    DigestMethod::from_uri("urn:test:digest"),
                )]);
                let memory = GlobalPool::new();
                let step = if incremental {
                    dsig::sign_and_insert_incremental(&mut doc, parent, options, &memory)
                } else {
                    dsig::sign_and_insert(&mut doc, parent, options)
                }
                .unwrap();
                let error = drive(step).unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(doc.to_xml_string().unwrap(), before);
                assert_eq!(doc.nodes.len(), nodes);
                assert_eq!(doc.interner.len(), name_count);
                assert_eq!(doc.revision, revision);
            }
        }
    }

    #[test]
    fn node_limit_accepts_exact_capacity_and_rejects_growth_without_side_effects() {
        let mut doc = Document::new().unwrap();
        doc.limits.nodes = doc.nodes.len() + 1;
        let root = doc.create_element("root").unwrap().into_handle();
        assert_eq!(doc.nodes.len(), doc.limits.nodes);
        assert_eq!(
            doc.create_element("overflow").unwrap_err(),
            capacity("node arena")
        );
        assert_eq!(
            doc.create_text("unused").unwrap_err(),
            capacity("node arena")
        );
        assert_eq!(doc.interner.get("overflow"), None);
        assert!(doc.text_values.is_empty());
        assert_eq!(doc.text_arena, "");
        assert_eq!(doc.resolve_element(root).unwrap().local_name(), "root");
    }

    #[test]
    fn failed_set_text_preserves_children_and_handles() {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a/>old<b/></r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = doc.cursor_children(root).collect();
        let before = doc.to_xml_string().unwrap();
        let revision = doc.revision;
        doc.limits.nodes = doc.nodes.len();
        let error = doc
            .edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .set_text("new")
            .unwrap_err();
        assert_eq!(error, capacity("node arena"));
        assert_eq!(doc.to_xml_string().unwrap(), before);
        assert_eq!(doc.cursor_children(root).collect::<Vec<_>>(), children);
        assert_eq!(doc.revision, revision);
        for child in children {
            assert_eq!(doc.cursor_parent(child), Some(root));
            doc.resolve(child).unwrap();
        }
    }

    #[test]
    fn text_byte_limit_counts_utf8_and_preserves_existing_values() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_bytes = 4;
        let first = doc.create_text("é").unwrap().into_handle();
        let second = doc.create_text("xy").unwrap().into_handle();
        assert_eq!(doc.text_arena.len(), 4);
        assert_eq!(doc.create_comment("z").unwrap_err(), capacity("text arena"));
        assert_eq!(
            doc.edit(first).unwrap().set_value("€").unwrap_err(),
            capacity("text arena")
        );
        assert_eq!(doc.node_text(first.as_node()), Some("é"));
        assert_eq!(doc.node_text(second.as_node()), Some("xy"));
        assert_eq!(doc.text_values.len(), 2);
        assert_eq!(doc.nodes.len(), 4);
    }

    #[test]
    fn replacement_at_capacity_reuses_the_value_slot_and_reclaims_old_bytes() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_bytes = 4;
        doc.limits.text_values = 1;
        let text = doc.create_text("abcd").unwrap().into_handle();
        assert_eq!(doc.create_text("").unwrap_err(), capacity("text values"));
        doc.edit(text).unwrap().set_value("wxyz").unwrap();
        assert_eq!(doc.node_text(text.as_node()), Some("wxyz"));
        assert_eq!(doc.text_values.len(), 1);
        assert_eq!(doc.text_arena, "wxyz");
        assert_eq!(doc.text_garbage, 0);
    }

    #[test]
    fn text_growth_reclaims_garbage_before_reporting_capacity() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_bytes = 8;
        let first = doc.create_text("1234").unwrap().into_handle();
        doc.edit(first).unwrap().set_value("abc").unwrap();
        assert_eq!(doc.text_arena.len(), 7);
        let second = doc.create_text("defgh").unwrap().into_handle();
        assert_eq!(doc.text_arena.len(), 8);
        assert_eq!(doc.node_text(first.as_node()), Some("abc"));
        assert_eq!(doc.node_text(second.as_node()), Some("defgh"));
        assert_eq!(doc.text_garbage, 0);
    }

    #[test]
    fn coalescing_text_fails_before_appending_and_can_reclaim_garbage() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_bytes = 8;
        let root = doc.root_handle().as_node();
        let text = doc.root_mut().append_text("1234").unwrap().into_handle();
        doc.edit(text).unwrap().set_value("abc").unwrap();
        assert!(doc.coalesce_into_last_char_data(root, "z").unwrap());
        assert!(doc.coalesce_into_last_char_data(root, "uv").unwrap());
        assert_eq!(doc.node_text(text.as_node()), Some("abczuv"));
        assert_eq!(
            doc.coalesce_into_last_char_data(root, "xxx"),
            Err(capacity("text arena"))
        );
        assert_eq!(doc.node_text(text.as_node()), Some("abczuv"));
        assert_eq!(doc.text_values.len(), 1);
        doc.limits.text_length = 6;
        assert_eq!(
            doc.coalesce_into_last_char_data(root, "x"),
            Err(capacity("text arena"))
        );
        assert_eq!(doc.node_text(text.as_node()), Some("abczuv"));
        assert_eq!(doc.text_values.len(), 1);
    }

    #[test]
    fn failed_attribute_update_preserves_value_prefix_names_and_indexes() {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:a' p:key='old'/>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let before = doc.to_xml_string().unwrap();
        doc.limits.text_bytes = doc.live_text_bytes();
        let error =
            doc.set_attribute_qualified(root, Some("urn:a"), Some("new"), "key", "too long");
        assert_eq!(error, Err(capacity("text arena")));
        assert_eq!(doc.to_xml_string().unwrap(), before);
        assert_eq!(doc.interner.get("new"), None);
        assert!(doc.parsed_validated);
    }

    #[test]
    fn fluent_attribute_nodes_preserve_identity_at_capacity() {
        let mut doc = Document::parse(StringEventReader::from_str("<r a='old'/>")).unwrap();
        let root = doc.document_element().unwrap().handle();
        let attr = doc
            .document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .handle();
        doc.limits.nodes = doc.nodes.len();
        assert_eq!(
            doc.edit_element(root)
                .unwrap()
                .set_attribute_node("a", "new")
                .unwrap()
                .into_handle(),
            attr
        );
        let before = doc.to_xml_string().unwrap();
        assert_eq!(
            doc.edit_element(root)
                .unwrap()
                .set_attribute_node("b", "value")
                .unwrap_err(),
            capacity("node arena")
        );
        assert_eq!(doc.to_xml_string().unwrap(), before);
        assert_eq!(doc.interner.get("b"), None);
    }

    #[test]
    fn fluent_child_creation_preserves_partial_edits_on_capacity_errors() {
        let mut doc = Document::new().unwrap();
        doc.limits.nodes = doc.nodes.len() + 2;
        assert_eq!(
            doc.append_element_with("r", |root| {
                root.set_attribute("id", "1")?
                    .append_element_with("overflow", |child| child.set_text("unreachable"))
            })
            .unwrap_err(),
            capacity("node arena")
        );
        assert_eq!(doc.to_xml_string().unwrap(), "<r id=\"1\"></r>");
        assert_eq!(doc.interner.get("overflow"), None);

        let mut doc = Document::new().unwrap();
        doc.limits.nodes = doc.nodes.len() + 2;
        assert_eq!(
            doc.append_element_with("r", |root| {
                root.append_element_with("child", |child| child.set_attribute("overflow", "value"))
            })
            .unwrap_err(),
            capacity("node arena")
        );
        assert_eq!(doc.to_xml_string().unwrap(), "<r><child></child></r>");
        assert_eq!(doc.interner.get("overflow"), None);
    }

    #[test]
    fn append_document_preflights_all_growth_before_copying() {
        let mut doc = Document::parse(StringEventReader::from_str("<r>old</r>")).unwrap();
        let source = Document::parse(StringEventReader::from_str("<s key='a'>x</s>")).unwrap();
        let before = doc.to_xml_string().unwrap();
        let count = doc.nodes.len();
        doc.limits.text_bytes = doc.live_text_bytes() + 1;
        assert_eq!(
            doc.append_document(&source)
                .map(crate::dom::DocumentHandle::as_node),
            Err(capacity("text arena"))
        );
        assert_eq!(doc.nodes.len(), count);
        assert_eq!(doc.interner.get("s"), None);
        assert_eq!(doc.interner.get("key"), None);
        assert_eq!(doc.to_xml_string().unwrap(), before);
        doc.limits.text_bytes += 1;
        let copied_root = doc
            .append_document(&source)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        assert_eq!(doc.nodes.len(), count + source.nodes.len());
        assert_eq!(doc.resolve(copied_root).unwrap().string_value(), "x");
        assert_eq!(doc.to_xml_string().unwrap(), before);
    }

    #[test]
    fn append_document_at_the_name_limit_admits_only_existing_names() {
        let parse = |xml| Document::parse(StringEventReader::from_str(xml));
        let mut doc = parse("<r a='1'/>").unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
        let shared = parse("<r a='2'>t</r>").unwrap();
        let copied_root = doc
            .append_document(&shared)
            .map(crate::dom::DocumentHandle::as_node)
            .unwrap();
        assert_eq!(doc.resolve(copied_root).unwrap().string_value(), "t");

        let count = doc.nodes.len();
        assert_eq!(
            doc.append_document(&parse("<r b='3'/>").unwrap())
                .map(crate::dom::DocumentHandle::as_node),
            Err(capacity("name interner"))
        );
        assert_eq!(doc.nodes.len(), count);
        assert_eq!(doc.interner.get("b"), None);
    }

    #[test]
    fn absorbing_declared_id_names_at_the_name_limit_declares_nothing() {
        let mut doc = Document::new().unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len(), usize::MAX);
        let declarations = [crate::model::DeclaredIdAttribute::new("p:item", "key")];
        assert_eq!(
            doc.absorb_declared_id_names(&declarations),
            Err(capacity("name interner"))
        );
        assert_eq!(doc.id_attributes, [] as [super::IdAttribute; 0]);
    }

    #[test]
    fn append_document_at_the_name_limit_counts_declared_id_names() {
        let parse = |xml| Document::parse(StringEventReader::from_str(xml));
        let mut doc = parse("<r a='1'/>").unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
        let mut source = parse("<r a='2'/>").unwrap();
        source.declare_id_attribute(Some("urn:ids"), "a").unwrap();
        let count = doc.nodes.len();
        assert_eq!(
            doc.append_document(&source)
                .map(crate::dom::DocumentHandle::as_node),
            Err(capacity("name interner"))
        );
        assert_eq!(doc.nodes.len(), count);
        assert_eq!(doc.interner.get("urn:ids"), None);
    }

    #[test]
    fn namespace_materialization_is_atomic_at_the_node_limit() {
        let mut doc =
            Document::parse(StringEventReader::from_str("<r xmlns:p='urn:p'><p:c/></r>")).unwrap();
        let before = doc.to_xml_string().unwrap();
        let count = doc.nodes.len();
        doc.limits.nodes = count + 3;
        assert_eq!(
            doc.materialize_namespace_nodes(),
            Err(capacity("node arena"))
        );
        assert_eq!(doc.nodes.len(), count);
        assert!(doc.scope_ns.is_empty());
        assert_eq!(doc.to_xml_string().unwrap(), before);
        doc.limits.nodes += 1;
        doc.materialize_namespace_nodes().unwrap();
        assert_eq!(doc.nodes.len(), count + 4);
        doc.materialize_namespace_nodes().unwrap();
        assert_eq!(doc.nodes.len(), count + 4);
        assert_eq!(doc.to_xml_string().unwrap(), before);
    }

    #[test]
    fn append_sink_rejects_an_element_before_adding_any_of_its_nodes() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let count = doc.nodes.len();
        doc.limits.nodes = count + 1;
        let attributes = [SinkAttr {
            prefix: None,
            local: "key",
            value: "value",
        }];
        let error = doc
            .append_sink(root)
            .start_element(None, "child", &attributes, &[]);
        assert_eq!(error, Err(capacity("node arena")));
        assert_eq!(doc.nodes.len(), count);
        assert_eq!(doc.cursor_first_child(root), None);
        assert_eq!(doc.interner.get("child"), None);
        assert_eq!(doc.interner.get("key"), None);
    }

    #[test]
    fn node_capacity_errors_keep_the_resource_limit_classification() {
        let error: crate::Error = capacity("node arena").into();
        assert!(error.is_capacity_exceeded());
        assert!(format!("{error}").contains("node arena"));
    }

    #[test]
    fn name_limit_allows_existing_names_and_rejects_new_names_atomically() {
        let mut doc = Document::parse(StringEventReader::from_str("<r key='old'/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len(), doc.interner.stored_bytes());
        doc.set_attribute(root, "key", "new").unwrap();
        assert_eq!(doc.attribute(root, "key"), Some("new"));
        let before = doc.to_xml_string().unwrap();
        let count = doc.nodes.len();
        assert_eq!(
            doc.create_element_ns(Some("urn:new"), Some("p"), "child")
                .unwrap_err(),
            capacity("name interner")
        );
        assert_eq!(doc.nodes.len(), count);
        assert_eq!(doc.interner.get("p"), None);
        assert_eq!(doc.interner.get("child"), None);
        assert_eq!(doc.interner.get("urn:new"), None);
        assert_eq!(doc.to_xml_string().unwrap(), before);
    }

    #[test]
    fn id_declaration_capacity_failure_does_not_intern_partial_names() {
        let mut doc = Document::parse(StringEventReader::from_str("<r code='key'/>")).unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len() + 1, doc.interner.stored_bytes() + 64);
        let count = doc.interner.len();
        let declarations = doc.id_attributes.clone();
        assert_eq!(
            doc.declare_id_attribute(Some("urn:new"), "new-code"),
            Err(capacity("name interner"))
        );
        assert_eq!(doc.interner.len(), count);
        assert_eq!(doc.interner.get("urn:new"), None);
        assert_eq!(doc.interner.get("new-code"), None);
        assert_eq!(doc.id_attributes, declarations);
        assert!(doc.element_by_id("key").is_none());
        doc.declare_id_attribute(None, "code").unwrap();
        assert_eq!(doc.element_by_id("key").unwrap().local_name(), "r");
    }

    #[test]
    fn name_batch_counts_one_repeated_new_string_and_rejects_one_more() {
        let mut doc = Document::new().unwrap();
        doc.interner
            .set_capacity_limits(doc.interner.len() + 1, doc.interner.stored_bytes() + 1);
        let node = doc
            .create_element_ns(Some("n"), Some("n"), "n")
            .unwrap()
            .into_handle();
        assert_eq!(doc.resolve_element(node).unwrap().local_name(), "n");
        assert_eq!(
            doc.create_element("x").unwrap_err(),
            capacity("name interner")
        );
        assert_eq!(doc.interner.get("x"), None);
    }

    #[test]
    fn text_offsets_and_lengths_have_separate_inclusive_limits() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_offset = 4;
        doc.limits.text_length = 4;
        doc.limits.text_bytes = 8;
        let first = doc.create_text("1234").unwrap().into_handle();
        let second = doc.create_text("abcd").unwrap().into_handle();
        assert_eq!(doc.text_values[1].start, 4);
        assert_eq!(doc.text_values[1].len, 4);
        assert_eq!(doc.text_arena.len(), 8);
        assert_eq!(doc.create_text("").unwrap_err(), capacity("text arena"));
        assert_eq!(doc.node_text(first.as_node()), Some("1234"));
        assert_eq!(doc.node_text(second.as_node()), Some("abcd"));
        assert_eq!(
            doc.edit(first).unwrap().set_value("12345"),
            Err(capacity("text arena"))
        );
    }

    #[test]
    fn compaction_keeps_a_long_final_span_addressable() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_offset = 4;
        doc.limits.text_length = 8;
        doc.limits.text_bytes = 12;
        let first = doc.create_text("aa").unwrap().into_handle();
        let second = doc.create_text("b").unwrap().into_handle();
        doc.edit(first).unwrap().set_value("123456").unwrap();
        assert_eq!(doc.text_arena.len(), 9);
        doc.compact_text_arena(true);
        assert_eq!(doc.text_arena.len(), 7);
        assert_eq!(doc.node_text(first.as_node()), Some("123456"));
        assert_eq!(doc.node_text(second.as_node()), Some("b"));
        assert!(doc.text_values.iter().all(|value| value.start <= 4));
    }

    #[test]
    fn unrepresentable_replacement_fails_before_rebuilding_spans() {
        let mut doc = Document::new().unwrap();
        doc.limits.text_offset = 4;
        doc.limits.text_length = 8;
        doc.limits.text_bytes = 12;
        let first = doc.create_text("a").unwrap().into_handle();
        doc.create_text("b").unwrap();
        doc.create_text("c").unwrap();
        let last = doc.create_text("dddd").unwrap().into_handle();
        let before = doc.text_arena.clone();
        assert_eq!(
            doc.edit(first).unwrap().set_value("xxx"),
            Err(capacity("text arena"))
        );
        assert_eq!(doc.text_arena, before);
        assert_eq!(doc.node_text(first.as_node()), Some("a"));
        assert_eq!(doc.node_text(last.as_node()), Some("dddd"));
    }

    #[test]
    fn namespace_event_repair_reports_name_capacity_once_without_changing_the_source() {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        doc.set_attribute_ns(root, Some("urn:a"), None, "key", "value")
            .unwrap();
        let names = doc.interner.len();
        doc.interner
            .set_capacity_limits(names, doc.interner.stored_bytes());
        let mut events = doc.events();
        assert!(matches!(
            events.next_raw_event(),
            Some(Ok(crate::XmlEvent::StartDocument { .. }))
        ));
        assert!(events.next().unwrap().unwrap_err().is_capacity_exceeded());
        assert!(events.next().is_none());
        assert!(events.next().is_none());
        assert_eq!(doc.interner.len(), names);
        assert_eq!(doc.cursor_attributes(root).count(), 1);
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod test_document_order_fallback {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;

    #[test]
    fn legacy_document_element_lookup_ignores_prolog_only_nodes() {
        let mut document = Document::new().unwrap();
        let comment = document.create_comment_handle("prolog").unwrap();
        document.append_child(document.root_handle().as_node(), comment);
        assert_eq!(LegacyNavigator::document_element_handle(&document), None);
        let element = document.create_element_handle("r").unwrap();
        document.append_child(document.root_handle().as_node(), element);
        assert_eq!(
            LegacyNavigator::document_element_handle(&document),
            Some(element)
        );
    }

    #[test]
    fn internal_string_loading_preserves_unparsed_entities_and_scoped_ids() {
        let document = Document::parse_str_internal(
            "<!DOCTYPE r [<!NOTATION image SYSTEM 'image/type'>\
         <!ENTITY logo SYSTEM 'logo.bin' NDATA image><!ATTLIST item key ID #IMPLIED>]>\
         <r><item key='target'/></r>",
        )
        .unwrap();
        assert!(document.is_unparsed_entity("logo"));
        assert_eq!(document.unparsed_entity_uri("logo"), Some("logo.bin"));
        assert!(!document.is_unparsed_entity("absent"));
        assert_eq!(document.unparsed_entity_uri("absent"), None);
        let item = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements_named("item")
            .next()
            .unwrap();
        assert_eq!(
            document
                .element_by_id("target")
                .map(|element| element.as_node().handle()),
            Some(item.as_node().handle())
        );
        let mut entities = Vec::new();
        document.for_each_unparsed_entity(&mut |name, uri| {
            entities.push((String::from(name), String::from(uri)));
        });
        assert_eq!(entities, [(String::from("logo"), String::from("logo.bin"))]);
    }

    #[test]
    fn document_leaf_queries_distinguish_pi_data_from_element_names() {
        let document =
            Document::parse(StringEventReader::from_str("<r><?target data?></r>")).unwrap();
        let root = document.document_element().unwrap().as_node();
        let pi = root.first_child().unwrap().handle();
        assert_eq!(document.node_text(pi), Some("data"));
        assert_eq!(document.qname(pi), None);
        assert_eq!(document.node_text(root.handle()), None);
        assert_eq!(
            document
                .qname(root.handle())
                .map(|name| document.interner.resolve(name.local)),
            Some("r")
        );
    }

    #[cfg(all(feature = "xpath", feature = "xinclude"))]
    #[test]
    fn rebuilt_wide_name_index_preserves_repeated_names_and_subtree_bounds() {
        use alloc::fmt::Write;

        let mut xml = String::from("<r>");
        for index in 0..20 {
            write!(&mut xml, "<n{index}/>").unwrap();
        }
        xml.push_str("<group><n0/></group><n0/></r>");
        let mut document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        document.build_element_name_index();
        let root = document.document_element().unwrap().as_node();
        let name = document.interner.get("n0").unwrap();
        let expected: Vec<_> = root
            .descendant_elements_named("n0")
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(expected.len(), 3);
        assert_eq!(
            root.indexed_descendant_elements(name, false)
                .unwrap()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            expected
        );
        let group = root
            .descendant_elements_named("group")
            .next()
            .unwrap()
            .as_node();
        assert_eq!(
            group
                .indexed_descendant_elements(name, false)
                .unwrap()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            [expected[1]]
        );
        let first = document.resolve(expected[0]).unwrap();
        assert_eq!(
            first
                .indexed_descendant_elements(name, true)
                .unwrap()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            [expected[0]]
        );
        assert_eq!(
            first
                .indexed_descendant_elements(name, false)
                .unwrap()
                .len(),
            0
        );
    }

    #[cfg(feature = "xpath")]
    #[test]
    fn descendant_name_index_distinguishes_empty_results_from_invalidated_indexes() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r absent='value'><n/><other/><n><n/></n></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node().handle();
        let name = document.interner.get("n").unwrap();
        let absent = document.interner.get("absent").unwrap();
        let expected: Vec<_> = document
            .resolve(root)
            .unwrap()
            .descendant_elements_named("n")
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(expected.len(), 3);
        #[cfg(feature = "xinclude")]
        document.build_element_name_index();
        let root_node = document.resolve(root).unwrap();
        assert_eq!(
            root_node
                .indexed_descendant_elements(name, false)
                .unwrap()
                .map(NodeRef::handle)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            root_node
                .indexed_descendant_elements(absent, false)
                .unwrap()
                .len(),
            0
        );
        let extra = document.create_element_handle("n").unwrap();
        document.append_child(root, extra);
        let root_node = document.resolve(root).unwrap();
        assert!(root_node.indexed_descendant_elements(name, false).is_none());
        assert_eq!(
            root_node.descendant_elements_named("n").count(),
            expected.len() + 1
        );
    }

    #[test]
    fn structural_fallback_agrees_with_pristine_document_order() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><a><leaf/></a><b/><c><leaf/></c></r>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>();
        let first_leaf = doc
            .child_elements(children[0])
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let last_leaf = doc
            .child_elements(children[2])
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let nodes = [
            doc.root_handle().as_node(),
            root,
            children[0],
            first_leaf,
            children[1],
            children[2],
            last_leaf,
        ];
        for &a in &nodes {
            for &b in &nodes {
                if a != b {
                    assert_eq!(
                        doc.compare_document_order_structural(a, b),
                        doc.document_order(a, b),
                        "{a:?} vs {b:?}"
                    );
                }
            }
        }
    }

    fn all_handles(source: &impl Navigator) -> Vec<NodeHandle> {
        (0..source.storage_len())
            .map(|position| source.storage_handle(position))
            .collect()
    }

    fn assert_batch_sort_matches_pairwise(
        source: &impl Navigator,
        mut handles: Vec<NodeHandle>,
        accelerated: bool,
    ) {
        handles.reverse();
        let third = handles.len() / 3;
        handles.rotate_left(third);
        let mut expected = handles.clone();
        expected.sort_by(|&a, &b| source.document_order(a, b));
        let before = handles.clone();
        assert_eq!(
            source.storage_sort_document_order(&mut handles),
            accelerated
        );
        if !accelerated {
            assert_eq!(handles, before);
            handles = source
                .root()
                .in_document_order(
                    handles
                        .into_iter()
                        .map(|handle| source.resolve(handle).unwrap()),
                )
                .unwrap()
                .into_iter()
                .map(super::NodeRef::handle)
                .collect();
        }
        assert_eq!(handles, expected);
    }

    fn batch_sort_sample() -> Document {
        Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" a="1"><x/><?pi data?><y p:b="2"/></r>"#,
        ))
        .unwrap()
    }

    #[test]
    fn batch_sort_matches_pairwise_document_order() {
        let mut doc = batch_sort_sample();
        assert!(
            doc.storage_implicit_xml_namespace_node().is_some(),
            "the implicit `xml` namespace node must take part"
        );
        assert_batch_sort_matches_pairwise(&doc, all_handles(&doc), true);

        let root = doc.document_element_handle().unwrap().as_node();
        let first = doc.create_element_handle("first").unwrap();
        doc.prepend_child(root, first);
        assert_batch_sort_matches_pairwise(&doc, all_handles(&doc), true);

        doc.create_element_handle("detached").unwrap();
        assert_batch_sort_matches_pairwise(&doc, all_handles(&doc), true);
    }

    #[test]
    fn structural_order_and_temporary_ranks_agree_after_edits_materialization_and_detaching() {
        let mut xml = String::from(r#"<r xmlns:p="urn:p" a="1"><x><y p:b="2"/></x>"#);
        for _ in 0..24 {
            xml.push_str("<z/>");
        }
        xml.push_str("</r>");
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let x = doc.child_elements(root).next().unwrap().as_node().handle();
        let first = doc.create_element_handle("first").unwrap();
        doc.prepend_child(root, first);
        doc.append_child(root, x);
        doc.materialize_namespace_nodes().unwrap();
        let detached = doc.create_element_handle("detached").unwrap();
        let inner = doc.create_element_handle("inner").unwrap();
        doc.append_child(detached, inner);

        let implicit_ns = doc.storage_implicit_xml_namespace_node();
        let handles = all_handles(&doc);
        for &a in &handles {
            for &b in &handles {
                // The comparators never see the implicit `xml` namespace, which sorts last.
                if a != b && Some(a.index()) != implicit_ns && Some(b.index()) != implicit_ns {
                    let expected = doc.compare_document_order_structural(a, b);
                    assert_eq!(
                        doc.structural_document_order(a.index(), b.index()),
                        expected,
                        "{a:?} vs {b:?}"
                    );
                    assert_eq!(doc.document_order(a, b), expected, "{a:?} vs {b:?}");
                }
            }
        }

        let implicit_ns = implicit_ns.is_some();
        let mut ranked = handles.clone();
        ranked.reverse();
        assert!(doc.sort_by_temporary_ranks(&mut ranked, implicit_ns));
        let mut expected = handles;
        expected.sort_by(|&a, &b| doc.document_order(a, b));
        assert_eq!(ranked, expected);

        // Two handles in an arena of more than 32 nodes do not repay a temporary ranking.
        let pair = vec![inner, x];
        let mut declined = pair.clone();
        assert!(!doc.sort_by_temporary_ranks(&mut declined, implicit_ns));
        assert_eq!(declined, pair);
        assert_batch_sort_matches_pairwise(&doc, pair, cfg!(feature = "std"));
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn read_only_batch_sort_matches_pairwise_document_order() {
        let read_only = crate::dom::ReadOnlyDocument::from_document(&batch_sort_sample()).unwrap();
        assert!(read_only.storage_implicit_xml_namespace_node().is_some());
        assert_batch_sort_matches_pairwise(&read_only, all_handles(&read_only), true);
    }
}

#[cfg(test)]
#[path = "document/latest_campaign_tests.rs"]
mod latest_campaign_tests;
