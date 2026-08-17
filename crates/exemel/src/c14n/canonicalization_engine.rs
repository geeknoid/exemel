//! Reusable configuration for producing canonical XML.

#[cfg(feature = "dsig")]
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::sync::Arc;
#[cfg(feature = "dsig")]
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::num::NonZeroUsize;
use core::{
    fmt,
    hash::{Hash, Hasher},
};

use super::CanonicalizerError;
use super::chunk_output::OwnedBuffer;
use super::position_set::PositionSet;
use super::prefix_list::PrefixList;
use super::{
    CanonicalizationEngineBuilder, CanonicalizationMode, DocCanonicalizer, EventCanonicalizer,
};
#[cfg(feature = "dsig")]
use crate::dom::NodeSource;
use crate::dom::{Navigator, NodeHandle, NodeRef};
#[cfg(feature = "dsig")]
use crate::escape::{EscapeConfig, write_escaped};
use crate::stream::adapters::{EventReader, ensure_collectable};

fn collect_chunks(
    chunks: impl IntoIterator<Item = Result<BytesView, CanonicalizerError>>,
) -> Result<BytesView, CanonicalizerError> {
    collect_chunks_with_admission(chunks, admit_chunk)
}

fn collect_chunks_with_admission(
    chunks: impl IntoIterator<Item = Result<BytesView, CanonicalizerError>>,
    mut admit: impl FnMut(usize, usize) -> Result<(), CanonicalizerError>,
) -> Result<BytesView, CanonicalizerError> {
    let mut output = BytesBuf::new();
    for chunk in chunks {
        let chunk = chunk?;
        admit(output.len(), chunk.len())?;
        output.put_bytes(chunk);
    }
    Ok(output.consume_all())
}

fn admit_chunk(held: usize, added: usize) -> Result<(), CanonicalizerError> {
    let context = "collected canonical output exceeds addressable size";
    ensure_collectable(held, added, context)?;
    Ok(())
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn collector_returns_admission_errors_without_consuming_later_chunks() {
        let memory = crate::c14n::test_memory();
        let consumed = Cell::new(0);
        let chunks = [b"abc".as_slice(), b"de".as_slice(), b"unused".as_slice()]
            .into_iter()
            .map(|bytes| {
                consumed.set(consumed.get() + 1);
                Ok(BytesView::copied_from_slice(bytes, memory))
            });
        let mut admissions = 0;
        let error = collect_chunks_with_admission(chunks, |held, added| {
            admissions += 1;
            if admissions == 1 {
                assert_eq!((held, added), (0, 3));
                admit_chunk(held, added)
            } else {
                assert_eq!((held, added), (3, 2));
                admit_chunk(usize::MAX, added)
            }
        })
        .expect_err("admission failure");
        assert_eq!(
            error.read_error().expect("capacity error").context(),
            Some("collected canonical output exceeds addressable size")
        );
        assert_eq!(admissions, 2);
        assert_eq!(consumed.get(), 2);
    }

    #[test]
    fn collector_rejects_size_overflow_and_preserves_capacity_context() {
        let memory = crate::c14n::test_memory();
        let chunks = || {
            [b"abc".as_slice(), b"de".as_slice()]
                .map(|bytes| Ok(BytesView::copied_from_slice(bytes, memory)))
        };
        assert_eq!(
            collect_chunks(chunks()).expect("collected chunks").to_vec(),
            b"abcde"
        );
        let error = admit_chunk(usize::MAX, 1).expect_err("address space overflow");
        assert_eq!(
            error.read_error().expect("capacity error").context(),
            Some("collected canonical output exceeds addressable size")
        );
        admit_chunk(usize::MAX - 1, 1).expect("exact numeric limit");
        admit_chunk(0, 0).expect("empty output");
    }
}

/// A reusable canonical XML processor with a fixed configuration.
///
/// Create an engine with [`Self::builder`]. The engine starts every canonicalization operation.
/// Each operation copies the configuration, so it does not borrow the engine.
/// You can drop or reuse the engine while an operation runs.
/// Engines with the same configuration compare equal and give the same hash.
/// See the [module documentation](crate::c14n) for a survey of the operations.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
/// use exemel::stream::adapters::StringEventReader;
///
/// let engine = CanonicalizationEngine::builder()
///     .mode(CanonicalizationMode::InclusiveXml11)
///     .build();
/// assert_eq!(engine.mode(), CanonicalizationMode::InclusiveXml11);
/// assert!(!engine.comments());
///
/// let memory = GlobalPool::new();
/// for xml in ["<price currency='EUR'>10</price>", "<price\n  currency=\"EUR\">10</price>"] {
///     let output = engine.canonicalize_reader(StringEventReader::from_str(xml), &memory)?;
///     assert_eq!(output.to_vec(), br#"<price currency="EUR">10</price>"#);
/// }
/// # Ok(())
/// # }
/// ```
pub struct CanonicalizationEngine {
    pub(super) configuration: CanonicalizationEngineBuilder,
    pub(super) inclusive_default: bool,
    pub(super) sorted_prefixes: Option<Arc<PrefixList>>,
    pub(super) has_prefixes: bool,
}

#[expect(
    clippy::missing_fields_in_debug,
    reason = "list presence is redundant configuration metadata; preserve the existing Debug output"
)]
impl fmt::Debug for CanonicalizationEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanonicalizationEngine")
            .field("configuration", &self.configuration)
            .field("inclusive_default", &self.inclusive_default)
            .field("sorted_prefixes", &self.sorted_prefixes)
            .finish()
    }
}

impl PartialEq for CanonicalizationEngine {
    fn eq(&self, other: &Self) -> bool {
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "build derives both prefix caches solely from configuration; clone preserves them and the two configuration setters change neither prefix data nor caches")]
        self.configuration == other.configuration
            && self.inclusive_default == other.inclusive_default
            && self.sorted_prefixes == other.sorted_prefixes
    }
}

impl Eq for CanonicalizationEngine {}

impl Hash for CanonicalizationEngine {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.configuration.hash(state);
        self.inclusive_default.hash(state);
        self.sorted_prefixes.hash(state);
    }
}

impl Clone for CanonicalizationEngine {
    fn clone(&self) -> Self {
        Self {
            configuration: self.configuration.clone(),
            inclusive_default: self.inclusive_default,
            sorted_prefixes: self.sorted_prefixes.as_ref().map(Arc::clone),
            has_prefixes: self.has_prefixes,
        }
    }
}

impl CanonicalizationEngine {
    #[cfg(feature = "dsig")]
    pub(crate) fn with_comments(mut self, comments: bool) -> Self {
        self.configuration.comments = comments;
        self
    }

    /// Returns a builder with the default configuration.
    ///
    /// Set the options on the builder, then call [`CanonicalizationEngineBuilder::build`].
    #[must_use]
    pub fn builder() -> CanonicalizationEngineBuilder {
        CanonicalizationEngineBuilder::default()
    }

    /// Returns the maximum number of bytes in one output chunk.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.configuration.output_chunk_size
    }

    #[cfg(feature = "dsig")]
    pub(crate) fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.configuration.output_chunk_size = size;
        self
    }

    #[cfg(feature = "dsig")]
    pub(crate) fn signature_xml_base<S: AsRef<str>>(chain: &[S]) -> Option<String> {
        super::xml_attrs::combine_xml_bases(chain)
    }

    /// Append the canonical start tag of a new `prefix:local` element that declares `prefix` as
    /// `namespace` and carries no attributes, as if it were appended as the last child of `parent`
    /// and canonicalized as the apex of an inclusive subtree: it renders every other binding in
    /// scope at `parent` and inherits the `xml:*` attributes of `parent` and its ancestors.
    #[cfg(feature = "dsig")]
    pub(crate) fn signature_new_child_start_tag(
        &self,
        parent: NodeRef<'_, impl Navigator + ?Sized>,
        (prefix, local): (&str, &str),
        namespace: &str,
        out: &mut String,
    ) {
        debug_assert!(
            !self.mode().is_exclusive(),
            "exclusive canonicalization renders only visibly utilized namespaces"
        );
        let interner = parent.document().interner();
        let mut bindings = Vec::from([(Some(prefix), namespace)]);
        if let Some(element) = parent.as_element() {
            bindings.extend(
                super::namespace_scope::in_scope_bindings_all(element)
                    .into_iter()
                    .map(|(p, uri)| (p.map(|p| interner.resolve(p)), interner.resolve(uri)))
                    .filter(|&(p, uri)| {
                        p != Some(prefix) && p != Some("xml") && !(p.is_none() && uri.is_empty())
                    }),
            );
        }
        bindings.sort_unstable_by_key(|&(p, _)| p);
        let mut attrs = Vec::new();
        super::xml_attrs::inherit_into_new_child(parent, self.mode(), &mut attrs);
        super::serializer::sort_attributes(&mut attrs, super::attr_entry::AttrEntry::sort_key);
        out.push('<');
        out.push_str(prefix);
        out.push(':');
        out.push_str(local);
        for (p, uri) in bindings {
            out.push_str(" xmlns");
            if let Some(p) = p {
                out.push(':');
                out.push_str(p);
            }
            out.push_str("=\"");
            let _ = write_escaped(out, uri, EscapeConfig::C14N_ATTR);
            out.push('"');
        }
        for attribute in attrs {
            out.push(' ');
            if let Some(p) = attribute.prefix {
                out.push_str(p);
                out.push(':');
            }
            out.push_str(attribute.local);
            out.push_str("=\"");
            let _ = write_escaped(out, &attribute.value, EscapeConfig::C14N_ATTR);
            out.push('"');
        }
        out.push('>');
    }

    // XML signatures collect octets under alloc-only builds, where bytesbuf has
    // no allocator-backed Memory provider. Keep that buffer choice private.
    #[cfg(feature = "dsig")]
    pub(crate) fn signature_subtree<'a, N: Navigator + ?Sized>(
        &self,
        node: NodeRef<'a, N>,
    ) -> impl Iterator<Item = Result<Vec<u8>, CanonicalizerError>> + 'a + use<'a, N> {
        super::document::start_subtree(node, self, self.signature_buffer(), ())
    }

    /// [`signature_subtree`](Self::signature_subtree), reporting every visited node to
    /// `observer`.
    #[cfg(feature = "dsig")]
    pub(crate) fn signature_observed_subtree<
        'a,
        N: Navigator + ?Sized,
        O: super::WalkObserver<N> + Send + 'a,
    >(
        &self,
        node: NodeRef<'a, N>,
        observer: O,
    ) -> impl Iterator<Item = Result<Vec<u8>, CanonicalizerError>> + 'a + use<'a, N, O> {
        super::document::start_observed_subtree(node, self, self.signature_buffer(), (), observer)
    }

    /// The buffer for the first chunk of a signature walk, sized so that a typical reference
    /// needs no regrowth.
    #[cfg(feature = "dsig")]
    fn signature_buffer(&self) -> Vec<u8> {
        Vec::with_capacity(self.output_chunk_size().get().min(64))
    }

    #[cfg(all(test, feature = "dsig"))]
    pub(crate) fn signature_subset<'a, N: Navigator + ?Sized>(
        &self,
        doc: &'a N,
        selected: &'a BTreeSet<NodeHandle>,
    ) -> impl Iterator<Item = Result<Vec<u8>, CanonicalizerError>> + 'a + use<'a, N> {
        super::subset::start_subset(
            doc,
            PositionSet::resolve(doc, selected.iter().copied()),
            self,
            Vec::new(),
            (),
        )
    }

    #[cfg(feature = "dsig")]
    pub(crate) fn signature_subset_metered<
        'a,
        N: Navigator + ?Sized,
        F: Fn(u64) -> crate::Result<()> + Send + Sync + 'a,
    >(
        &self,
        doc: &'a N,
        selected: &'a BTreeSet<NodeHandle>,
        charge: F,
    ) -> impl Iterator<Item = Result<Vec<u8>, CanonicalizerError>> + 'a + use<'a, N, F> {
        super::subset::start_subset_metered(doc, selected, self, Vec::new(), (), charge)
    }

    /// Returns the selected algorithm.
    #[must_use]
    pub const fn mode(&self) -> CanonicalizationMode {
        self.configuration.mode
    }

    /// Returns whether the output keeps comments.
    #[must_use]
    pub const fn comments(&self) -> bool {
        self.configuration.comments
    }

    /// Returns the prefixes that exclusive mode declares even when no output name uses them.
    ///
    /// The list keeps the order and the duplicates from the builder.
    #[must_use]
    pub fn inclusive_prefixes(&self) -> &[String] {
        self.configuration
            .inclusive_prefixes
            .as_deref()
            .unwrap_or(&[])
    }

    pub(super) fn includes_prefix(&self, prefix: Option<&str>) -> bool {
        let Some(prefix) = prefix else {
            return self.inclusive_default;
        };
        self.sorted_prefixes.as_ref().map_or_else(
            || {
                let prefixes = self.inclusive_prefixes();
                // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "each specialized arm compares up to three prefixes in the same order as the allocation-free fallback any; an empty slice is false in both")]
                match prefixes {
                    [] => false,
                    [a] => a == prefix,
                    [a, b] => a == prefix || b == prefix,
                    [a, b, c] => a == prefix || b == prefix || c == prefix,
                    // The builder sorts lists longer than four, so this sees at most four.
                    _ => prefixes.iter().any(|listed| listed == prefix),
                }
            },
            |sorted| sorted.contains(prefix),
        )
    }

    pub(super) fn has_inclusive_prefixes(&self) -> bool {
        self.has_prefixes
    }

    /// Reads every event from an XML event reader and returns the complete canonical output.
    ///
    /// The method reads the input in steps without a document tree, but it keeps all the output.
    /// The returned bytes own their storage from `memory`.
    /// They can outlive the input, the engine, and the memory provider.
    /// The reader can be owned or borrowed, including `&mut dyn EventReader`.
    /// For input in memory, use [`crate::stream::adapters::StringEventReader::from_str`] or a document's `events` method.
    /// With `std`, use `stream::adapters::IoEventReader::from_file` or `stream::adapters::IoEventReader::from_reader` for I/O.
    /// This method works without `std`.
    ///
    /// The events must contain `StartDocument`, one root, and `EndDocument`.
    /// They must contain normalized values, expanded entities, resolved names, and no parser recovery.
    /// Native element events must come from one reader or document.
    /// Do not mix native and constructed element events.
    /// Set the parsing policy, the DTD processing, and the limits on the reader.
    /// This method cannot inspect the reader configuration. The
    /// [`StringEventReader`](crate::stream::adapters::StringEventReader) and
    /// `stream::adapters::IoEventReader` adapters support internal DTDs by default.
    /// They report each request for an external resource as an error.
    ///
    /// The method reads to the end of the input and finishes the document before it returns output.
    /// To get chunks while the input arrives, use [`Self::canonicalize_events`].
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::c14n::CanonicalizationEngine;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let engine = CanonicalizationEngine::builder().build();
    /// let memory = GlobalPool::new();
    /// let reader = StringEventReader::from_str("<invoice total='5' id='42'/>");
    /// let output = engine.canonicalize_reader(reader, &memory)?;
    /// assert_eq!(output.to_vec(), br#"<invoice id="42" total="5"></invoice>"#);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first reader error or canonicalization error, and discards the partial output.
    /// An incomplete or invalid event sequence is an error.
    /// A collected output larger than the address space gives a capacity error.
    pub fn canonicalize_reader<'a>(
        &self,
        mut reader: impl EventReader<'a>,
        memory: &(dyn Memory + Sync),
    ) -> Result<BytesView, CanonicalizerError> {
        collect_chunks(super::event_input::start_reader(
            &mut reader,
            self,
            OwnedBuffer::new(),
            memory,
        ))
    }

    /// Returns an iterator over the canonical output of a whole document.
    ///
    /// The iterator borrows the document. It does not copy the tree or parse it again.
    /// Read it until it returns `None`. See [`DocCanonicalizer`] for the iteration rules.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::c14n::CanonicalizationEngine;
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<cart><apple/><pear/></cart>"))?;
    /// let engine = CanonicalizationEngine::builder().build();
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// for chunk in engine.canonicalize(&doc, &memory) {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<cart><apple></apple><pear></pear></cart>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    pub fn canonicalize<'a>(
        &self,
        doc: &'a (impl Navigator + ?Sized),
        memory: &'a (dyn Memory + Sync),
    ) -> DocCanonicalizer<'a> {
        DocCanonicalizer::new(super::document::start_document(
            doc,
            self,
            OwnedBuffer::new(),
            memory,
        ))
    }

    /// Returns an iterator over the canonical output of one node and its descendants.
    ///
    /// The node is the apex of the output. It gets the context that it needs from its ancestors.
    /// The inclusive modes inherit namespaces and the applicable `xml:*` attributes.
    /// Canonical XML 1.0 also inherits `xml:id`.
    /// Canonical XML 1.1 fixes up `xml:base` across the omitted ancestors and does not inherit `xml:id`.
    /// Exclusive mode does not inherit `xml:*` attributes.
    ///
    /// The node reference identifies its document, so the method needs no separate document argument.
    /// See the [module example](crate::c14n#canonicalize-a-document-tree).
    pub fn canonicalize_subtree<'a>(
        &self,
        node: NodeRef<'a, impl Navigator + ?Sized>,
        memory: &'a (dyn Memory + Sync),
    ) -> DocCanonicalizer<'a> {
        DocCanonicalizer::new(super::document::start_subtree(
            node,
            self,
            OwnedBuffer::new(),
            memory,
        ))
    }

    /// Returns an iterator over the canonical output of exactly the selected nodes.
    ///
    /// A node set is a selection of nodes from one document.
    /// The method reads the selection at once and stores the handles in a private set.
    /// So the iterator borrows the document, but not the selection or its source collection.
    /// A duplicate handle selects its node once.
    /// The output follows document order, not the order of the selection.
    ///
    /// Selecting an element does not select its descendants, attributes, or
    /// namespaces. Omitted ancestors still supply the context that the output needs.
    /// A namespace node can appear in the output without its owner element.
    /// To select namespace-axis nodes, use the namespace-axis view of the document,
    /// or materialize the namespace nodes first.
    ///
    /// Every handle must resolve in `doc`. A handle from another document, or one that `doc`
    /// does not admit, gives an error before any output.
    ///
    /// # Examples
    ///
    /// Select an element and its text, but not its private attribute or its sibling:
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::c14n::CanonicalizationEngine;
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str(
    ///     "<r><keep private='yes'>public</keep><omit/></r>",
    /// ))?;
    /// let root = doc.document_element().ok_or("missing root element")?;
    /// let keep = root.as_node().child_elements().next().ok_or("missing element")?;
    /// let text = keep.as_node().first_child().ok_or("missing text")?;
    /// let selected = [keep.as_node().handle(), text.handle()];
    /// let engine = CanonicalizationEngine::builder().build();
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// for chunk in engine.canonicalize_subset(&doc, selected, &memory) {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<keep>public</keep>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    pub fn canonicalize_subset<'a>(
        &self,
        doc: &'a (impl Navigator + ?Sized),
        selected: impl IntoIterator<Item = NodeHandle>,
        memory: &'a (dyn Memory + Sync),
    ) -> DocCanonicalizer<'a> {
        DocCanonicalizer::new(super::subset::start_subset(
            doc,
            PositionSet::resolve(doc, selected),
            self,
            OwnedBuffer::new(),
            memory,
        ))
    }

    /// Starts a session that canonicalizes the events of one whole document.
    ///
    /// The events must include `StartDocument`, one root element, and `EndDocument`.
    /// Normalize their values, expand entities, and resolve names before you push them.
    /// Native element events must come from one reader or document.
    /// Do not mix native and constructed element events.
    /// Events without element names can come from any source.
    /// See [`EventCanonicalizer`] for the session rules.
    ///
    /// # Examples
    ///
    /// Push each event from a reader, and collect the output after each push:
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::c14n::CanonicalizationEngine;
    /// use exemel::stream::{adapters::{StringEventReader, EventReader}};
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let engine = CanonicalizationEngine::builder().build();
    /// let mut session = engine.canonicalize_events(&memory);
    /// let mut reader = StringEventReader::from_str("<r>text &amp; more</r>");
    /// let mut output = Vec::new();
    /// while let Some(event) = reader.next_event() {
    ///     let event = event?;
    ///     for chunk in session.push(&event)? {
    ///         chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    ///     }
    /// }
    /// session.finish()?;
    /// assert_eq!(output, b"<r>text &amp; more</r>");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// An input cannot be dropped while its output iterator still borrows it:
    ///
    /// ```compile_fail
    /// use exemel::{model::XmlEvent, c14n::CanonicalizationEngine};
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let engine = CanonicalizationEngine::builder().build();
    /// let mut session = engine.canonicalize_events(&memory);
    /// let event = XmlEvent::text("borrowed");
    /// let mut chunks = session.push(&event).unwrap();
    /// drop(event);
    /// chunks.next();
    /// ```
    ///
    /// Another input cannot be submitted while its iterator remains in use:
    ///
    /// ```compile_fail
    /// use exemel::{model::{EventKind, XmlEvent}, c14n::CanonicalizationEngine};
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let engine = CanonicalizationEngine::builder().build();
    /// let mut session = engine.canonicalize_events(&memory);
    /// let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
    /// let mut chunks = session.push(&event).unwrap();
    /// let next = session.push(&XmlEvent::new(EventKind::EndDocument));
    /// chunks.next();
    /// ```
    pub fn canonicalize_events<'a>(
        &self,
        memory: &'a (dyn Memory + Sync),
    ) -> EventCanonicalizer<'a> {
        EventCanonicalizer::new(self, memory)
    }

    /// Starts a session that canonicalizes encoded XML bytes with the default reader options.
    ///
    /// The session uses the default parser limits and DTD policy of
    /// [`ReaderOptions`](crate::stream::ReaderOptions).
    /// To set other options, use [`Self::canonicalize_bytes_with_options`].
    /// See [`ByteCanonicalizer`](super::ByteCanonicalizer) for the session rules.
    ///
    /// # Examples
    ///
    /// The input can split a tag or a reference across chunks:
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::c14n::CanonicalizationEngine;
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let engine = CanonicalizationEngine::builder().build();
    /// let mut session = engine.canonicalize_bytes(&memory);
    /// let mut output = Vec::new();
    /// for input in [b"<r>".as_slice(), b"text &amp; more</r>"] {
    ///     for chunk in session.push(input)? {
    ///         chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    ///     }
    /// }
    /// for chunk in session.finish()? {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<r>text &amp; more</r>");
    /// # Ok(())
    /// # }
    /// ```
    #[cfg(feature = "std")]
    pub fn canonicalize_bytes<'a>(
        &self,
        memory: &'a (dyn Memory + Sync),
    ) -> super::ByteCanonicalizer<'a> {
        super::ByteCanonicalizer::new(self, crate::stream::ReaderOptions::default(), memory)
    }

    /// Starts a session that canonicalizes encoded XML bytes with the given reader options.
    ///
    /// The session copies the reader options. Internal DTDs stay supported by default.
    /// The session never fetches external resources.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::c14n::CanonicalizationEngine;
    /// use exemel::stream::ReaderOptions;
    ///
    /// let engine = CanonicalizationEngine::builder().build();
    /// let memory = GlobalPool::new();
    /// let options = ReaderOptions::hardened();
    /// let mut session = engine.canonicalize_bytes_with_options(&options, &memory)?;
    /// let mut output = Vec::new();
    /// for chunk in session.push(b"<note>hi</note>")? {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// for chunk in session.finish()? {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<note>hi</note>");
    ///
    /// let recovering = ReaderOptions::default().with_recover(true);
    /// assert!(engine.canonicalize_bytes_with_options(&recovering, &memory).is_err());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error before any input when the options turn off namespace processing,
    /// keep entity references unexpanded, or turn on recovery.
    #[cfg(feature = "std")]
    pub fn canonicalize_bytes_with_options<'a>(
        &self,
        reader_options: &crate::stream::ReaderOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Result<super::ByteCanonicalizer<'a>, CanonicalizerError> {
        reader_options.check_normalized()?;
        Ok(super::ByteCanonicalizer::new(self, *reader_options, memory))
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;
    #[cfg(not(feature = "dsig"))]
    use alloc::vec::Vec;
    use std::collections::hash_map::DefaultHasher;

    #[cfg(feature = "dsig")]
    #[test]
    fn signature_buffer_reserves_a_bounded_first_chunk() {
        for size in [1, 32, 63, 64, 65, 128] {
            let engine = CanonicalizationEngine::builder()
                .build()
                .with_output_chunk_size(NonZeroUsize::new(size).expect("nonzero chunk size"));
            let mut buffer = engine.signature_buffer();
            let reserved = buffer.capacity();
            assert_eq!(reserved, size.min(64));
            buffer.resize(reserved, 0);
            assert_eq!(buffer.capacity(), reserved);
        }
    }
    #[cfg(feature = "dsig")]
    #[test]
    fn inserted_signature_child_preserves_explicit_prefixed_undeclarations() {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<?xml version='1.1'?><root xmlns:p='urn:p'><child xmlns:p=''/></root>",
            ))
            .expect("valid XML 1.1");
        let parent = document
            .root()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("child"))
            .expect("child");
        let mut output = String::new();
        CanonicalizationEngine::builder()
            .build()
            .signature_new_child_start_tag(
                parent,
                ("ds", "SignedInfo"),
                "http://www.w3.org/2000/09/xmldsig#",
                &mut output,
            );
        assert_eq!(
            output,
            "<ds:SignedInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" xmlns:p=\"\">"
        );
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn inserted_signature_child_omits_implicit_xml_and_shadowed_prefix_bindings() {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<root xmlns='urn:default' xmlns:ds='urn:old' xmlns:p='urn:p'/>",
            ))
            .expect("valid source");
        let parent = document
            .root()
            .as_node()
            .child_elements()
            .next()
            .expect("root")
            .as_node();
        let mut output = String::new();
        CanonicalizationEngine::builder()
            .build()
            .signature_new_child_start_tag(
                parent,
                ("ds", "SignedInfo"),
                "http://www.w3.org/2000/09/xmldsig#",
                &mut output,
            );
        assert_eq!(
            output,
            "<ds:SignedInfo xmlns=\"urn:default\" xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" xmlns:p=\"urn:p\">"
        );
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn signature_comment_overrides_share_prefix_storage_and_preserve_chunk_limits() {
        let listed: Vec<String> = (0..64).map(|index| format!("p{index}")).collect();
        let engine = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(&listed)
            .comments(true)
            .build();
        let size = NonZeroUsize::new(7).expect("positive chunk size");
        let adjusted = engine
            .clone()
            .with_comments(false)
            .with_output_chunk_size(size);
        assert!(engine.comments());
        assert!(!adjusted.comments());
        assert_eq!(adjusted.mode(), engine.mode());
        assert_eq!(adjusted.output_chunk_size(), size);
        assert_eq!(adjusted.inclusive_prefixes(), engine.inclusive_prefixes());
        assert!(Arc::ptr_eq(
            engine.sorted_prefixes.as_ref().expect("sorted prefixes"),
            adjusted
                .sorted_prefixes
                .as_ref()
                .expect("shared sorted prefixes")
        ));
        assert!(Arc::ptr_eq(
            engine
                .configuration
                .inclusive_prefixes
                .as_ref()
                .expect("inclusive prefixes"),
            adjusted
                .configuration
                .inclusive_prefixes
                .as_ref()
                .expect("shared inclusive prefixes"),
        ));
    }

    #[test]
    fn large_prefix_lists_find_every_listed_prefix_and_no_other() {
        let listed: Vec<String> = (0..64).map(|i| format!("p{i}")).collect();
        let engine = CanonicalizationEngine::builder()
            .inclusive_prefixes(&listed)
            .build();
        assert_eq!(engine, engine.clone());
        assert!(format!("{engine:?}").contains("sorted_prefixes: Some(["));
        for prefix in &listed {
            assert!(engine.includes_prefix(Some(prefix)));
        }
        for absent in ["p64", "p", "p00", "q1", "", "#default", "P1", "p1 "] {
            assert!(!engine.includes_prefix(Some(absent)), "{absent}");
        }
        assert!(!engine.includes_prefix(None));
    }

    #[test]
    fn three_prefix_lookup_checks_each_member() {
        let engine = CanonicalizationEngine::builder()
            .inclusive_prefixes(["first", "middle", "last"])
            .build();
        for prefix in ["first", "middle", "last"] {
            assert!(engine.includes_prefix(Some(prefix)), "{prefix}");
        }
        assert!(!engine.includes_prefix(Some("absent")));
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn inserted_signature_child_never_serializes_explicit_xml_bindings() {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<root xmlns:xml='http://www.w3.org/XML/1998/namespace'/>",
            ))
            .expect("valid explicit reserved binding");
        let mut output = String::new();
        CanonicalizationEngine::builder()
            .build()
            .signature_new_child_start_tag(
                document.document_element().expect("root").as_node(),
                ("ds", "SignedInfo"),
                "urn:signature",
                &mut output,
            );
        assert_eq!(output, "<ds:SignedInfo xmlns:ds=\"urn:signature\">");
    }

    #[test]
    fn prefix_lookup_preserves_order_duplicates_default_aliases_and_hash_input() {
        for prefixes in [
            vec![],
            vec!["p"],
            vec!["#default"],
            vec![""],
            vec!["p", "p"],
            vec!["z", "#default", "a", ""],
            vec!["z", "p", "a", "p", "#default"],
        ] {
            let engine = CanonicalizationEngine::builder()
                .inclusive_prefixes(&prefixes)
                .build();
            let independently_built = CanonicalizationEngine::builder()
                .inclusive_prefixes(&prefixes)
                .build();
            assert_eq!(engine, independently_built);
            assert_eq!(engine.inclusive_prefixes(), prefixes);
            for prefix in [
                None,
                Some(""),
                Some("#default"),
                Some("p"),
                Some("a"),
                Some("missing"),
            ] {
                let expected = prefixes.iter().any(|listed| {
                    prefix.map_or_else(
                        || listed.is_empty() || *listed == "#default",
                        |prefix| *listed == prefix,
                    )
                });
                assert_eq!(engine.includes_prefix(prefix), expected);
                assert_eq!(engine.clone().includes_prefix(prefix), expected);
            }
            let mut old = DefaultHasher::new();
            engine.configuration.hash(&mut old);
            engine.inclusive_default.hash(&mut old);
            let sorted = (prefixes.len() > 4).then(|| {
                let mut sorted = engine.inclusive_prefixes().to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                Arc::<[String]>::from(sorted)
            });
            sorted.as_deref().hash(&mut old);
            let mut actual = DefaultHasher::new();
            engine.hash(&mut actual);
            assert_eq!(actual.finish(), old.finish());
            assert_eq!(engine, engine.clone());
        }
        assert_ne!(
            CanonicalizationEngine::builder()
                .inclusive_prefixes(["p", "q"])
                .build(),
            CanonicalizationEngine::builder()
                .inclusive_prefixes(["q", "p"])
                .build()
        );
    }
}
