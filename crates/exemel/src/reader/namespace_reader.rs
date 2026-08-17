//! A lazy, namespace-resolving wrapper over [`RawReader`].
//!
//! [`NamespaceReader`] is an opt-in layer on top of the raw tokenizer: it tracks in-scope
//! `xmlns`/`xmlns:*` declarations as elements open and close, and lets a caller resolve a prefix
//! (or a qualified element/attribute name) to its namespace URI **on demand**. Resolution is lazy
//! — the reader only maintains the small binding stack; it does no work per name unless the caller
//! asks. This gives namespace awareness to the fast raw path without paying the full cooked
//! reader's per-element cost.
//!
//! Like the rest of the raw layer it is otherwise unprocessed: `xmlns` values are taken verbatim
//! (predefined/character entities are not expanded), matching [`RawReader`]'s "raw" contract.

use crate::Result;
use crate::XML_NS_URI;
use crate::reader::raw_reader::{RawAttrs, RawEvent, RawReader};
use crate::reader::scan;
use crate::reader::secure_collections::Map as SecureMap;
use crate::split_qname;
use alloc::vec::Vec;
use core::iter::FusedIterator;

/// The reserved namespace URI bound to the `xml` prefix (Namespaces in XML §3).
///
/// Equivalent to [`crate::XML_NS_URI`].
pub(crate) const XML_NAMESPACE: &str = XML_NS_URI;

/// Below this many in-scope bindings a reverse linear scan beats an indexed lookup and, more
/// importantly, allocates nothing — which matters because this type exists to give the fast raw
/// path namespace awareness without adding per-element cost. The prefix index is only built once a
/// document actually declares more in-scope bindings than this.
const LINEAR_SCAN_LIMIT: usize = 16;

/// A single in-scope namespace binding. `prefix` is `""` for the default namespace.
#[derive(Debug)]
struct Binding<'a> {
    prefix: &'a str,
    uri: &'a str,
}

/// The first binding declared in a namespace-bearing element's scope.
#[derive(Debug)]
struct Scope {
    depth: usize,
    first_binding: usize,
}

/// The binding a declaration superseded for one prefix.
#[derive(Debug)]
struct Shadow {
    binding: usize,
    previous: usize,
}

/// A qualified name resolved against the current namespace scope.
///
/// The [`NamespaceReader`] example compares the namespace URI of an element
/// and its qualified and unqualified attributes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ResolvedName<'a> {
    /// The prefix, if the name was prefixed (`prefix:local`).
    pub(crate) prefix: Option<&'a str>,
    /// The local part.
    pub(crate) local: &'a str,
    /// The namespace URI the name resolves to, if any.
    pub(crate) uri: Option<&'a str>,
}

/// A [`RawReader`] that additionally tracks namespace declarations so prefixes can be resolved to
/// URIs on demand.
///
/// Drive it as an [`Iterator`]; after receiving an event, call [`Self::resolve_element`],
/// [`Self::resolve_attribute`], or [`Self::resolve_prefix`] to resolve names against the scope that
/// is current for that event.
///
/// The default namespace applies to elements, but not to unprefixed attributes:
///
#[derive(Debug)]
pub(crate) struct NamespaceReader<'a> {
    inner: RawReader<'a>,
    bindings: Vec<Binding<'a>>,
    /// Namespace-bearing element scopes, in opening order. Elements without declarations are not
    /// represented, so documents that only need raw events retain the raw reader's allocation
    /// profile.
    scopes: Vec<Scope>,
    /// Prefix → innermost index into `bindings`, built lazily once more than
    /// [`LINEAR_SCAN_LIMIT`] bindings are simultaneously in scope so that prefix resolution stays
    /// O(1) instead of walking the whole in-scope list.
    index: Option<SecureMap<&'a str, usize>>,
    /// Previous index entries displaced by shadowing declarations. Unique-prefix documents need
    /// no entries here, unlike an index that gives every prefix its own heap-allocated stack.
    shadows: Vec<Shadow>,
    indexed: bool,
    depth: usize,
    /// When an element's scope must be unwound before the next event (set after an end tag or an
    /// empty-element tag), this holds the depth to unwind to.
    pop_after: Option<usize>,
}

impl<'a> NamespaceReader<'a> {
    /// Create a namespace-resolving reader over `input`.
    #[must_use]
    pub(crate) fn new(input: &'a str) -> Self {
        Self {
            inner: RawReader::new(input),
            bindings: Vec::new(),
            scopes: Vec::new(),
            index: None,
            shadows: Vec::new(),
            indexed:
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:45dfb1353109 Starting namespace indexing eagerly inserts and unwinds the same bindings as linear mode. An initial pending unwind to depth zero operates on empty scopes/bindings and leaves depth zero.")]
            false,
            depth: 0,
            pop_after:
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec10:d4aad8cfe2a2 Starting namespace indexing eagerly inserts and unwinds the same bindings as linear mode. An initial pending unwind to depth zero operates on empty scopes/bindings and leaves depth zero.")]
            None,
        }
    }

    /// The underlying raw reader (for byte offsets, etc.).
    #[must_use]
    pub(crate) fn raw(&self) -> &RawReader<'a> {
        &self.inner
    }

    /// Push the `xmlns`/`xmlns:*` declarations found on a start tag at the current depth.
    fn push_declarations(&mut self, attrs: RawAttrs<'a>) {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Scanning attributes without xmlns still finds no bindings and returns at declared == 0.")]
        !mentions_xmlns(attrs.as_raw()) {
            return;
        }
        let first_binding = self.bindings.len();
        let mut declared = 0;
        let mut promotion_pending =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This flag only batches reservation; build_index below depends on the final binding count.")]
            false;
        for attr in attrs {
            let prefix = if attr.name == "xmlns" {
                ""
            } else if let Some(p) = attr.name.strip_prefix("xmlns:") {
                p
            } else {
                continue;
            };
            if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, tag = "equivalent", reason = "This guard only controls preallocation; Vec::push grows the same binding sequence as needed.")]
            self.bindings.capacity() ==
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This capacity sentinel only changes preallocation; push preserves every binding.")]
                0
            {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "reserve_exact only preallocates; push grows the binding buffer when needed.")]
                self.bindings.reserve_exact(
                    // #[gamma::skip(arith.add_to_mul, arith.add_to_sub, tag = "equivalent", reason = "The initial reservation size cannot change the binding sequence or final index construction.")]
                    LINEAR_SCAN_LIMIT +
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the reservation margin changes capacity only.")]
                        1,
                );
            }
            let at = self.bindings.len();
            self.bindings.push(Binding {
                prefix,
                uri: attr.value,
            });
            declared +=
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "declared is used only as a nonzero sentinel and a saturating reservation estimate, not to index bindings.")]
                1;
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Premature index entries are unused in linear mode and build_index clears them before entering indexed mode.")]
            self.indexed {
                self.index_binding(prefix, at);
            } else if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "This branch only batches Vec reservation; the final binding count independently decides index promotion.")]
            (
                // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "This flag only controls preallocation; final binding count independently decides index construction.")]
                !promotion_pending
            ) &&
                // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "This threshold only controls preallocation; final binding count independently decides index construction.")]
                self.bindings.len() > LINEAR_SCAN_LIMIT
            {
                // `RawAttrs` is copyable, so count the rest of this start tag before growing the
                // binding buffer. This avoids a large temporary old-and-new Vec pair in the
                // wide declaration case, where peak memory is part of the raw reader's value.
                let total = attrs
                    .into_iter()
                    .filter(|attr|
                        // #[gamma::skip(relational.eq_to_ne, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, string.starts_with_to_ends_with, tag = "equivalent", reason = "This filter counts only a reservation estimate; the outer attribute loop still adds every actual namespace binding.")]
                        attr.name ==
                            // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "This string only contributes to a reservation estimate, not namespace recognition.")]
                            "xmlns" ||
                            attr.name.starts_with(
                                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "This string only contributes to a reservation estimate, not namespace recognition.")]
                                "xmlns:"))
                    .count();
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Vec::push grows the same binding sequence without this preallocation.")]
                self.bindings.reserve_exact(total.saturating_sub(declared));
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Repeating reservation estimates does not change actual binding insertion or index promotion.")]
                promotion_pending =
                    // #[gamma::skip(assign_value.default, literal.bool_flip, tag = "equivalent", reason = "Repeating reservation estimates does not change actual binding insertion or index promotion.")]
                    true;
            }
        }
        if declared == 0 {
            return;
        }
        self.scopes.push(Scope {
            depth: self.depth,
            first_binding,
        });
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 58c8e9b6a602 c0bba3f81844 c89e956ff6e0 cffa7d9d6c79.")]
        !self.indexed &&
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 0ff63ab89eb4.")]
        self.bindings.len() > LINEAR_SCAN_LIMIT
        {
            self.build_index();
        }
    }

    /// Record `at` as the innermost binding for `prefix`.
    fn index_binding(&mut self, prefix: &'a str, at: usize) {
        let index = self.index.get_or_insert_with(SecureMap::default);
        if let Some(previous) = index.insert(prefix, at) {
            self.shadows.push(Shadow {
                binding: at,
                previous,
            });
        }
    }

    /// Populate the prefix index from the current in-scope bindings.
    fn build_index(&mut self) {
        let index = self.index.get_or_insert_with(SecureMap::default);
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 458adad1e68c.")]
        index.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 71a4bf44dfed.")]
        self.shadows.clear();
        #[cfg(exemel_seeded_hash)]
        index.reserve(self.bindings.len());
        for at in 0..self.bindings.len() {
            let prefix = self.bindings[at].prefix;
            self.index_binding(prefix, at);
        }
        self.indexed = true;
    }

    /// Drop every binding declared at `depth` or deeper. Namespace-bearing scopes and their
    /// bindings are ordered by opening depth, so the doomed bindings are always a suffix.
    fn unwind_to(&mut self, depth: usize) {
        let scope = self.scopes.partition_point(|scope| scope.depth < depth);
        let keep = self
            .scopes
            .get(scope)
            .map_or(self.bindings.len(), |scope| scope.first_binding);
        if self.indexed
            && let Some(index) = self.index.as_mut()
        {
            // Unwinding newest first keeps each doomed binding innermost for its prefix by the
            // time it is reached, and its shadow, if any, on top of the stack.
            for at in (keep..self.bindings.len()).rev() {
                let prefix = self.bindings[at].prefix;
                debug_assert_eq!(index.get(prefix), Some(&at));
                if self
                    .shadows
                    .last()
                    .is_some_and(|shadow| shadow.binding == at)
                {
                    let shadow = self.shadows.pop().expect("checked above");
                    *index
                        .get_mut(prefix)
                        .expect("indexed binding must be present") = shadow.previous;
                } else {
                    index.remove(prefix);
                }
            }
        }
        self.bindings.truncate(keep);
        self.scopes.truncate(scope);
    }

    /// Resolve a namespace prefix to its URI in the current scope. `""` resolves the default
    /// namespace; `"xml"` always resolves to [`XML_NAMESPACE`]. Returns `None` for an unbound
    /// prefix or one explicitly unbound (`xmlns:p=""` / `xmlns=""`).
    #[must_use]
    pub(super) fn resolve_prefix(&self, prefix: impl AsRef<str>) -> Option<&'a str> {
        let prefix = prefix.as_ref();
        if prefix == "xml" {
            return Some(XML_NAMESPACE);
        }
        let uri = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 69fd3b1556b8.")]
        self.indexed {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "self.indexed is only set to true after build_index initializes self.index to Some, and self.index is never reset to None.")]
            let index = self.index.as_ref()?;
            let at = *index.get(prefix)?;
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Building the index sooner or rebuilding it from all live bindings preserves the same innermost-prefix mapping and shadow stack. Before first promotion its maps are empty; every live index position comes from a still-live binding, and the reverse linear lookup is equivalent. Campaign: 9aa0ea7055b1.")]
            self.bindings.get(at)?.uri
        } else {
            self.bindings.iter().rev().find(|b| b.prefix == prefix)?.uri
        };
        if uri.is_empty() { None } else { Some(uri) }
    }

    /// Resolve an element (qualified) name: an unprefixed element takes the default namespace.
    #[must_use]
    pub(crate) fn resolve_element(&self, name: &'a str) -> ResolvedName<'a> {
        match split_qname(name) {
            (Some(prefix), local) => ResolvedName {
                prefix: Some(prefix),
                local,
                uri: self.resolve_prefix(prefix),
            },
            (None, local) => ResolvedName {
                prefix: None,
                local,
                uri: self.resolve_prefix(""),
            },
        }
    }

    /// Resolve an attribute (qualified) name: an unprefixed attribute has **no** namespace (the
    /// default namespace never applies to attributes, per Namespaces in XML §6.2).
    #[must_use]
    pub(crate) fn resolve_attribute(&self, name: &'a str) -> ResolvedName<'a> {
        match split_qname(name) {
            (Some(prefix), local) => ResolvedName {
                prefix: Some(prefix),
                local,
                uri: self.resolve_prefix(prefix),
            },
            (None, local) => ResolvedName {
                prefix: None,
                local,
                uri: None,
            },
        }
    }
}

/// Whether `attributes` contains `xmlns` anywhere. Every namespace declaration's name does, so a
/// start tag without it declares nothing and its attributes need not be parsed.
fn mentions_xmlns(attributes: &str) -> bool {
    let bytes = attributes.as_bytes();
    let mut from = 0;
    while let Some(at) = scan::find_byte(b'x', &bytes[from..]) {
        // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        let x = from + at;
        if bytes[x..].starts_with(b"xmlns") {
            return true;
        }
        // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        from = x + 1;
    }
    false
}

impl<'a> Iterator for NamespaceReader<'a> {
    type Item = Result<RawEvent<'a>>;

    /// Pull the next raw token, updating the in-scope namespace bindings. The returned event's
    /// names can be resolved against the scope that is current immediately after this call.
    fn next(&mut self) -> Option<Self::Item> {
        // Unwind the scope of the element closed by the previous end tag (or of an empty
        // element). `RawReader` is well-formedness-light and will happily report an end tag with
        // no matching start, so `depth` may already be 0 here; saturating keeps namespace scope
        // tracking coherent instead of underflowing (a debug panic, and `usize::MAX` in release).
        if let Some(depth) = self.pop_after.take() {
            self.unwind_to(depth);
            self.depth = depth.saturating_sub(1);
        }

        let event = match self.inner.next() {
            Some(Ok(event)) => event,
            other => return other,
        };

        match event {
            RawEvent::StartElement { attrs, empty, .. } => {
                self.depth += 1;
                self.push_declarations(attrs);
                if empty {
                    self.pop_after = Some(self.depth);
                }
            }
            RawEvent::EndElement { .. } => {
                // Keep this element's own declarations in scope for resolving its end-tag name;
                // unwind them on the next pull.
                self.pop_after = Some(self.depth);
            }
            _ => {}
        }

        Some(Ok(event))
    }
}

impl FusedIterator for NamespaceReader<'_> {}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use alloc::format;
    use alloc::string::String;
    use core::fmt::Write;

    #[test]
    fn interrupted_campaign_indexed_shadow_chains_unwind_all_bindings_of_one_scope() {
        let mut xml = String::from("<r xmlns:p='outer'");
        for index in 0..17 {
            write!(xml, " xmlns:q{index}='urn:{index}'").unwrap();
        }
        xml.push_str("><n xmlns:p='middle' xmlns:p='inner'/><after/></r>");
        let mut reader = NamespaceReader::new(&xml);
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix("p"), Some("outer"));
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix("p"), Some("inner"));
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix("p"), Some("outer"));
    }

    #[test]
    fn interrupted_campaign_namespace_prefilter_checks_overlapping_candidates_and_forwards_errors()
    {
        assert!(mentions_xmlns("xxmlns"));
        let mut reader = NamespaceReader::new("<unterminated");
        reader
            .next()
            .expect("campaign fixture must succeed")
            .expect_err("campaign fixture must be rejected");
        assert!(reader.next().is_none());
    }

    fn next_event<'a>(reader: &mut NamespaceReader<'a>) -> RawEvent<'a> {
        reader.next().expect("event").unwrap()
    }

    #[test]
    fn xmlns_precheck_finds_declarations_after_other_x_bytes() {
        assert!(!mentions_xmlns(""));
        assert!(!mentions_xmlns(r#"x="xmln" y='x'"#));
        assert!(mentions_xmlns(r#"x="1" xmlns:p="urn:p""#));
        assert!(mentions_xmlns("xmlns='u'"));
        let mut reader = NamespaceReader::new(r#"<p:a x="x" xmlns:p="urn:p"/>"#);
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix("p"), Some("urn:p"));

        let mut reader = NamespaceReader::new("<r marker='xmlns:p'><child/></r>");
        for _ in 0..2 {
            next_event(&mut reader);
            assert!(reader.bindings.is_empty());
            assert!(reader.scopes.is_empty());
            assert_eq!(reader.resolve_prefix("p"), None);
        }
    }

    #[test]
    fn namespace_index_capacity_stays_bounded() {
        for bindings in [16, 128, 512] {
            let mut xml = String::from("<root");
            for index in 0..bindings {
                write!(xml, " xmlns:p{index}='urn:p{index}'").unwrap();
            }
            xml.push_str("><p0:item/></root>");
            let mut reader = NamespaceReader::new(&xml);
            next_event(&mut reader);
            assert_eq!(reader.bindings.len(), bindings);
            assert!(reader.bindings.capacity() <= bindings.max(LINEAR_SCAN_LIMIT + 1) * 2);
            #[cfg(exemel_seeded_hash)]
            assert!(
                reader
                    .index
                    .as_ref()
                    .map_or(0, hashbrown::HashMap::capacity)
                    <= bindings * 2
            );
            #[cfg(not(exemel_seeded_hash))]
            assert!(
                reader
                    .index
                    .as_ref()
                    .map_or(0, alloc::collections::BTreeMap::len)
                    <= bindings
            );
            assert!(reader.shadows.is_empty());
            assert_eq!(reader.resolve_prefix("p0"), Some("urn:p0"));
        }
    }

    #[test]
    fn reader_support_indexed_namespace_shadow_stack_and_unwind() {
        let mut xml = String::from("<r id='ordinary'");
        for index in 0..=LINEAR_SCAN_LIMIT {
            write!(xml, " xmlns:p{index}='u{index}'").unwrap();
        }
        xml.push_str("><c xmlns:p0='inner'><d xmlns:p0='deep'/></c><e p0:a='v'/></r>");

        let mut reader = NamespaceReader::new(&xml);
        assert!(matches!(
            next_event(&mut reader),
            RawEvent::StartElement { name: "r", .. }
        ));
        assert!(reader.indexed);
        assert_eq!(reader.bindings.len(), LINEAR_SCAN_LIMIT + 1);
        assert_eq!(reader.resolve_prefix("p0"), Some("u0"));
        let last_prefix = format!("p{LINEAR_SCAN_LIMIT}");
        let last_uri = format!("u{LINEAR_SCAN_LIMIT}");
        assert_eq!(reader.resolve_prefix(&last_prefix), Some(last_uri.as_str()));

        assert!(matches!(
            next_event(&mut reader),
            RawEvent::StartElement { name: "c", .. }
        ));
        assert_eq!(reader.resolve_prefix("p0"), Some("inner"));
        assert_eq!(reader.shadows.len(), 1);

        assert!(matches!(
            next_event(&mut reader),
            RawEvent::StartElement {
                name: "d",
                empty: true,
                ..
            }
        ));
        assert_eq!(reader.resolve_prefix("p0"), Some("deep"));
        assert_eq!(reader.shadows.len(), 2);

        assert!(matches!(
            next_event(&mut reader),
            RawEvent::EndElement { name: "c" }
        ));
        assert_eq!(reader.resolve_prefix("p0"), Some("inner"));
        assert_eq!(reader.shadows.len(), 1);

        assert!(matches!(
            next_event(&mut reader),
            RawEvent::StartElement { name: "e", .. }
        ));
        assert_eq!(reader.resolve_prefix("p0"), Some("u0"));
        assert!(reader.shadows.is_empty());

        let element = reader.resolve_element("p0:item");
        assert_eq!(element.prefix, Some("p0"));
        assert_eq!(element.local, "item");
        assert_eq!(element.uri, Some("u0"));
        let attribute = reader.resolve_attribute("plain");
        assert_eq!(attribute.prefix, None);
        assert_eq!(attribute.local, "plain");
        assert_eq!(attribute.uri, None);

        assert!(matches!(
            next_event(&mut reader),
            RawEvent::EndElement { name: "r" }
        ));
        assert!(reader.next().is_none());
        assert_eq!(reader.resolve_prefix("p0"), None);
        assert!(reader.bindings.is_empty());
        assert!(reader.scopes.is_empty());
        assert!(reader.index.as_ref().is_none_or(SecureMap::is_empty));
    }

    #[test]
    fn reader_support_linear_default_prefix_and_empty_scope_edges() {
        let xml = "<r xmlns='outer' xmlns:q='urn:q'><a xmlns=''><b/></a><c/></r>";
        let mut reader = NamespaceReader::new(xml);

        next_event(&mut reader);
        let root = reader.resolve_element("r");
        assert_eq!(root.prefix, None);
        assert_eq!(root.local, "r");
        assert_eq!(root.uri, Some("outer"));
        assert_eq!(reader.resolve_prefix("xml"), Some(XML_NAMESPACE));
        let qualified = reader.resolve_attribute("q:x");
        assert_eq!(qualified.prefix, Some("q"));
        assert_eq!(qualified.local, "x");
        assert_eq!(qualified.uri, Some("urn:q"));
        assert_eq!(reader.resolve_prefix("missing"), None);

        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix(""), None);
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix(""), None);
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix(""), None);
        next_event(&mut reader);
        assert_eq!(reader.resolve_prefix(""), Some("outer"));

        while reader.next().is_some() {}
        assert_eq!(reader.depth, 0);
        assert_eq!(reader.pop_after, None);
    }
}
