//! `XInclude` 1.1 processing (<https://www.w3.org/TR/xinclude-11/>).
//!
//! Both stores can load inclusions while a parser builds a document. With `readwrite-dom`,
//! `Document::xinclude_session` expands an existing editable document in place. The caller
//! answers each request and does all resource I/O. The session parses XML resources and inserts
//! `parse="text"` resources as text. An `xpointer` or a `fragid` can select part of an XML
//! resource.
//!
//! The processing expands nested inclusions. If an inclusion has the same resolved location and
//! `xpointer` as an enclosing inclusion, that is a fatal loop error. If loading fails and the
//! inclusion has an `xi:fallback` child, the content of the fallback replaces the inclusion.
//! `XInclude` 1.1 uses the same namespace URI as `XInclude` 1.0.

#[cfg(feature = "readwrite-dom")]
use crate::{Atom, NodeKind, XML_NS_URI};
use crate::{Error, Position};
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::{Interner, Result, XmlEvent, uri};
#[cfg(feature = "readwrite-dom")]
use crate::{reader::DriveErrorCause, sink::forward_event, stream::adapters::StringEventReader};
#[cfg(feature = "readwrite-dom")]
use alloc::collections::BTreeMap;
use alloc::string::ToString;
#[cfg(feature = "readwrite-dom")]
use alloc::vec;
#[cfg(feature = "readwrite-dom")]
use alloc::vec::Vec;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use alloc::{format, string::String};
#[cfg(feature = "readwrite-dom")]
use core::mem;

#[cfg(feature = "readwrite-dom")]
use crate::dom::{Document, Navigator, NodeHandle, NodeRef};

#[cfg(feature = "readwrite-dom")]
pub(super) struct IsolatedSelection {
    pub(super) document: Document,
    pub(super) holder: NodeHandle,
    pub(super) handles: BTreeMap<NodeHandle, NodeHandle>,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod event_engine;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod event_fixups;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
pub(super) mod event_load_builder;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod event_tape;
mod include_details;
mod include_request;
mod include_selection;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod inclusion_engine;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod selection;
#[cfg(feature = "readwrite-dom")]
pub(super) mod session;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
mod xinclude_session;
pub use include_details::IncludeParseMode;
pub use include_request::IncludeRequest;
pub use include_selection::IncludeSelection;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
pub(super) use inclusion_engine::InclusionEngine;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
pub(super) use xinclude_session::SessionDriver;
#[cfg(feature = "readwrite-dom")]
pub use xinclude_session::XIncludeSession;

/// The `XInclude` 1.1 namespace URI (unchanged from `XInclude` 1.0).
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
const XINCLUDE_NS: &str = "http://www.w3.org/2001/XInclude";

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
const XINCLUDE_LOCAL_ATTRIBUTES_NS: &str = "http://www.w3.org/2001/XInclude/local-attributes";

/// Settings for `XInclude` processing: context attributes and reader options.
///
/// Use these options with `DocumentOptions::with_xinclude` to load inclusions while a parser
/// builds a document. Use them with `Document::xinclude_session` to expand an existing editable
/// document.
///
/// When the session moves content from a resource into the document, the content can lose its
/// base URI and its language. Two fix-ups keep this context:
///
/// - The base fix-up adds an `xml:base` attribute with the URI of the resource.
/// - The language fix-up adds an `xml:lang` attribute with the language of the resource.
///
/// Both fix-ups are off by default. [`with_fixups`](Self::with_fixups) turns both on. If the
/// resources have meaningful base URIs, turn on the base fix-up.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let options = XIncludeOptions::with_fixups().with_lang_fixup(false);
/// assert!(options.base_fixup());
/// assert!(!options.lang_fixup());
///
/// let xml = concat!(
///     r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude">"#,
///     r#"<xi:include href="a/p.xml"/></doc>"#,
/// );
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let mut session = doc.xinclude_session(&options);
/// session.set_base_uri("https://example.test/main.xml")?;
/// session.next().ok_or("missing request")??.provide_xml("<p/>")?;
/// session.finish()?;
/// assert!(doc.to_xml_string()?.contains(r#"<p xml:base="https://example.test/a/p.xml">"#));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct XIncludeOptions {
    base_fixup: bool,
    lang_fixup: bool,
    reader_options: Option<crate::stream::ReaderOptions>,
}

impl XIncludeOptions {
    /// Creates options with both fix-ups off and no reader options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates options with the base fix-up and the language fix-up on.
    #[must_use]
    pub const fn with_fixups() -> Self {
        Self {
            base_fixup: true,
            lang_fixup: true,
            reader_options: None,
        }
    }

    /// Returns the reader options for XML resources that the caller supplies as text.
    ///
    /// If [`with_reader_options`](Self::with_reader_options) did not set reader options, this
    /// method returns the default reader options.
    #[must_use]
    pub fn reader_options(&self) -> crate::stream::ReaderOptions {
        self.reader_options.unwrap_or_default()
    }

    /// Returns these options with the reader options for included XML text.
    ///
    /// The session uses these reader options for XML that the caller supplies as a string or in
    /// chunks. A parsed document or a stream of events keeps the parsing rules that the caller
    /// used to make it. If you do not set reader options, two cases apply:
    ///
    /// - A parser with `DocumentOptions::with_xinclude` uses the reader options of those
    ///   `DocumentOptions`.
    /// - `Document::xinclude_session` uses the default reader options.
    #[must_use]
    pub const fn with_reader_options(mut self, options: crate::stream::ReaderOptions) -> Self {
        self.reader_options = Some(options);
        self
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) const fn has_reader_options(&self) -> bool {
        self.reader_options.is_some()
    }

    /// These options, using `host` for included text when no reader policy is set.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) const fn inheriting_reader_options(
        mut self,
        host: crate::stream::ReaderOptions,
    ) -> Self {
        if self.reader_options.is_none() {
            self.reader_options = Some(host);
        }
        self
    }

    /// Returns `true` if the base fix-up is on.
    #[must_use]
    pub const fn base_fixup(&self) -> bool {
        self.base_fixup
    }

    /// Returns `true` if the language fix-up is on.
    #[must_use]
    pub const fn lang_fixup(&self) -> bool {
        self.lang_fixup
    }

    /// Returns these options with the base fix-up on (`true`) or off (`false`).
    ///
    /// When the fix-up is on, each top-level included element gets an `xml:base` attribute,
    /// unless it already has one. The value is the final URI of the resource, or else its
    /// resolved `href`. Relative references inside the included content then still resolve
    /// correctly.
    #[must_use]
    pub const fn with_base_fixup(mut self, base_fixup: bool) -> Self {
        self.base_fixup = base_fixup;
        self
    }

    /// Returns these options with the language fix-up on (`true`) or off (`false`).
    ///
    /// When the fix-up is on, each top-level included element gets an `xml:lang` attribute,
    /// unless it already has one. The value is the language that the element has in the
    /// resource. So the language stays correct when an `xpointer` selects an element deep
    /// inside the resource.
    #[must_use]
    pub const fn with_lang_fixup(mut self, lang_fixup: bool) -> Self {
        self.lang_fixup = lang_fixup;
        self
    }
}

fn xi_error(message: &str) -> Error {
    Error::xinclude(Position::START).with_context(message.to_string())
}

/// Rejects `parse="text"` resource text that has a character XML does not allow in a document of
/// this version (`XInclude` 1.0 §4.3 makes this a fatal error).
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn xi_check_text_chars(text: &str, xml11: bool) -> Result<()> {
    if text.chars().all(|c| crate::chars::is_char(c, xml11)) {
        Ok(())
    } else {
        Err(xi_error(
            "XInclude text resource contains a character that XML does not allow",
        ))
    }
}

/// Cumulative resource budget for one inclusion operation.
/// Depth, expansion count, and total acquired bytes are independently capped.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
struct XiBudget {
    /// Nesting depth of the expansions currently in progress.
    depth: usize,
    /// `xi:include` elements expanded so far in this run.
    expansions: usize,
    /// Total bytes of resolved resource text acquired so far in this run.
    bytes: usize,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
impl XiBudget {
    /// Maximum nesting of one `xi:include` inside another's included content or `xi:fallback`.
    /// Every included resource is itself a fresh depth-1 document, so the reader's `max_depth` is
    /// no defence here.
    ///
    /// Expansion is iterative. This cap bounds nested resource dependencies, not native frames.
    const MAX_DEPTH: usize = 64;
    /// Maximum number of `xi:include` elements expanded across a whole run.
    const MAX_EXPANSIONS: usize = 10_000;
    /// Maximum total resource text acquired across a whole run.
    const MAX_BYTES: usize = 16 * 1024 * 1024;

    const fn new() -> Self {
        Self {
            depth: 0,
            expansions: 0,
            bytes: 0,
        }
    }

    /// Account for one more in-progress expansion.
    fn enter(&mut self) -> Result<()> {
        if self.depth >= Self::MAX_DEPTH {
            return Err(xi_error("XInclude nesting is too deep"));
        }
        if self.expansions >= Self::MAX_EXPANSIONS {
            return Err(xi_error("XInclude expansion budget exceeded"));
        }
        self.depth += 1;
        self.expansions += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Account for `len` bytes of newly acquired resource text.
    fn charge(&mut self, len: usize) -> Result<()> {
        self.bytes = self.bytes.saturating_add(len);
        if self.bytes > Self::MAX_BYTES {
            return Err(xi_error("XInclude expansion size budget exceeded"));
        }
        Ok(())
    }
}

/// Charges one XML resource the larger of its input length and its expanded event weight.
///
/// Entity expansion can make parsed content much larger than the supplied text, so text and chunk
/// answers pay for what they add to the result, as event answers do.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
#[derive(Debug, Default)]
struct ResourceCharge {
    input: usize,
    expanded: usize,
    charged: usize,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
impl ResourceCharge {
    /// Account for `len` more bytes of supplied resource text.
    fn input(&mut self, budget: &mut XiBudget, len: usize) -> Result<()> {
        self.input = self.input.saturating_add(len);
        self.settle(budget)
    }

    /// Account for one parsed event of the resource.
    fn event(
        &mut self,
        budget: &mut XiBudget,
        event: &XmlEvent<'_>,
        names: &Interner,
    ) -> Result<()> {
        self.expanded = self.expanded.saturating_add(event_weight(event, names));
        self.settle(budget)
    }

    fn settle(&mut self, budget: &mut XiBudget) -> Result<()> {
        let owed = self.input.max(self.expanded);
        let due = owed - self.charged;
        self.charged = owed;
        budget.charge(due)
    }
}

/// Parse the buffered text of an included XML resource, passing each event to `on_event`.
///
/// Returns `true` when the resource is complete and `false` when the reader needs more input.
/// Included XML cannot ask for external entities.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn read_included_xml(
    reader: &mut crate::reader::PushReader,
    input: &str,
    complete: bool,
    mut on_event: impl FnMut(&XmlEvent<'_>, &Interner) -> Result<()>,
) -> Result<bool> {
    use crate::reader::PushReaderStep;
    loop {
        match reader.next_event(input, complete) {
            PushReaderStep::Event(event) => on_event(&event, reader.interner())?,
            PushReaderStep::NeedMore => return Ok(false),
            PushReaderStep::Eof => return Ok(complete),
            PushReaderStep::Error(error) => return Err(error),
            PushReaderStep::NeedResource(_) => {
                return Err(xi_error("included XML requested an external entity"));
            }
        }
    }
}

/// The parsed attributes of one `xi:include` element.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
struct IncludeSpec<'a> {
    href: Option<&'a str>,
    parse: &'a str,
    xpointer: Option<&'a str>,
    fragid: Option<&'a str>,
    set_xml_id: Option<&'a str>,
    accept: Option<&'a str>,
    accept_language: Option<&'a str>,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
impl IncludeSpec<'_> {
    fn effective_xpointer(&self) -> Option<&str> {
        self.xpointer.or(self.fragid)
    }
}

/// The owned form of [`IncludeSpec`], read from the element in one pass.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
struct IncludeAttrs {
    href: Option<String>,
    parse: String,
    xpointer: Option<String>,
    fragid: Option<String>,
    set_xml_id: Option<String>,
    accept: Option<String>,
    accept_language: Option<String>,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
impl IncludeAttrs {
    fn spec(&self) -> IncludeSpec<'_> {
        IncludeSpec {
            href: self.href.as_deref(),
            parse: &self.parse,
            xpointer: self.xpointer.as_deref(),
            fragid: self.fragid.as_deref(),
            set_xml_id: self.set_xml_id.as_deref(),
            accept: self.accept.as_deref(),
            accept_language: self.accept_language.as_deref(),
        }
    }
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
#[derive(Clone)]
struct AttributeCopy {
    uri: Option<String>,
    prefix: Option<String>,
    local: String,
    value: String,
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
#[derive(Clone, Copy)]
enum ParseMode {
    Xml,
    Text,
}

#[cfg(feature = "readwrite-dom")]
impl Document {
    /// Starts an `XInclude` expansion of this document, with no resource I/O.
    ///
    /// The returned [`XIncludeSession`] finds the `xi:include` elements and returns a request
    /// for each one. You answer each request with XML or text, whole or in chunks. The session
    /// expands nested inclusions after you supply the parent resource. The document stays
    /// borrowed until you drop the session or call its `finish` method.
    ///
    /// Call [`XIncludeSession::finish`] to check that every inclusion is complete. If the
    /// session fails or you stop early, the document keeps the inclusions that are done.
    ///
    /// One session allows at most 64 levels of nested inclusions, 10,000 inclusions in total,
    /// and 16 MiB of resource content. For a general `XPointer` expression, the session returns
    /// a request with [`IncludeRequest::selection`] set. Evaluate the expression outside the
    /// document, and answer with [`IncludeRequest::provide_selection`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(feature = "readwrite-dom")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::dom::{Document, XIncludeOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="p"/></doc>"#;
    /// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let mut session = doc.xinclude_session(&XIncludeOptions::new());
    /// while let Some(request) = session.next() {
    ///     request?.provide_xml("<p>Hello</p>")?;
    /// }
    /// session.finish()?;
    /// let expected = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><p>Hello</p></doc>"#;
    /// assert_eq!(doc.to_xml_string()?, expected);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "readwrite-dom"))]
    /// # fn main() {}
    /// ```
    ///
    /// The session does not accept a callback that evaluates selections:
    ///
    /// ```compile_fail,E0599
    /// use exemel::dom::{Document, NodeHandle, XIncludeOptions};
    /// let mut doc = Document::new().unwrap();
    /// doc.xinclude_session_with_xpointer(
    ///     &XIncludeOptions::default(), &|_, _| None::<Vec<NodeHandle>>,
    /// );
    /// ```
    #[must_use]
    pub fn xinclude_session(&mut self, options: &XIncludeOptions) -> XIncludeSession<'_> {
        self.note_edit();
        XIncludeSession::new(self, *options)
    }

    /// The `xi:include` attributes this element carries, owned so the borrow of `self` ends here.
    fn xi_include_attrs(&self, inc: NodeHandle) -> IncludeAttrs {
        IncludeAttrs {
            href: self.attribute(inc, "href").map(String::from),
            parse: self
                .attribute(inc, "parse")
                .unwrap_or("application/xml")
                .to_string(),
            xpointer: self.attribute(inc, "xpointer").map(String::from),
            fragid: self.attribute(inc, "fragid").map(String::from),
            set_xml_id: self.attribute(inc, "set-xml-id").map(String::from),
            accept: self.attribute(inc, "accept").map(String::from),
            accept_language: self.attribute(inc, "accept-language").map(String::from),
        }
    }

    /// Move `holder`'s children in front of `inc`, then drop `inc` and whatever it still owns.
    fn xi_splice_children_of(&mut self, inc: NodeHandle, holder: NodeHandle) -> Result<()> {
        let children: Vec<NodeHandle> = self.cursor_children(holder).collect();
        self.xi_replace(inc, children)
    }

    /// Put `nodes` in place of `inc`, then drop `inc` and whatever it still owns.
    ///
    /// The character data comes out as if the result had been parsed in place: spliced empty text
    /// nodes are dropped, and each run of adjacent text and CDATA nodes, including the neighbours of
    /// `inc`, merges into its first node.
    fn xi_replace(&mut self, inc: NodeHandle, nodes: Vec<NodeHandle>) -> Result<()> {
        let before = self.cursor_prev_sibling(inc);
        let after = self.cursor_next_sibling(inc);
        let parent = self.cursor_parent(inc);
        for node in nodes {
            self.insert_before(inc, node);
        }
        self.detach(inc);
        let mut next = before.or_else(|| parent.and_then(|parent| self.cursor_first_child(parent)));
        let mut run = None;
        while let Some(node) = next {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 d8ee51ecddbf: The inclusion walk must advance through siblings or ancestors, or leave its completed search.")]
            next = self.cursor_next_sibling(node);
            let spliced = Some(node) != before && Some(node) != after;
            if spliced && self.kind(node) == NodeKind::Text && self.node_text(node) == Some("") {
                self.detach(node);
                continue;
            }
            let merged = match run {
                Some(head) => self.merge_char_data(head, node)?,
                None => false,
            };
            if !merged {
                run = self.kind(node).is_character_data().then_some(node);
            }
            if Some(node) == after {
                break;
            }
        }
        Ok(())
    }

    /// Parse `text` as XML and append the result under `holder`, passing each event to `charge`
    /// before it is appended.
    fn xi_parse_into(
        &mut self,
        holder: NodeHandle,
        text: &str,
        options: &crate::stream::ReaderOptions,
        mut charge: impl FnMut(&XmlEvent<'_>, &Interner) -> Result<()>,
    ) -> Result<()> {
        let mut reader = StringEventReader::from_str_with_options(text, options);
        let mut sink = self.append_sink(holder);
        sink.reserve_ahead();
        sink.isolate_namespaces();
        reader
            .drive_raw_events(|event, names| {
                charge(event, names)?;
                forward_event(event, names, &mut sink).map_err(Error::from)
            })
            .map_err(|e| match e.into_cause() {
                DriveErrorCause::Parse(error) => *error,
                DriveErrorCause::Sink(error) => error,
            })
    }

    /// Parse a resource under a temporary holder element and return the holder.
    ///
    /// The holder is attached under `inc` during expansion so nested inclusions share the arena,
    /// isolated before any caller-evaluated `xpointer()` selection, and removed again by
    /// [`Self::xi_splice_included`].
    fn xi_parse_resource(
        &mut self,
        inc: NodeHandle,
        text: &str,
        options: &crate::stream::ReaderOptions,
        charge: impl FnMut(&XmlEvent<'_>, &Interner) -> Result<()>,
    ) -> Result<NodeHandle> {
        let tmp = self.create_element_handle("__xinclude__")?;
        self.append_child(inc, tmp);
        if let Err(error) = self.xi_parse_into(tmp, text, options, charge) {
            self.detach(tmp);
            return Err(error);
        }
        Ok(tmp)
    }

    /// Replace `inc` with the resource text, for `parse="text"`.
    fn xi_include_text(&mut self, inc: NodeHandle, text: &str, recover: bool) -> Result<()> {
        let node = self.create_text_handle(text)?;
        self.xi_check_document_level(inc, [node], recover)?;
        self.xi_replace(inc, vec![node])
    }

    /// Fix up selected nodes and put them in place of `inc`.
    #[expect(clippy::too_many_arguments, reason = "internal XInclude splice helper")]
    fn xi_splice_included(
        &mut self,
        inc: NodeHandle,
        tmp: NodeHandle,
        href: &str,
        spec: &IncludeSpec<'_>,
        options: XIncludeOptions,
        clear_default_namespace: bool,
        selected: Vec<NodeHandle>,
    ) -> Result<()> {
        let copied_attributes = self.xi_copyable_attributes(inc);
        self.xi_apply_fixups(
            &selected,
            href,
            tmp,
            options,
            spec.set_xml_id,
            &copied_attributes,
            clear_default_namespace,
        )?;
        // Removing `inc` also removes `tmp` (its child) and any unselected resource nodes.
        self.xi_replace(inc, selected)
    }

    /// The first `xi:fallback` child of an include, if any.
    fn xi_fallback_child(&self, inc: NodeHandle) -> Option<NodeHandle> {
        self.cursor_children(inc).find(|&c| {
            (
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Dec13 972139900159: Only element and attribute nodes have an expanded namespace, and this traversal only visits child-axis nodes.")]
                self.kind(c) == NodeKind::Element && self.namespace_uri(c) == Some(XINCLUDE_NS)
            ) && self.local_name(c) == Some("fallback")
        })
    }

    /// The namespace bindings in scope at `node` after the expansion, from the outermost
    /// declaration to the innermost. An include that `replaced` accepts and its children add no
    /// bindings, because the result of the include takes their place. A redeclared prefix moves to
    /// its innermost position, and `xmlns=""` counts as a binding.
    fn xi_bindings_in_scope(
        &self,
        node: Option<NodeHandle>,
        replaced: impl Fn(NodeHandle) -> bool,
    ) -> Vec<(Option<Atom>, Atom)> {
        let mut path = Vec::new();
        let mut current = node;
        while let Some(element) = current {
            path.push(element);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec13 b0a2708b421d: The inclusion walk must advance through siblings or ancestors, or leave its completed search.")]
            current = self.cursor_parent(element);
        }
        let mut bindings = Vec::new();
        let mut parent_replaced = false;
        for &element in path.iter().rev() {
            let element_replaced = replaced(element);
            if !mem::replace(&mut parent_replaced, element_replaced) && !element_replaced {
                self.xi_push_bindings(&mut bindings, element);
            }
        }
        bindings
    }

    /// Add the namespace declarations of `element` to `bindings`, which hold the bindings in scope
    /// at its parent.
    fn xi_push_bindings(&self, bindings: &mut Vec<(Option<Atom>, Atom)>, element: NodeHandle) {
        if self.kind(element) != NodeKind::Element {
            return;
        }
        for binding @ (prefix, _) in self
            .cursor_namespaces(element)
            .filter_map(|ns| self.namespace_binding(ns))
        {
            bindings.retain(|&(existing, _)| existing != prefix);
            bindings.push(binding);
        }
    }

    /// Declare on each element child of `fallback` the bindings in scope there that the parent of
    /// `inc` does not provide after the expansion, so that the fallback content keeps its
    /// namespace context when it replaces `inc`. `replaced` accepts the enclosing includes that the
    /// expansion replaces.
    ///
    /// Each enclosing fallback already declared on its top-level elements the bindings that the
    /// result does not provide there. So the bindings at the parent of `inc` after the expansion,
    /// plus those of `inc` and `fallback`, are the bindings in scope at `fallback`.
    fn xi_inherit_fallback_namespaces(
        &mut self,
        inc: NodeHandle,
        fallback: NodeHandle,
        replaced: impl Fn(NodeHandle) -> bool,
    ) -> Result<()> {
        let enclosing = self.xi_bindings_in_scope(self.cursor_parent(inc), replaced);
        let mut inherited = enclosing.clone();
        self.xi_push_bindings(&mut inherited, inc);
        self.xi_push_bindings(&mut inherited, fallback);
        let elements: Vec<NodeHandle> = self
            .cursor_children(fallback)
            .filter(|&child| self.kind(child) == NodeKind::Element)
            .collect();
        for element in elements {
            for &binding @ (prefix, uri) in &inherited {
                let declared = self.cursor_namespaces(element).any(|ns| {
                    self.namespace_binding(ns)
                        .is_some_and(|(existing, _)| existing == prefix)
                });
                if prefix == Some(Atom::XML) || declared || enclosing.contains(&binding) {
                    continue;
                }
                self.declare_namespace_local(element.storage_index(), prefix, uri)?;
            }
        }
        Ok(())
    }

    /// Require that the replacement of a document-level `inc` is one element plus any comments
    /// and processing instructions (`XInclude` 1.1 §4.7). `nodes` is the replacement.
    ///
    /// The error is the one that the load-time engine reports for the same document. Like a
    /// recovering reader, `recover` accepts any number of elements, but not character data.
    fn xi_check_document_level(
        &self,
        inc: NodeHandle,
        nodes: impl IntoIterator<Item = NodeHandle>,
        recover: bool,
    ) -> Result<()> {
        if self
            .cursor_parent(inc)
            .is_none_or(|parent| self.kind(parent) != NodeKind::Document)
        {
            return Ok(());
        }
        let mut elements = 0usize;
        for node in nodes {
            match self.kind(node) {
                NodeKind::Element => elements += 1,
                NodeKind::Comment | NodeKind::ProcessingInstruction => {}
                NodeKind::Text if self.node_text(node) == Some("") => {}
                _ => return Err(Error::not_single_root(Position::START)),
            }
        }
        match elements {
            1 => Ok(()),
            _ if recover => Ok(()),
            0 => {
                Err(Error::well_formedness(Position::START)
                    .with_context("unexpected end of document"))
            }
            _ => Err(Error::not_single_root(Position::START)),
        }
    }

    fn is_xi_include(&self, node: NodeHandle) -> bool {
        self.namespace_uri(node) == Some(XINCLUDE_NS) && self.local_name(node) == Some("include")
    }

    /// Apply base-URI and language infoset fix-up to the top-level included elements (see
    /// [`XIncludeOptions`]). `holder` roots the parsed resource, used to find an element's
    /// inherited `xml:lang`.
    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    #[expect(clippy::too_many_arguments, reason = "internal XInclude fixup helper")]
    fn xi_apply_fixups(
        &mut self,
        selected: &[NodeHandle],
        href: &str,
        holder: NodeHandle,
        options: XIncludeOptions,
        set_xml_id: Option<&str>,
        copied_attributes: &[AttributeCopy],
        clear_default_namespace: bool,
    ) -> Result<()> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec13 387bdf1bc461: With both fixups disabled and no ID, default-namespace clear, or attribute copies, the admitted selected-node walk performs no edits.")]
        {
            !options.base_fixup
                && !options.lang_fixup
                && set_xml_id.is_none()
                && copied_attributes.is_empty()
                && !clear_default_namespace
        } {
            return Ok(());
        }
        for &n in selected {
            if self.kind(n) != NodeKind::Element {
                continue;
            }
            if clear_default_namespace && self.xi_needs_default_namespace_clear(n, holder) {
                self.declare_namespace_local(n.storage_index(), None, Atom::EMPTY)?;
            }
            if options.lang_fixup
                && !self.has_xml_attr(n, "lang")
                && let Some(lang) = self.inherited_xml_lang(n, holder)
            {
                self.set_attribute_qualified(n, Some(XML_NS_URI), Some("xml"), "lang", &lang)?;
            }
            self.xi_apply_attribute_copies(n, copied_attributes)?;
            if let Some(id) = set_xml_id {
                if id.is_empty() {
                    self.remove_xml_attr(n, "id");
                } else {
                    self.set_attribute_qualified(n, Some(XML_NS_URI), Some("xml"), "id", id)?;
                }
            }
            if options.base_fixup && !self.has_xml_attr(n, "base") {
                self.set_attribute_qualified(n, Some(XML_NS_URI), Some("xml"), "base", href)?;
            }
        }
        Ok(())
    }

    /// Whether `element` needs a local `xmlns=""` declaration when spliced into an enclosing
    /// non-empty default namespace. Returns `false` if `element` already declares a default
    /// namespace locally or inherits a non-empty default namespace from an ancestor inside
    /// `holder`.
    fn xi_needs_default_namespace_clear(&self, element: NodeHandle, holder: NodeHandle) -> bool {
        let mut current = Some(element);
        while let Some(node) = current {
            if node == holder {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                break;
            }
            if let Some((_, uri)) = self
                .cursor_namespaces(node)
                .filter_map(|ns| self.namespace_binding(ns))
                .find(|(prefix, _)| prefix.is_none())
            {
                return node != element && uri == Atom::EMPTY;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            current = self.cursor_parent(node);
        }
        true
    }

    /// Attributes copied from an `XInclude` 1.1 include element onto top-level included elements.
    fn xi_copyable_attributes(&self, inc: NodeHandle) -> Vec<AttributeCopy> {
        self.cursor_attributes(inc)
            .filter_map(|attr| {
                let expanded =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 c841cc1a799b: cursor_attributes yields only native Attribute nodes, each with a QName, expanded name, and stored value.")]
                    self.expanded_name(attr)?;
                let local = self.interner().resolve(expanded.local);
                let value =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 0282563f9566: cursor_attributes yields only native Attribute nodes, each with a QName, expanded name, and stored value.")]
                    self.node_text(attr)?;
                match expanded.namespace.map(|ns| self.interner().resolve(ns)) {
                    None | Some(XML_NS_URI) => None,
                    Some(XINCLUDE_LOCAL_ATTRIBUTES_NS) => Some(AttributeCopy {
                        uri: None,
                        prefix: None,
                        local: local.to_string(),
                        value: value.to_string(),
                    }),
                    Some(uri) => {
                        let qname =
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 469867ff284b: cursor_attributes yields only native Attribute nodes, each with a QName, expanded name, and stored value.")]
                            self.qname(attr)?;
                        Some(AttributeCopy {
                            uri: Some(uri.to_string()),
                            prefix: qname
                                .prefix
                                .map(|prefix| self.interner().resolve(prefix).to_string()),
                            local: local.to_string(),
                            value: value.to_string(),
                        })
                    }
                }
            })
            .collect()
    }

    fn xi_apply_attribute_copies(
        &mut self,
        elem: NodeHandle,
        copies: &[AttributeCopy],
    ) -> Result<()> {
        for copy in copies {
            self.set_attribute_qualified(
                elem,
                copy.uri.as_deref(),
                copy.prefix.as_deref(),
                &copy.local,
                &copy.value,
            )?;
        }
        Ok(())
    }

    /// Whether `elem` carries an `xml:`-namespaced attribute with the given local name.
    fn has_xml_attr(&self, elem: NodeHandle, local: &str) -> bool {
        self.xml_attr(elem, local).is_some()
            || self.attribute(elem, format!("xml:{local}")).is_some()
    }

    /// The value of `elem`'s `xml:`-namespaced attribute with the given local name.
    fn xml_attr(&self, elem: NodeHandle, local: &str) -> Option<&str> {
        self.cursor_attributes(elem).find_map(|a| {
            let e =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 6e2dcc07630b: cursor_attributes yields only native Attribute nodes, each with a QName, expanded name, and stored value.")]
                self.expanded_name(a)?;
            if e.namespace == Some(Atom::XML_NS_URI) && self.interner().resolve(e.local) == local {
                self.node_text(a)
            } else {
                None
            }
        })
    }

    fn remove_xml_attr(&mut self, elem: NodeHandle, local: &str) {
        let legacy_local = format!("xml:{local}");
        let attrs: Vec<NodeHandle> = self
            .cursor_attributes(elem)
            .filter(|&a| {
                self.expanded_name(a).is_some_and(|e| {
                    let attr_local = self.interner().resolve(e.local);
                    (e.namespace == Some(Atom::XML_NS_URI) && attr_local == local)
                        || (e.namespace.is_none() && attr_local == legacy_local)
                })
            })
            .collect();
        for attr in attrs {
            self.detach(attr);
        }
    }

    /// The `xml:lang` in scope for `elem` from its ancestors up to (but excluding) `holder`.
    fn inherited_xml_lang(&self, elem: NodeHandle, holder: NodeHandle) -> Option<String> {
        let mut cur = self.cursor_parent(elem);
        while let Some(a) = cur {
            if a == holder {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Dec13 52697b7d3609: The inclusion walk must advance through siblings or ancestors, or leave its completed search.")]
                break;
            }
            if let Some(lang) = self.xml_attr(a, "lang") {
                return Some(lang.to_string());
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 461545419ada: The inclusion walk must advance through siblings or ancestors, or leave its completed search.")]
            cur = self.cursor_parent(a);
        }
        None
    }

    /// Resolve an `xpointer` against the freshly-included content rooted at `holder`, returning the
    /// selected node(s). Handles a barename (`id`), the `element()` scheme (`element(/1/2)` and
    /// `element(id/2/3)`), and the id/child-sequence forms of the `xpointer()` scheme directly. An
    /// Other `xpointer()` expressions require a caller-supplied selection.
    fn xi_resolve_xpointer(&self, holder: NodeHandle, xpointer: &str) -> Result<Vec<NodeHandle>> {
        let target = if let Some(inner) = xpointer
            .strip_prefix("xpointer(")
            .and_then(|s| s.strip_suffix(')'))
        {
            self.xi_xpointer_scheme(holder, inner.trim())?
        } else if let Some(inner) = xpointer
            .strip_prefix("element(")
            .and_then(|s| s.strip_suffix(')'))
        {
            self.xi_element_scheme(holder, inner)?
        } else if is_ncname(xpointer) {
            self.xi_find_by_id(holder, xpointer)
                .ok_or_else(|| xi_error("xpointer barename did not match any id"))?
        } else {
            return Err(xi_error("unsupported xpointer scheme"));
        };
        Ok(vec![target])
    }

    fn xi_check_xpointer_selection(
        holder: NodeRef<'_, dyn Navigator + '_>,
        selected: &[NodeHandle],
    ) -> Result<()> {
        for &handle in selected {
            let node = holder.document().resolve(handle).map_err(|error| {
                xi_error(&format!(
                    "xpointer selection contains an invalid retained node handle: {error}"
                ))
            })?;
            if matches!(
                node.kind(),
                NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
            ) {
                return Err(xi_error("xpointer selection must contain child-list nodes"));
            }
            if !node.ancestors().any(|ancestor| ancestor == holder) {
                return Err(xi_error(
                    "xpointer selection contains a node outside the included resource",
                ));
            }
        }
        Ok(())
    }

    /// The `xpointer()` scheme, restricted to the id-and-child-sequence subset expressible without
    /// the `XPath` engine.
    #[rustfmt::skip]
    #[expect(clippy::blocks_in_conditions, reason = "blocks isolate exact mutation-directive AST scopes")]
    fn xi_xpointer_scheme(&self, holder: NodeHandle, inner: &str) -> Result<NodeHandle> {
        if let Some(rest) = inner.strip_prefix("id(") {
            let close = rest
                .find(')')
                .ok_or_else(|| xi_error("malformed xpointer() id() call"))?;
            let lit = rest[..close].trim();
            let id = lit
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .or_else(|| lit.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                .ok_or_else(|| xi_error("xpointer() id() argument must be a quoted string"))?;
            let mut current = self
                .xi_find_by_id(holder, id)
                .ok_or_else(|| xi_error("xpointer() id() did not match"))?;
            let steps = rest[close..]
                .strip_prefix(')')
                .expect("the located xpointer id() close delimiter remains present")
                .trim_start_matches('/');
            // Walking an empty filtered step sequence is the identity operation.
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec13 d28d75a41b4e: Walking an empty filtered child-step sequence returns the same node without errors.")]
            {
                !steps.is_empty()
            } { current = self.xi_walk_child_steps(current, steps)?; }
            Ok(current)
        } else if inner.starts_with('/') {
            self.xi_element_scheme(holder, inner)
        } else {
            Err(xi_error(
                "unsupported xpointer() expression (XPath predicates are not supported here)",
            ))
        }
    }

    /// Walk a `/`-separated sequence of 1-based child-element step numbers from `start`.
    fn xi_walk_child_steps(&self, start: NodeHandle, steps: &str) -> Result<NodeHandle> {
        let mut current = start;
        for step in steps.split('/').filter(|s| !s.is_empty()) {
            let n: usize = step
                .parse()
                .map_err(|_e| xi_error("invalid xpointer child number"))?;
            current = self
                .nth_child_element(current, n)
                .ok_or_else(|| xi_error("xpointer child number out of range"))?;
        }
        Ok(current)
    }

    /// The `element()` scheme: an optional leading id, then 1-based child-element step numbers.
    fn xi_element_scheme(&self, holder: NodeHandle, inner: &str) -> Result<NodeHandle> {
        let mut parts = inner.split('/');
        // `str::split` always yields at least one item, including for an empty input.
        let first = parts.next().unwrap_or(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 f4147e5cf4d7: str::split always yields a first item, including for an empty element() expression.")]
            "",
        );
        // Absolute (`/1/...`): the first step selects among the holder's child elements (the
        // resource's document element). Id-based (`id/...`): start at the identified element.
        let mut current = if first.is_empty() {
            holder
        } else {
            self.xi_find_by_id(holder, first)
                .ok_or_else(|| xi_error("xpointer element() id did not match"))?
        };
        for step in parts {
            let n: usize = step
                .parse()
                .map_err(|_e| xi_error("invalid xpointer element() child number"))?;
            current = self
                .nth_child_element(current, n)
                .ok_or_else(|| xi_error("xpointer element() child number out of range"))?;
        }
        if current == holder {
            return Err(xi_error("xpointer element() selected nothing"));
        }
        Ok(current)
    }

    /// The `n`-th (1-based) child element of `parent`.
    fn nth_child_element(&self, parent: NodeHandle, n: usize) -> Option<NodeHandle> {
        if n == 0 {
            return None;
        }
        self.child_elements(parent)
            .map(|element| element.as_node().handle())
            .nth(n - 1)
    }

    /// Find an element by an ID-typed attribute within the included resource.
    fn xi_find_by_id(&self, holder: NodeHandle, id: &str) -> Option<NodeHandle> {
        self.find_id_from_local(holder.storage_index(), id)
            .map(|node| self.handle_from_index(node))
    }

    fn xi_is_descendant_or_self(&self, node: NodeHandle, ancestor: NodeHandle) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 be7729cc7669: The inclusion walk must advance through siblings or ancestors, or leave its completed search.")]
            cur = self.cursor_parent(id);
        }
        false
    }
}

/// Whether `s` is a (simplified) `NCName`: a non-empty run of name characters with no colon.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn is_ncname(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
        && s.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn parse_mode(parse: &str) -> Result<ParseMode> {
    let media_type = parse
        .split_once(';')
        .map_or(parse, |(ty, _params)| ty)
        .trim();
    if media_type == "xml" || media_type == "application/xml" || media_type.ends_with("+xml") {
        Ok(ParseMode::Xml)
    } else if {
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Dec13 8be1e5a04468: text/plain is already accepted by the subsequent text/ prefix test.")]
        media_type == "text" || media_type == "text/plain"
    } || media_type.starts_with("text/")
    {
        Ok(ParseMode::Text)
    } else {
        Err(xi_error(&format!(
            "unsupported xi:include parse value {parse:?}"
        )))
    }
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn validate_accept_header(name: &str, value: Option<&str>) -> Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        Ok(())
    } else {
        Err(xi_error(&format!(
            "xi:include {name} contains characters disallowed in HTTP headers"
        )))
    }
}

/// Validate an include's attributes, yielding its `href` and parse mode.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn xi_check_spec<'a>(spec: &IncludeSpec<'a>) -> Result<(&'a str, ParseMode)> {
    let Some(href) = spec.href else {
        return Err(xi_error("xi:include without an href is not supported"));
    };
    if uri::has_control_characters(href) {
        return Err(xi_error("xi:include href contains control characters"));
    }
    validate_accept_header("accept", spec.accept)?;
    validate_accept_header("accept-language", spec.accept_language)?;
    let parse_mode = parse_mode(spec.parse)?;
    if matches!(parse_mode, ParseMode::Text) && spec.set_xml_id.is_some() {
        return Err(xi_error(
            "xi:include set-xml-id is not allowed with text processing",
        ));
    }
    Ok((href, parse_mode))
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn event_weight(event: &XmlEvent<'_>, interner: &Interner) -> usize {
    match event {
        XmlEvent::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } => {
            let mut size = interner.resolve(name.local).len().saturating_add(2);
            if let Some(prefix) = name.prefix {
                size = size.saturating_add(interner.resolve(prefix).len() + 1);
            }

            for attr in attributes {
                size = size.saturating_add(
                    interner.resolve(attr.name.local).len() + attr.value.as_str().len() + 3,
                );
                if let Some(prefix) = attr.name.prefix {
                    size = size.saturating_add(interner.resolve(prefix).len() + 1);
                }
            }
            for namespace in namespaces {
                size = size.saturating_add(interner.resolve(namespace.uri).len() + 8);
                if let Some(prefix) = namespace.prefix {
                    size = size.saturating_add(interner.resolve(prefix).len());
                }
            }
            size
        }
        XmlEvent::Text(text)
        | XmlEvent::CData(text)
        | XmlEvent::Comment(text)
        | XmlEvent::EntityReference(text) => text.as_str().len().saturating_add(1),
        XmlEvent::ProcessingInstruction { target, data } => target
            .as_str()
            .len()
            .saturating_add(data.as_str().len() + 4),
        XmlEvent::Doctype(info) => info
            .name
            .as_str()
            .len()
            .saturating_add(info.public_id.as_ref().map_or(0, |id| id.as_str().len()))
            .saturating_add(info.system_id.as_ref().map_or(0, |id| id.as_str().len()))
            .saturating_add(10),
        _ => 1,
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod xinclude_mutation_tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::needless_option_as_deref,
        clippy::unwrap_used,
        reason = "test code"
    )]
    use super::*;
    use alloc::format;
    #[cfg(feature = "readwrite-dom")]
    use alloc::vec;

    fn fallback_error<T>(result: Result<T>) -> Option<Error> {
        result.err()
    }

    #[cfg(feature = "std")]
    #[test]
    fn included_xml_reserves_streamed_growth_before_parsing_its_first_tag() {
        use crate::dom::campaign_work::{self, Work};

        let mut document =
            Document::parse(StringEventReader::from_str("<holder/>")).expect("document");
        document.shrink_to_fit();
        let holder = document
            .document_element_handle()
            .expect("holder")
            .as_node();
        let input = format!("<resource>{}</resource>", "<child/>".repeat(40));
        let (result, work) = campaign_work::observe(|| {
            document.xi_parse_into(
                holder,
                &input,
                &crate::stream::ReaderOptions::default(),
                |_, _| Ok(()),
            )
        });
        result.expect("included XML");
        let resource = document.cursor_first_child(holder).expect("resource");
        assert_eq!(document.cursor_children(resource).count(), 40);
        assert_eq!(work.get(&Work::StreamedNodeGrowth), Some(&1));
    }

    #[test]
    fn replaced_ancestors_and_their_immediate_children_contribute_no_bindings() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer xmlns:keep='urn:keep'><replace xmlns:removed='urn:removed'><fallback xmlns:ignored='urn:ignored'><leaf xmlns:leaf='urn:leaf'/></fallback></replace></outer>",
        )).unwrap();
        let outer = document.document_element_handle().unwrap().as_node();
        let replaced = document.cursor_first_child(outer).unwrap();
        let fallback = document.cursor_first_child(replaced).unwrap();
        let leaf = document.cursor_first_child(fallback).unwrap();
        let bindings = document.xi_bindings_in_scope(Some(leaf), |node| node == replaced);
        let prefixes: Vec<_> = bindings
            .iter()
            .filter_map(|(prefix, _)| prefix.map(|prefix| document.interner.resolve(prefix)))
            .collect();
        assert_eq!(prefixes, ["keep", "leaf"]);
        document.detach(outer);
        let bindings = document.xi_bindings_in_scope(Some(outer), |_| false);
        assert!(bindings.contains(&(
            document.interner.get("keep"),
            document.interner.get("urn:keep").unwrap()
        )));
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn even_an_empty_xinclude_session_invalidates_previous_signature_coverage() {
        let mut document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let observer = document.edit_observer();
        let session = document.xinclude_session(&XIncludeOptions::new());
        assert!(!observer.unchanged());
        session.finish().unwrap();
    }

    #[test]
    fn enabled_base_fixup_does_not_accidentally_enable_language_fixup() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<holder><container xml:lang='fr'><selected/></container></holder>",
        ))
        .unwrap();
        let holder = document.document_element_handle().unwrap().as_node();
        let container = document.cursor_first_child(holder).unwrap();
        let selected = document.cursor_first_child(container).unwrap();
        document
            .xi_apply_fixups(
                &[selected],
                "urn:resource",
                holder,
                XIncludeOptions::with_fixups().with_lang_fixup(false),
                None,
                &[],
                false,
            )
            .unwrap();
        assert!(document.has_xml_attr(selected, "base"));
        assert!(!document.has_xml_attr(selected, "lang"));
    }

    #[test]
    fn malformed_included_content_does_not_leave_its_temporary_holder_attached() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='part'/></r>",
        ))
        .unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        let include = document.cursor_first_child(root).unwrap();
        document
            .xi_parse_resource(
                include,
                "<partial>",
                &crate::stream::ReaderOptions::default(),
                |_, _| Ok(()),
            )
            .expect_err("incomplete resource");
        assert_eq!(document.cursor_first_child(include), None);
        assert_eq!(document.cursor_next_sibling(include), None);
    }

    #[test]
    fn fixups_leave_selected_text_and_disabled_language_untouched() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<holder><container xml:lang='fr'><r>text</r></container></holder>",
        ))
        .unwrap();
        let holder = doc.document_element_handle().unwrap().as_node();
        let root = doc
            .cursor_first_child(doc.cursor_first_child(holder).unwrap())
            .unwrap();
        let text = doc.cursor_first_child(root).unwrap();
        let nodes = doc.nodes.len();
        let options = XIncludeOptions::with_fixups();
        doc.xi_apply_fixups(
            &[text],
            "resource",
            holder,
            options,
            Some("key"),
            &[],
            false,
        )
        .unwrap();
        assert_eq!(doc.nodes.len(), nodes);
        assert_eq!(doc.node_text(text), Some("text"));
        doc.xi_apply_fixups(
            &[root],
            "resource",
            holder,
            options.with_base_fixup(false).with_lang_fixup(false),
            None,
            &[],
            false,
        )
        .unwrap();
        assert!(!doc.has_xml_attr(root, "lang"));
    }

    #[test]
    fn each_fallible_fixup_preserves_capacity_errors() {
        for mode in ["language", "copy", "id"] {
            let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<holder><container xml:lang='fr'><r/></container></holder>",
            ))
            .unwrap();
            let holder = doc.document_element_handle().unwrap().as_node();
            let root = doc
                .cursor_first_child(doc.cursor_first_child(holder).unwrap())
                .unwrap();
            doc.limit_campaign_nodes(doc.nodes.len());
            let copies = if mode == "copy" {
                vec![AttributeCopy {
                    uri: None,
                    prefix: None,
                    local: String::from("copied"),
                    value: String::from("v"),
                }]
            } else {
                vec![]
            };
            let options = XIncludeOptions::with_fixups()
                .with_base_fixup(false)
                .with_lang_fixup(mode == "language");
            let error = doc
                .xi_apply_fixups(
                    &[root],
                    "resource",
                    holder,
                    options,
                    (mode == "id").then_some("key"),
                    &copies,
                    false,
                )
                .unwrap_err();
            assert!(error.is_capacity_exceeded(), "{mode}: {error}");
        }
    }

    #[test]
    fn splice_skips_empty_inserted_text_before_coalescing_and_propagates_length_errors() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><include/>b</r>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let include = doc.cursor_first_child(root).unwrap();
        let empty = doc.create_text_handle("").unwrap();
        let value = doc.create_text_handle("x").unwrap();
        doc.xi_replace(include, vec![empty, value]).unwrap();
        assert_eq!(doc.cursor_children(root).count(), 1);
        assert_eq!(
            doc.node_text(doc.cursor_first_child(root).unwrap()),
            Some("xb")
        );
        assert_eq!(doc.cursor_parent(empty), None);
        assert_eq!(doc.cursor_parent(value), Some(root));

        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r>a<include/>b</r>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let include = doc.cursor_children(root).nth(1).unwrap();
        let value = doc.create_text_handle("x").unwrap();
        doc.limit_campaign_text_length(1);
        assert!(
            doc.xi_replace(include, vec![value])
                .unwrap_err()
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn public_xpointer_attribute_updates_do_not_strip_non_slash_characters() {
        for extra in ["x", "\0"] {
            let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></r>",
            ))
            .unwrap();
            let include = doc
                .document_element()
                .unwrap()
                .as_node()
                .first_child()
                .unwrap()
                .handle();
            doc.edit(include)
                .unwrap()
                .into_element()
                .unwrap()
                .set_attribute("xpointer", format!("xpointer(id('key'){extra}/1)"))
                .unwrap();
            let options = XIncludeOptions::default();
            let mut session = doc.xinclude_session(&options);
            let request = session.next().unwrap().unwrap();
            request.provide_xml("<r xml:id='key'><child/></r>").unwrap();
            let selection = session
                .next()
                .expect("malformed builtin steps require external selection")
                .unwrap();
            assert!(selection.selection().is_some());
            let error = selection.unavailable().unwrap_err();
            assert!(error.to_string().contains("child number"), "{error}");
        }
    }

    #[test]
    fn pi_and_doctype_weights_enforce_the_resource_byte_boundary() {
        let names = Interner::new();
        let pi = XmlEvent::ProcessingInstruction {
            target: crate::XmlText::from("p"),
            data: crate::XmlText::from("d"),
        };
        let mut budget = XiBudget::new();
        budget.bytes = XiBudget::MAX_BYTES - 6;
        budget.charge(event_weight(&pi, &names)).unwrap();
        let doctype = XmlEvent::Doctype(crate::DoctypeInfo {
            name: crate::XmlText::from("r"),
            public_id: None,
            system_id: None,
        });
        assert_eq!(event_weight(&doctype, &names), 11);
        assert_eq!(event_weight(&XmlEvent::EndDocument, &names), 1);
        let mut budget = XiBudget::new();
        budget.bytes = XiBudget::MAX_BYTES - 10;
        assert!(budget.charge(event_weight(&doctype, &names)).is_err());
    }

    #[test]
    fn event_charges_and_helper_holder_admission_preserve_the_exact_failure() {
        let mut charge = ResourceCharge::default();
        let mut budget = XiBudget::new();
        charge
            .event(
                &mut budget,
                &XmlEvent::Text(crate::XmlText::from("abc")),
                &Interner::new(),
            )
            .expect("text charge");
        assert_eq!(budget.bytes, 4);
        for text in [false, true] {
            let mut document = Document::parse(StringEventReader::from_str("<r><include/></r>"))
                .expect("document");
            let include = document
                .document_element()
                .expect("root")
                .as_node()
                .child_elements()
                .next()
                .expect("include")
                .as_node()
                .handle();
            document.limit_campaign_nodes(document.nodes.len());
            let result = if text {
                document.xi_include_text(include, "text", false)
            } else {
                document
                    .xi_parse_resource(
                        include,
                        "<payload/>",
                        &crate::stream::ReaderOptions::default(),
                        |_, _| Ok(()),
                    )
                    .map(|_| ())
            };
            assert!(
                result
                    .expect_err("replacement cannot fit")
                    .is_capacity_exceeded()
            );
        }
    }

    #[test]
    fn xml_attribute_helpers_distinguish_foreign_unqualified_and_legacy_xml_spellings() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:foreign' p:id='foreign' p:base='foreign-base'/>",
        ))
        .expect("document");
        let root = document.document_element_handle().expect("root").as_node();
        assert_eq!(document.xml_attr(root, "base"), None);
        document
            .set_attribute(root, "xml:id", "legacy")
            .expect("legacy ID");
        assert!(document.has_xml_attr(root, "id"));
        document.remove_xml_attr(root, "id");
        assert!(!document.has_xml_attr(root, "id"));
        assert!(
            document
                .cursor_attributes(root)
                .any(|attr| document.namespace_uri(attr) == Some("urn:foreign")
                    && document.local_name(attr) == Some("id")
                    && document.node_text(attr) == Some("foreign"))
        );
        document
            .set_attribute_ns(
                root,
                Some("urn:foreign"),
                Some("p"),
                "xml:id",
                "foreign-colon",
            )
            .expect("literal local spelling");
        document.remove_xml_attr(root, "id");
        assert!(
            document
                .cursor_attributes(root)
                .any(|attr| document.namespace_uri(attr) == Some("urn:foreign")
                    && document.local_name(attr) == Some("xml:id")
                    && document.node_text(attr) == Some("foreign-colon"))
        );
    }

    #[test]
    fn namespace_inheritance_keeps_the_nearest_binding_and_explicit_empty_default_scope() {
        let mut document = Document::parse(
            StringEventReader::from_str(
                r#"<r xmlns:p="urn:outer" xmlns="urn:default"><a xmlns:p="urn:inner"><xi:include xmlns:xi="http://www.w3.org/2001/XInclude" xmlns="" xmlns:xml="http://www.w3.org/XML/1998/namespace" href="resource"><xi:other/><xi:fallback><kept/></xi:fallback></xi:include></a></r>"#,
            )
        ).expect("document");
        let root = document.document_element_handle().expect("root").as_node();
        let branch = document.cursor_children(root).next().expect("branch");
        let include = document.cursor_children(branch).next().expect("include");
        let fallback = document
            .xi_fallback_child(include)
            .expect("the actual fallback");
        assert_eq!(document.local_name(fallback), Some("fallback"));
        let mut bindings = Vec::new();
        document.xi_push_bindings(&mut bindings, document.root);
        assert_eq!(bindings, Vec::<(Option<Atom>, Atom)>::new());
        let bindings = document.xi_bindings_in_scope(Some(branch), |_| false);
        let prefix = document.interner.get("p").expect("prefix");
        let inner = document.interner.get("urn:inner").expect("URI");
        assert_eq!(
            bindings.iter().filter(|(p, _)| *p == Some(prefix)).count(),
            1
        );
        assert!(bindings.contains(&(Some(prefix), inner)));
        let kept = document
            .cursor_children(fallback)
            .next()
            .expect("fallback child");
        document
            .xi_inherit_fallback_namespaces(include, fallback, |_| false)
            .expect("inherit");
        assert!(
            document
                .cursor_namespaces(kept)
                .any(|node| { document.namespace_binding(node) == Some((None, Atom::EMPTY)) })
        );
        assert!(!document.cursor_namespaces(kept).any(|node| {
            document
                .namespace_binding(node)
                .is_some_and(|(prefix, _)| prefix == Some(Atom::XML))
        }));
        let mut plain =
            Document::parse(StringEventReader::from_str("<include/>")).expect("document");
        let include = plain.document_element_handle().expect("include").as_node();
        assert!(!plain.is_xi_include(include));
        plain
            .set_attribute(include, "href", "resource")
            .expect("href");
    }

    #[test]
    fn completed_xml_and_fallback_requests_leave_no_visit_and_build_the_name_index() {
        for fallback in [false, true] {
            let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'><xi:fallback><a/></xi:fallback></xi:include></r>",
            )).unwrap();
            let options = XIncludeOptions::default();
            let mut session = doc.xinclude_session(&options);
            let request = session.next().unwrap().unwrap();
            if fallback {
                request.unavailable().unwrap();
            } else {
                request.provide_xml("<a/>").unwrap();
            }
            assert!(session.next().is_none());
            session.finish().unwrap();
            assert_eq!(
                doc.document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .count(),
                1
            );
            assert!(format!("{doc:?}").contains("element_names_indexed: Some("));
        }
    }

    #[test]
    fn splice_coalesces_only_through_the_original_following_sibling() {
        for empty_before in [false, true] {
            let mut doc = Document::new().unwrap();
            let root = doc.create_element_handle("r").unwrap();
            doc.append_child(doc.root_handle().as_node(), root);
            let before = doc
                .create_text(if empty_before { "" } else { "a" })
                .unwrap()
                .into_handle()
                .as_node();
            let include = doc.create_element_handle("include").unwrap();
            let after = doc.create_text("").unwrap().into_handle().as_node();
            let untouched = doc.create_text("tail").unwrap().into_handle().as_node();
            for node in [before, include, after, untouched] {
                doc.append_child(root, node);
            }
            let replacement = doc.create_text("x").unwrap().into_handle().as_node();
            doc.xi_replace(include, vec![replacement]).unwrap();
            assert_eq!(
                doc.cursor_children(root).collect::<Vec<_>>(),
                [before, untouched]
            );
            assert_eq!(
                doc.node_text(before),
                Some(if empty_before { "x" } else { "ax" })
            );
            assert_eq!(doc.node_text(untouched), Some("tail"));
            assert_eq!(doc.cursor_parent(include), None);
        }
    }

    #[test]
    fn double_quoted_xpointer_ids_allow_child_steps_and_report_missing_ids() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<holder><a xml:id='key'><child><deep/></child></a></holder>",
        ))
        .unwrap();
        let holder = doc.document_element_handle().unwrap().as_node();
        let a = doc.cursor_first_child(holder).unwrap();
        let child = doc.cursor_first_child(a).unwrap();
        assert_eq!(doc.xi_xpointer_scheme(holder, "id(\"key\")"), Ok(a));
        assert_eq!(doc.xi_xpointer_scheme(holder, "id(\"key\")/1"), Ok(child));
        let deep = doc.cursor_first_child(child).unwrap();
        assert_eq!(doc.xi_xpointer_scheme(holder, "id(\"key\")/1/1"), Ok(deep));
        assert!(
            doc.xi_xpointer_scheme(holder, "id(\"missing\")")
                .unwrap_err()
                .to_string()
                .contains("xpointer() id() did not match")
        );
        let generic = Navigator::resolve(&doc as &dyn Navigator, holder).unwrap();
        assert_eq!(
            selection::xpointer(generic, "id(\"key\")/1")
                .unwrap()
                .handle(),
            child
        );
        assert!(
            selection::xpointer(generic, "id(\"missing\")")
                .unwrap_err()
                .to_string()
                .contains("xpointer() id() did not match")
        );
    }

    #[test]
    fn default_namespace_clear_and_fixup_capacity_limits_are_exact() {
        // End-to-end XInclude with both base/lang fixups disabled still clears inherited default ns.
        let mut host = Document::parse(StringEventReader::from_str(
            "<r xmlns='urn:outer' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='child.xml'/></r>",
        ))
        .unwrap();
        let opts = XIncludeOptions::default()
            .with_base_fixup(false)
            .with_lang_fixup(false);
        let mut session = host.xinclude_session(&opts);
        let req = session.next().unwrap().unwrap();
        req.provide_xml("<a/>").unwrap();
        assert!(session.next().is_none());
        session.finish().unwrap();
        assert_eq!(
            host.to_xml_string().unwrap(),
            "<r xmlns=\"urn:outer\" xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a xmlns=\"\"></a></r>"
        );

        // Direct xi_needs_default_namespace_clear edge cases.
        let cases = [
            ("<holder><a xmlns='urn:local'/></holder>", false),
            ("<holder><a xmlns=''/></holder>", false),
            ("<holder><outer xmlns='urn:o'><a/></outer></holder>", false),
            ("<holder><outer xmlns=''><a/></outer></holder>", true),
            ("<holder xmlns='urn:h'><a/></holder>", true),
            ("<holder><a xmlns:p='urn:p'/></holder>", true),
        ];
        for (xml, expected) in cases {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let holder = doc.document_element_handle().unwrap().as_node();
            let target = doc
                .cursor_descendants(holder)
                .find(|&n| doc.local_name(n) == Some("a"))
                .unwrap();
            assert_eq!(
                doc.xi_needs_default_namespace_clear(target, holder),
                expected,
                "xml={xml}"
            );
        }

        // Propagates capacity error from declare_namespace_local when clear_default_namespace is set.
        let mut limited =
            Document::parse(StringEventReader::from_str("<holder><a/></holder>")).unwrap();
        let holder = limited.document_element_handle().unwrap().as_node();
        let a = limited.cursor_first_child(holder).unwrap();
        limited.limit_campaign_nodes(limited.nodes.len());
        let err = limited
            .xi_apply_fixups(&[a], "r", holder, opts, None, &[], true)
            .unwrap_err();
        assert!(err.is_capacity_exceeded());
    }

    #[test]
    fn is_ncname_validates_names() {
        assert!(is_ncname("abc"));
        assert!(is_ncname("_x"));
        assert!(is_ncname("a_b"));
        assert!(is_ncname("a-b"));
        assert!(is_ncname("a.b"));
        assert!(is_ncname("A9"));
        assert!(!is_ncname(""));
        assert!(!is_ncname("a:b"));
        assert!(!is_ncname("a b"));
        assert!(!is_ncname("1a"));
        assert!(!is_ncname("-a"));
        assert!(!is_ncname(".a"));
    }

    #[test]
    fn parse_mode_classifies_media_types() {
        assert!(matches!(parse_mode("xml"), Ok(ParseMode::Xml)));
        assert!(matches!(parse_mode("application/xml"), Ok(ParseMode::Xml)));
        assert!(matches!(parse_mode("image/svg+xml"), Ok(ParseMode::Xml)));
        assert!(matches!(parse_mode("text"), Ok(ParseMode::Text)));
        assert!(matches!(parse_mode("text/plain"), Ok(ParseMode::Text)));
        assert!(matches!(parse_mode("text/html"), Ok(ParseMode::Text)));
        for invalid in ["", "xyzzy", "application/octet-stream"] {
            assert!(parse_mode(invalid).err().is_some_and(|err| {
                err.to_string()
                    .contains("unsupported xi:include parse value")
            }));
        }
    }

    #[test]
    fn xi_is_descendant_or_self_walks_ancestors() {
        let doc = Document::parse(StringEventReader::from_str("<r><a><b/></a></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let a = doc.cursor_children(r).next().unwrap();
        let b = doc.cursor_children(a).next().unwrap();
        assert!(doc.xi_is_descendant_or_self(b, r));
        assert!(doc.xi_is_descendant_or_self(r, r));
        assert!(!doc.xi_is_descendant_or_self(r, a));
    }

    #[test]
    fn is_xi_include_and_fallback_child_require_the_xinclude_namespace_and_local_name() {
        let xml = format!(
            r#"<r xmlns:xi="{XINCLUDE_NS}"><xi:include href="x"><xi:fallback/></xi:include><xi:include href="z"><fallback/></xi:include><xi:other/><plain/></r>"#
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let kids: Vec<_> = doc.cursor_children(r).collect();
        let include = kids[0];
        let include_plain_fb = kids[1];
        let other = kids[2];
        let plain = kids[3];
        assert!(doc.is_xi_include(include));
        // Same namespace but a different local name is not an include (kills `&&`->`||`).
        assert!(!doc.is_xi_include(other));
        assert!(!doc.is_xi_include(plain));
        // fallback child is found only when it is `xi:fallback` (right namespace AND local name).
        assert_eq!(
            doc.xi_fallback_child(include),
            Some(doc.cursor_children(include).next().unwrap())
        );
        // A `<fallback>` in no namespace is not an `xi:fallback` (kills `ns && local` -> `ns || local`).
        assert_eq!(doc.xi_fallback_child(include_plain_fb), None);
        assert_eq!(doc.xi_fallback_child(other), None);
    }

    #[test]
    fn remove_xml_attr_removes_only_the_matching_local_name() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:base="b" xml:lang="en" keep="k"/>"#,
        ))
        .unwrap();
        let r = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        doc.remove_xml_attr(r, "base");
        let locals: Vec<_> = doc
            .cursor_attributes(r)
            .filter_map(|a| doc.local_name(a).map(str::to_string))
            .collect();
        assert!(!locals.contains(&"base".to_string()));
        assert!(locals.contains(&"lang".to_string()));
        assert!(locals.contains(&"keep".to_string()));
    }

    #[test]
    fn built_in_xpointer_edges_report_real_selection_results() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<holder><item xml:id="plain"><child><leaf/></child></item><other/></holder>"#,
        ))
        .unwrap();
        let holder = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let item = doc
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let child = doc
            .child_elements(item)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert_eq!(
            doc.xi_resolve_xpointer(holder, "xpointer(id('plain')/1)")
                .unwrap(),
            vec![child]
        );
        let err = doc
            .xi_resolve_xpointer(holder, "xpointer(foo())")
            .expect_err("unsupported built-in xpointer expression reports an error");
        assert!(err.to_string().contains("unsupported xpointer"));
        assert_eq!(doc.xi_find_by_id(holder, "missing"), None);
    }

    #[test]
    fn xinclude_budget_boundaries_are_exact() {
        let mut depth = XiBudget::new();
        for _ in 0..XiBudget::MAX_DEPTH {
            depth.enter().expect("depth at the limit is accepted");
        }
        assert!(
            depth
                .enter()
                .unwrap_err()
                .to_string()
                .contains("XInclude nesting is too deep")
        );
        depth.leave();
        assert_eq!(depth.depth, XiBudget::MAX_DEPTH - 1);

        let mut expansions = XiBudget::new();
        for _ in 0..XiBudget::MAX_EXPANSIONS {
            expansions.enter().expect("expansion within budget");
            expansions.leave();
        }
        assert_eq!(expansions.expansions, XiBudget::MAX_EXPANSIONS);
        assert!(
            expansions
                .enter()
                .unwrap_err()
                .to_string()
                .contains("XInclude expansion budget exceeded")
        );

        let mut bytes = XiBudget::new();
        bytes
            .charge(XiBudget::MAX_BYTES)
            .expect("the exact byte limit is accepted");
        assert_eq!(bytes.bytes, XiBudget::MAX_BYTES);
        assert!(
            bytes
                .charge(1)
                .unwrap_err()
                .to_string()
                .contains("XInclude expansion size budget exceeded")
        );
    }

    #[test]
    fn xinclude_validation_errors_retain_specific_context() {
        assert!(validate_accept_header("accept", Some("text/plain~")).is_ok());
        let err = validate_accept_header("accept-language", Some("en\nUS")).unwrap_err();
        assert!(
            err.to_string().contains(
                "xi:include accept-language contains characters disallowed in HTTP headers"
            )
        );
        let err = validate_accept_header("accept", Some("text/\u{7f}")).unwrap_err();
        assert!(
            err.to_string()
                .contains("xi:include accept contains characters disallowed in HTTP headers")
        );

        let no_href = IncludeSpec {
            href: None,
            parse: "xml",
            xpointer: None,
            fragid: None,
            set_xml_id: None,
            accept: None,
            accept_language: None,
        };
        assert!(fallback_error(xi_check_spec(&no_href)).is_some_and(|err| {
            err.to_string()
                .contains("xi:include without an href is not supported")
        }));

        let text_with_id = IncludeSpec {
            href: Some("a.txt"),
            parse: "text/plain",
            set_xml_id: Some("id"),
            ..no_href
        };
        assert!(
            fallback_error(xi_check_spec(&text_with_id)).is_some_and(|err| err
                .to_string()
                .contains("xi:include set-xml-id is not allowed with text processing"))
        );
        assert!(
            fallback_error(xi_check_spec(&IncludeSpec {
                href: Some("a.xml"),
                parse: "xml",
                set_xml_id: None,
                ..no_href
            }))
            .is_none()
        );

        let source =
            format!(r#"<doc xmlns:xi="{XINCLUDE_NS}"><xi:include href="missing.xml"/></doc>"#);
        let mut doc = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        assert!(
            request
                .unavailable()
                .unwrap_err()
                .to_string()
                .contains("xi:include resource could not be resolved")
        );
        drop(session);
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        session
            .next()
            .unwrap()
            .unwrap()
            .provide_xml(&source)
            .unwrap();
        assert!(
            session
                .next()
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("XInclude inclusion loop detected")
        );
    }

    #[test]
    fn built_in_xpointer_errors_retain_specific_context() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<holder><item xml:id="plain"><child/></item></holder>"#,
        ))
        .unwrap();
        let holder = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        for (pointer, expected) in [
            ("missing", "xpointer barename did not match any id"),
            ("bad:scheme", "unsupported xpointer scheme"),
            ("xpointer(id('plain')", "malformed xpointer() id() call"),
            (
                "xpointer(id(plain))",
                "xpointer() id() argument must be a quoted string",
            ),
            ("xpointer(id('missing'))", "xpointer() id() did not match"),
            ("xpointer(id('plain')/x)", "invalid xpointer child number"),
            (
                "xpointer(id('plain')/9)",
                "xpointer child number out of range",
            ),
            ("element(missing)", "xpointer element() id did not match"),
            ("element(/x)", "invalid xpointer element() child number"),
            (
                "element(/9)",
                "xpointer element() child number out of range",
            ),
            ("element()", "xpointer element() selected nothing"),
        ] {
            let err = doc
                .xi_resolve_xpointer(holder, pointer)
                .expect_err("pointer must fail")
                .to_string();
            assert!(err.contains(expected), "{pointer:?}: {err}");
        }
    }

    #[test]
    fn xinclude_session_preserves_attachment_and_namespace_boundaries() {
        use crate::stream::ReaderOptions;

        let main = format!(
            r#"<doc xmlns:xi="{XINCLUDE_NS}"><!--skip--><xi:include href="missing"/><xi:other><xi:include href="nested"/></xi:other></doc>"#
        );
        let mut document = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let include = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .find(|&node| document.is_xi_include(node))
            .unwrap();
        let mut session = document.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        assert_eq!(request.href(), "missing");
        request.unavailable().unwrap_err();
        session.finish().unwrap_err();

        let temporary = document
            .xi_parse_resource(
                include,
                "<included><child/></included>",
                &ReaderOptions::default(),
                |_, _| Ok(()),
            )
            .unwrap();
        assert_eq!(document.cursor_parent(temporary), Some(include));
        assert_eq!(document.child_elements(temporary).count(), 1);

        let mut session = document.xinclude_session(&XIncludeOptions::default());
        session
            .next()
            .unwrap()
            .unwrap()
            .provide_xml("<replacement/>")
            .unwrap();
        assert!(session.next().is_none());
        session.finish().unwrap();
    }

    #[test]
    fn direct_xinclude_helpers_distinguish_typed_ids_and_header_names() {
        let document = Document::parse(StringEventReader::from_str(
            "<holder><a id='plain'/><b xml:id='xml'/><outside/></holder>",
        ))
        .unwrap();
        let holder = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = document
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(document.xi_find_by_id(holder, "plain"), None);
        assert_eq!(document.xi_find_by_id(holder, "xml"), Some(children[1]));
        assert_eq!(document.xi_find_by_id(children[0], "xml"), None);
        assert!(document.xi_is_descendant_or_self(children[0], holder));
        assert!(!document.xi_is_descendant_or_self(holder, children[0]));
        assert!(!is_ncname(":"));

        let invalid_accept = IncludeSpec {
            href: Some("a.xml"),
            parse: "xml",
            xpointer: None,
            fragid: None,
            set_xml_id: None,
            accept: Some("bad\naccept"),
            accept_language: None,
        };
        assert!(
            fallback_error(xi_check_spec(&invalid_accept))
                .is_some_and(|err| err.to_string().contains("accept contains"))
        );
        let invalid_language = IncludeSpec {
            accept: None,
            accept_language: Some("bad\nlanguage"),
            ..invalid_accept
        };
        assert!(
            fallback_error(xi_check_spec(&invalid_language))
                .is_some_and(|err| err.to_string().contains("accept-language contains"))
        );
    }

    #[test]
    fn xinclude_walks_siblings_in_preorder_and_skips_non_include_xinclude_nodes() {
        let source = format!(
            r#"<doc xmlns:xi="{XINCLUDE_NS}"><!--comment--><first><xi:include href="a"/></first><xi:other><xi:include href="ignored"/></xi:other><second><xi:include href="b"/></second></doc>"#
        );
        let mut document = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let mut calls = Vec::new();
        let mut session = document.xinclude_session(&XIncludeOptions::default());
        for request in session.by_ref() {
            let request = request.unwrap();
            calls.push(request.href().to_string());
            let xml = format!("<{}/>", request.href());
            request.provide_xml(xml).unwrap();
        }
        session.finish().unwrap();
        assert_eq!(calls, vec!["a", "b"]);
        assert_eq!(
            document
                .resolve(
                    document
                        .document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap()
                )
                .unwrap()
                .to_xml_string()
                .unwrap(),
            format!(
                r#"<doc xmlns:xi="{XINCLUDE_NS}"><!--comment--><first><a></a></first><xi:other><xi:include href="ignored"></xi:include></xi:other><second><b></b></second></doc>"#
            )
        );
    }

    #[test]
    fn xinclude_local_attribute_copies_remain_unqualified() {
        let source = format!(
            r#"<doc xmlns:xi="{XINCLUDE_NS}" xmlns:local="{XINCLUDE_LOCAL_ATTRIBUTES_NS}"><xi:include href="resource" local:flag="yes"/></doc>"#
        );
        let mut document = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let include = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let copies = document.xi_copyable_attributes(include);
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].uri, None);
        assert_eq!(copies[0].prefix, None);
        document.xi_apply_attribute_copies(root, &copies).unwrap();
        assert_eq!(document.attribute(root, "flag").as_deref(), Some("yes"));
    }

    #[test]
    fn inherited_language_stops_at_the_included_resource_holder() {
        let document = Document::parse(StringEventReader::from_str(
            r#"<outer xml:lang="outside"><holder><selected/></holder></outer>"#,
        ))
        .unwrap();
        let outer = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let holder = document
            .child_elements(outer)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let selected = document
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert_eq!(document.inherited_xml_lang(selected, holder), None);

        let document = Document::parse(StringEventReader::from_str(
            r#"<holder><container xml:lang="inside"><leaf><selected/></leaf></container></holder>"#,
        ))
        .unwrap();
        let holder = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let container = document
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let leaf = document
            .child_elements(container)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let selected = document
            .child_elements(leaf)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert_eq!(
            document.inherited_xml_lang(selected, holder).as_deref(),
            Some("inside")
        );
    }

    #[test]
    fn included_xml_rejects_external_entity_requests() {
        let mut reader = crate::reader::PushReader::with_resource_requests(
            &crate::stream::ReaderOptions::default(),
        );
        let mut events = 0;
        let error = read_included_xml(
            &mut reader,
            "<!DOCTYPE r [<!ENTITY e SYSTEM 'e.xml'>]><r>&e;</r>",
            true,
            |_, _| {
                events += 1;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(
            error.context(),
            Some("included XML requested an external entity")
        );
        assert!(events > 0);
    }

    #[test]
    fn xinclude_fixups_skip_non_elements_without_skipping_later_elements() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<holder>text<selected/></holder>",
        ))
        .unwrap();
        let holder = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let text = document.cursor_children(holder).next().unwrap();
        let selected = document
            .child_elements(holder)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        document
            .xi_apply_fixups(
                &[text, selected],
                "resource.xml",
                holder,
                XIncludeOptions::default().with_base_fixup(true),
                None,
                &[],
                false,
            )
            .unwrap();
        assert_eq!(document.xml_attr(selected, "base"), Some("resource.xml"));
    }
}
