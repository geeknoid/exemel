//! Inherit in-scope `xml:*` attributes on a canonicalized subtree's apex, its topmost element.
//! Apply the Canonical XML 1.1 `xml:base` correction.

use crate::dom::NodeSource;
use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use memchr::{memchr, memchr3};

use crate::XML_NS_URI;
use crate::dom::{ElementRef, Navigator, NodeRef};

use crate::c14n::attr_entry::AttrEntry;
use crate::c14n::canonicalization_mode::CanonicalizationMode;
use crate::c14n::position_set::PositionSet;
#[cfg(test)]
use core::cell::Cell;
use core::mem;

#[cfg(test)]
std::thread_local! {
    static ATTRIBUTE_VISITS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
fn record_visit() {
    ATTRIBUTE_VISITS.with(|visits| visits.set(visits.get().saturating_add(1)));
}

#[cfg(not(test))]
const fn record_visit() {}

#[cfg(all(test, feature = "std", feature = "dsig"))]
fn take_attribute_visits() -> usize {
    ATTRIBUTE_VISITS.with(|visits| visits.replace(0))
}

/// Collect in-scope `xml:*` attributes from ancestors that are not already present
/// on the apex element, for inclusive-mode subtree canonicalization.
pub(super) fn inherit_xml_attributes<'a>(
    elem: ElementRef<'a, impl Navigator + ?Sized>,
    mode: CanonicalizationMode,
    attrs: &mut Vec<AttrEntry<'a>>,
) {
    XmlScope::of_ancestors(elem.as_node(), mode, None).inherit(elem, mode, None, attrs);
}

#[derive(Default, PartialEq, Eq)]
enum BaseCache {
    #[default]
    Empty,
    Uncomputed,
    Resolved(String),
}

impl BaseCache {
    fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Resolved(value) => Some(value.as_str()),
            Self::Uncomputed | Self::Empty => None,
        }
    }
}

enum XmlUndo<'a> {
    Attr(&'a str, Option<AttrEntry<'a>>),
    BasePush(BaseCache),
    BaseReset {
        prev_start: usize,
        prev_resolved: BaseCache,
    },
}

/// The nearest-wins `xml:*` attributes in scope at one point of a pre-order walk, keyed by local
/// name, with an undo log that restores the scope of an enclosing element.
///
/// Under C14N 1.1 (`InclusiveXml11`), also tracks the omitted-ancestor `xml:base` chain since the
/// nearest output ancestor and caches its combined value so sibling subset apexes reuse the
/// ancestor resolution in O(1) instead of rescanning ancestors.
#[derive(Default)]
pub(super) struct XmlScope<'a> {
    effective: BTreeMap<&'a str, AttrEntry<'a>>,
    base_chain: Vec<Cow<'a, str>>,
    base_start: usize,
    base_resolved: BaseCache,
    undo: Vec<XmlUndo<'a>>,
}

impl<'a> XmlScope<'a> {
    /// The scope that the ancestors of `node` establish.
    pub(super) fn of_ancestors(
        node: NodeRef<'a, impl Navigator + ?Sized>,
        mode: CanonicalizationMode,
        set: Option<&PositionSet>,
    ) -> Self {
        let mut scope = Self::default();
        let mut base_done = mode != CanonicalizationMode::InclusiveXml11;
        for anc in node.ancestors().filter_map(NodeRef::as_element) {
            if
            // #[gamma::skip(logical.and_remove_left, tag = "timeout", reason = "Dropping the base_done short-circuit timed out during mutation testing.")]
            !base_done && set.is_some_and(|s| s.contains(anc.as_node().position())) {
                base_done = true;
            }
            for_each_xml_attribute(
                anc,
                mode,
                |local, entry| {
                    scope.effective.entry(local).or_insert_with(entry);
                },
                |base| {
                    if !base_done {
                        if
                        // #[gamma::skip(call.replace_with_default, call_result.default, cond.always_false, tag = "equivalent", reason = "combine_nonempty_xml_bases starts at the innermost scheme-bearing base via rposition, so collecting outer bases beyond it produces the identical combined URI.")]
                        has_scheme(base.as_ref()) {
                            // #[gamma::skip(literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "combine_nonempty_xml_bases ignores every ancestor base before the innermost scheme-bearing base, so continuing to collect outer bases does not change the result.")]
                            base_done = true;
                        }
                        scope.base_chain.push(base);
                    }
                },
            );
        }
        scope.base_chain.reverse();
        if !scope.base_chain.is_empty() {
            scope.base_resolved = BaseCache::Uncomputed;
        }
        scope
    }

    /// A mark that [`Self::restore`] can return to.
    pub(super) const fn mark(&self) -> usize {
        self.undo.len()
    }

    /// Undo every [`Self::enter`] made after `mark` was taken.
    pub(super) fn restore(&mut self, mark: usize) {
        while self.undo.len() > mark
            && let Some(entry) = self.undo.pop()
        {
            match entry {
                XmlUndo::Attr(local, previous) => {
                    // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "record_visit is a const no-op in production and only updates a test-only instrumentation counter otherwise.")]
                    record_visit();
                    match previous {
                        Some(prev) => {
                            self.effective.insert(local, prev);
                        }
                        None => {
                            self.effective.remove(local);
                        }
                    }
                }
                XmlUndo::BasePush(prev_resolved) => {
                    self.base_chain.pop();
                    self.base_resolved = prev_resolved;
                }
                XmlUndo::BaseReset {
                    prev_start,
                    prev_resolved,
                } => {
                    self.base_start = prev_start;
                    self.base_resolved = prev_resolved;
                }
            }
        }
    }

    /// Bring the `xml:*` attributes of `elem` into scope for its descendants.
    ///
    /// When `in_set` is `true`, `elem` is an output ancestor that emits its own `xml:base`, so
    /// the omitted-ancestor `xml:base` chain resets for descendants.
    pub(super) fn enter(
        &mut self,
        elem: ElementRef<'a, impl Navigator + ?Sized>,
        mode: CanonicalizationMode,
        in_set: bool,
    ) {
        let mut own_base = None;
        for_each_xml_attribute(
            elem,
            mode,
            |local, entry| {
                let previous = self.effective.insert(local, entry());
                self.undo.push(XmlUndo::Attr(local, previous));
            },
            |base| {
                if
                // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "own_base is only read when !in_set, and a well-formed XML element carries at most one xml:base attribute.")]
                !in_set && own_base.is_none() {
                    own_base = Some(base);
                }
            },
        );
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Outside InclusiveXml11, on_base is never invoked and base_chain stays empty with BaseCache::Empty, so entering this block is a no-op.")]
        mode == CanonicalizationMode::InclusiveXml11 {
            if in_set {
                if
                // #[gamma::skip(cond.always_true, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, relational.ne_to_eq, tag = "equivalent", reason = "base_start != base_chain.len() holds iff base_resolved != BaseCache::Empty, and resetting an already-empty slice pushes a harmless no-op BaseReset.")]
                self.base_start != self.base_chain.len()
                    || self.base_resolved != BaseCache::Empty
                {
                    let prev_start = self.base_start;
                    let prev_resolved = mem::replace(&mut self.base_resolved, BaseCache::Empty);
                    self.base_start = self.base_chain.len();
                    self.undo.push(XmlUndo::BaseReset {
                        prev_start,
                        prev_resolved,
                    });
                }
            } else if let Some(base) = own_base {
                let prev_resolved = mem::replace(&mut self.base_resolved, BaseCache::Uncomputed);
                self.base_chain.push(base);
                self.undo.push(XmlUndo::BasePush(prev_resolved));
            }
        }
    }

    fn resolve_ancestor_base(&mut self) -> Option<&str> {
        if self.base_resolved == BaseCache::Uncomputed {
            self.base_resolved = BaseCache::Resolved(combine_nonempty_xml_bases(
                &self.base_chain[self.base_start..],
            ));
        }
        self.base_resolved.as_deref()
    }

    /// Append the in-scope attributes that `elem` does not itself carry, then apply the Canonical
    /// XML 1.1 `xml:base` correction.
    pub(super) fn inherit(
        &mut self,
        elem: ElementRef<'a, impl Navigator + ?Sized>,
        mode: CanonicalizationMode,
        set: Option<&PositionSet>,
        attrs: &mut Vec<AttrEntry<'a>>,
    ) {
        let mut own = BTreeSet::new();
        let mut own_base = None;
        for a in elem.attributes() {
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "record_visit is a const no-op in production and only updates a test-only instrumentation counter otherwise.")]
            record_visit();
            if a.namespace_uri() == Some(XML_NS_URI) {
                let local = a.local_name();
                own.insert(local);
                let is_xml11_base =
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "own_base is only consulted inside the subsequent mode == CanonicalizationMode::InclusiveXml11 block, so capturing it in other modes has no effect.")]
                    mode == CanonicalizationMode::InclusiveXml11 && local == "base";
                if is_xml11_base && set.is_none_or(|s| s.contains(a.as_node().position())) {
                    own_base = Some(a.as_node().string_value());
                }
            }
        }
        for (local, entry) in &self.effective {
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "record_visit is a const no-op in production and only updates a test-only instrumentation counter otherwise.")]
            record_visit();
            if !own.contains(local) {
                attrs.push(entry.clone());
            }
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Outside InclusiveXml11 both ancestor_base and own_base are always None, so entering this match is a no-op.")]
        mode == CanonicalizationMode::InclusiveXml11 {
            let ancestor_base = self.resolve_ancestor_base();
            match (ancestor_base, own_base) {
                (None, None) => {}
                (Some(anc), None) => apply_xml_base_value(anc, attrs),
                (None, Some(own)) => {
                    if !attrs
                        .iter()
                        .any(|e| e.ns == XML_NS_URI && e.local == "base")
                    {
                        attrs.push(AttrEntry {
                            ns: XML_NS_URI,
                            local: "base",
                            prefix: Some("xml"),
                            value: own,
                        });
                    }
                }
                (Some(anc), Some(own)) => {
                    apply_xml_base_owned(combine_nonempty_xml_bases(&[anc, own.as_ref()]), attrs);
                }
            }
        }
    }
}

/// Visit the `xml:*` attributes of `elem`: inheritable attributes go to `visit`, and under C14N 1.1
/// any `xml:base` attribute goes to `on_base` without an extra attribute pass.
fn for_each_xml_attribute<'a>(
    elem: ElementRef<'a, impl Navigator + ?Sized>,
    mode: CanonicalizationMode,
    mut visit: impl FnMut(&'a str, &mut dyn FnMut() -> AttrEntry<'a>),
    mut on_base: impl FnMut(Cow<'a, str>),
) {
    for a in elem.attributes() {
        // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "record_visit is a const no-op in production and only updates a test-only instrumentation counter otherwise.")]
        record_visit();
        if a.namespace_uri() != Some(XML_NS_URI) {
            continue;
        }
        let local = a.local_name();
        // Only C14N 1.1 excludes xml:id and fixes up xml:base separately.
        if mode == CanonicalizationMode::InclusiveXml11 {
            if local == "id" {
                continue;
            }
            if local == "base" {
                on_base(a.as_node().string_value());
                continue;
            }
        }
        visit(local, &mut || AttrEntry {
            ns: XML_NS_URI,
            local,
            prefix: a
                .raw_qname()
                .prefix
                .map(|p| elem.as_node().document().interner().resolve(p)),
            value: a.as_node().string_value(),
        });
    }
}

/// Apply the Canonical XML 1.1 `xml:base` correction rather than inheriting only from the nearest ancestor.
/// Resolve the chain of `xml:base` values using RFC 3986.
/// The chain excludes the nearest output ancestor and includes the apex's own `xml:base` only when
/// that attribute is present in the node-set (or no subset filter applies).
/// Ancestors in the set emit their own `xml:base`, so the chain stops before them.
#[cfg(test)]
fn fixup_xml_base<'a>(
    elem: ElementRef<'a, impl Navigator + ?Sized>,
    set: Option<&PositionSet>,
    attrs: &mut Vec<AttrEntry<'a>>,
) {
    let mut chain = xml_base_chain(
        elem.as_node()
            .ancestors()
            .filter_map(crate::dom::NodeRef::as_element)
            .take_while(|anc| !set.is_some_and(|s| s.contains(anc.as_node().position()))),
    );
    if let Some(value) = xml_base_of_if_selected(elem, set) {
        chain.push(value);
    }
    if let Some(combined) = combine_xml_bases(&chain) {
        apply_xml_base_owned(combined, attrs);
    }
}

#[cfg(test)]
fn xml_base_of(node: ElementRef<'_, impl Navigator + ?Sized>) -> Option<Cow<'_, str>> {
    xml_base_of_if_selected(node, None)
}

#[cfg(test)]
fn xml_base_of_if_selected<'a>(
    node: ElementRef<'a, impl Navigator + ?Sized>,
    set: Option<&PositionSet>,
) -> Option<Cow<'a, str>> {
    for a in node.attributes() {
        if a.namespace_uri() == Some(XML_NS_URI)
            && a.local_name() == "base"
            && set.is_none_or(|s| s.contains(a.as_node().position()))
        {
            return Some(a.as_node().string_value());
        }
    }
    None
}

/// The `xml:base` values of `nearest_first` elements, outermost first.
#[cfg(test)]
fn xml_base_chain<'a, N: Navigator + ?Sized + 'a>(
    nearest_first: impl Iterator<Item = ElementRef<'a, N>>,
) -> Vec<Cow<'a, str>> {
    let mut chain: Vec<Cow<'a, str>> = Vec::new();
    for elem in nearest_first {
        if let Some(base) = xml_base_of(elem) {
            let stop = has_scheme(base.as_ref());
            chain.push(base);
            if stop {
                break;
            }
        }
    }
    chain.reverse();
    chain
}

fn apply_xml_base_value(value: &str, attrs: &mut Vec<AttrEntry<'_>>) {
    apply_xml_base_owned(String::from(value), attrs);
}

fn apply_xml_base_owned(combined: String, attrs: &mut Vec<AttrEntry<'_>>) {
    match attrs
        .iter()
        .position(|e| e.ns == XML_NS_URI && e.local == "base")
    {
        Some(i) => attrs[i].value = combined.into(),
        None => attrs.push(AttrEntry {
            ns: XML_NS_URI,
            local: "base",
            prefix: Some("xml"),
            value: combined.into(),
        }),
    }
}

/// The `xml:*` attributes that a new element with no attributes of its own inherits when it is
/// appended as a child of `parent` and canonicalized as the apex of an inclusive subtree.
#[cfg(feature = "dsig")]
pub(super) fn inherit_into_new_child<'a>(
    parent: NodeRef<'a, impl Navigator + ?Sized>,
    mode: CanonicalizationMode,
    attrs: &mut Vec<AttrEntry<'a>>,
) {
    let mut scope = XmlScope::of_ancestors(parent, mode, None);
    if let Some(parent) = parent.as_element() {
        scope.enter(parent, mode, false);
    }
    attrs.extend(scope.effective.values().cloned());
    if mode == CanonicalizationMode::InclusiveXml11
        && let Some(combined) = scope.resolve_ancestor_base()
    {
        apply_xml_base_value(combined, attrs);
    }
}

/// Combine a chain of `xml:base` values (outermost ancestor first, the apex's own value last) into
/// the single value the Canonical XML 1.1 fix-up emits.
///
/// A signature covers this function's output bytes. The function preserves two properties:
///
/// 1. A lone value stays unchanged. Without an ancestor base, there is nothing to resolve.
///    Rewriting the value can map distinct URI references onto one form.
/// 2. Empty path segments stay unchanged. RFC 3986 §3.3 treats an empty segment as a real segment.
///    `remove_dot_segments` (§5.2.4) never collapses `//`, so `a//c` and `a/c` mean different references.
///    Collapsing them lets two different documents canonicalize, and therefore sign, to the same bytes.
///
/// Otherwise, this matches the `xmlBuildURI`-compatible behavior that the conformance corpus expects.
fn append_relative_part<'a>(
    item: &'a str,
    path: &mut String,
    query: &mut Option<&'a str>,
    fragment: &mut Option<&'a str>,
) {
    let (next_path, next_query, next_fragment) = relative_parts(item);
    if next_path.is_empty() {
        *query = next_query.or(*query);
    } else {
        // Relative xml:base paths are directory-joined, including a bare `..`.
        if !path.is_empty() && !path.ends_with('/') {
            path.push('/');
        }
        path.push_str(next_path);
        *query = next_query;
    }
    *fragment = next_fragment;
}

/// Absolute parts resolve per RFC 3986.
/// A chain of relative references joins at directory boundaries and keeps leading `..` segments.
///
/// Runs in O(sum of input lengths) time and space.
#[cfg(any(test, feature = "dsig"))]
pub(super) fn combine_xml_bases<S: AsRef<str>>(chain: &[S]) -> Option<String> {
    if chain.is_empty() {
        return None;
    }
    Some(combine_nonempty_xml_bases(chain))
}

fn combine_nonempty_xml_bases<S: AsRef<str>>(chain: &[S]) -> String {
    let start = chain
        .iter()
        .rposition(|item| has_scheme(item.as_ref()))
        .unwrap_or(0);
    let active = &chain[start..];
    if active.len() == 1 {
        return String::from(active[0].as_ref());
    }

    let first = active[0].as_ref();
    let first_has_scheme = has_scheme(first);
    if !first_has_scheme && !active.iter().any(|item| item.as_ref().starts_with('/')) {
        // Pure relative chain: join paths once, track query/fragment slices, then remove dot
        // segments in a single linear pass.
        let mut path = String::new();
        let mut query: Option<&str> = None;
        let mut fragment: Option<&str> = None;
        for item in active {
            append_relative_part(item.as_ref(), &mut path, &mut query, &mut fragment);
        }
        let mut normalized = remove_relative_dot_segments(&path);
        if let Some(q) = query {
            normalized.push('?');
            normalized.push_str(q);
        }
        if let Some(f) = fragment {
            normalized.push('#');
            normalized.push_str(f);
        }
        return normalized;
    }

    // URI / rooted-path chain: maintain RFC 3986 components in place without re-scanning the
    // growing path on every step.
    let first_parts = parse_uri_parts(first);
    let mut scheme = first_parts.scheme;
    let mut authority = first_parts.authority;
    let mut path = String::from(first_parts.path);
    let mut query = first_parts.query;
    let mut fragment = first_parts.fragment;
    let mut rooted = first_has_scheme || first.starts_with('/');
    let mut path_clean = false;

    for item in &active[1..] {
        let next = item.as_ref();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "When !rooted, scheme and authority are None and a later active element starts with '/', so falling through to the RFC 3986 path overwrites all components identically at that rooted element.")]
        !rooted {
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "While !rooted, a subsequent element in active starts with '/' and unconditionally overwrites authority, path, query, fragment, and path_clean regardless of intermediate relative items.")]
            next.starts_with('/') {
                let r = parse_uri_parts(next);
                // #[gamma::skip(assign_value.default, stmt.delete_assign, tag = "equivalent", reason = "When !rooted, first_has_scheme was false so scheme is already None.")]
                scheme = None;
                authority = r.authority;
                path.clear();
                remove_dot_segments_into(&mut path, r.path);
                query = r.query;
                fragment = r.fragment;
                rooted = true;
                // #[gamma::skip(assign_value.default, literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "Leaving path_clean false only routes the next relative step through the equivalent full remove_dot_segments_into normalization.")]
                path_clean = true;
            } else {
                // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "While !rooted, a later active element starts with '/' and discards every prior relative path, query, and fragment.")]
                append_relative_part(next, &mut path, &mut query, &mut fragment);
            }
            // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "For a '/'-prefixed next, re-applying it in the RFC 3986 branch is idempotent; for a relative next while !rooted, a later '/' item discards it anyway.")]
            continue;
        }

        let r = parse_uri_parts(next);
        if r.authority.is_some() {
            authority = r.authority;
            path.clear();
            remove_dot_segments_into(&mut path, r.path);
            query = r.query;
            fragment = r.fragment;
            // #[gamma::skip(assign_value.default, literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "Leaving path_clean false only routes the next relative step through the equivalent full remove_dot_segments_into normalization.")]
            path_clean = true;
        } else if r.path.is_empty() {
            query = r.query.or(query);
            fragment = r.fragment;
        } else if r.path.starts_with('/') {
            path.clear();
            remove_dot_segments_into(&mut path, r.path);
            query = r.query;
            fragment = r.fragment;
            // #[gamma::skip(assign_value.default, literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "Leaving path_clean false only routes the next relative step through the equivalent full remove_dot_segments_into normalization.")]
            path_clean = true;
        } else {
            query = r.query;
            fragment = r.fragment;
            if authority.is_some() && path.is_empty() {
                path.push('/');
                // #[gamma::skip(assign_value.default, literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "Leaving path_clean false only routes the next relative step through the equivalent full remove_dot_segments_into normalization.")]
                path_clean = true;
            } else {
                let cut = path.rfind('/').map_or(0, |i| i + 1);
                path.truncate(cut);
            }
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Running full remove_dot_segments_into on an already-clean path produces the exact same normalized path as the incremental shortcut.")]
            !path_clean {
                path.push_str(r.path);
                let mut normalized = String::with_capacity(path.len());
                remove_dot_segments_into(&mut normalized, &path);
                path = normalized;
                // #[gamma::skip(assign_value.default, literal.bool_flip, stmt.delete_assign, tag = "equivalent", reason = "Leaving path_clean false only routes subsequent relative steps through the equivalent full remove_dot_segments_into normalization.")]
                path_clean = true;
            } else if path.ends_with('/') {
                path.pop();
                append_slash_dot_resolved(&mut path, r.path);
            } else {
                remove_dot_segments_into(&mut path, r.path);
            }
        }
    }

    recompose_uri(scheme, authority, &path, query, fragment)
}

struct UriParts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

fn parse_uri_parts(uri: &str) -> UriParts<'_> {
    let (rest, fragment) = match memchr(b'#', uri.as_bytes()) {
        Some(i) => (&uri[..i], Some(&uri[i + 1..])),
        None => (uri, None),
    };
    let (rest, query) = match memchr(b'?', rest.as_bytes()) {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let (scheme, rest) = split_uri_scheme(rest);
    let (authority, path) = match rest.strip_prefix("//") {
        Some(after) => match memchr(b'/', after.as_bytes()) {
            Some(i) => (Some(&after[..i]), &after[i..]),
            None => (Some(after), ""),
        },
        None => (None, rest),
    };
    UriParts {
        scheme,
        authority,
        path,
        query,
        fragment,
    }
}

fn split_uri_scheme(rest: &str) -> (Option<&str>, &str) {
    let bytes = rest.as_bytes();
    let Some(colon) = memchr3(
        b':',
        // #[gamma::skip(literal.byte_to_nul, tag = "equivalent", reason = "If '/' precedes ':', the scheme character check below rejects '/' and returns (None, rest) identically.")]
        b'/',
        // #[gamma::skip(literal.byte_to_nul, tag = "equivalent", reason = "parse_uri_parts already stripped '?' before split_uri_scheme, and '?' is also rejected by the scheme character check below.")]
        b'?', bytes,
    ) else {
        return (None, rest);
    };
    if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "When colon == 0, candidate is empty and chars.next().is_some_and(...) below immediately returns (None, rest).")]
    bytes[colon] != b':' || colon == 0 {
        return (None, rest);
    }
    let candidate = &rest[..colon];
    let mut chars = candidate.bytes();
    if !chars.next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return (None, rest);
    }
    if chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        (Some(candidate), &rest[colon + 1..])
    } else {
        (None, rest)
    }
}

fn recompose_uri(
    scheme: Option<&str>,
    authority: Option<&str>,
    path: &str,
    query: Option<&str>,
    fragment: Option<&str>,
) -> String {
    let mut out = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "String::with_capacity only receives a preallocation hint; the subsequent push_str calls grow the buffer as needed and write identical bytes.")]
        scheme.map_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the absent-scheme capacity hint only changes initial allocation size.")]
            0,
            |s| {
                // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "Valid RFC 3986 schemes have length >= 1, so s.len() - 1 never underflows and only lowers the preallocation hint.")]
                s.len()
                    +
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the scheme separator capacity hint only changes initial allocation size.")]
                    1
            },
        ) + authority.map_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the absent-authority capacity hint only changes initial allocation size.")]
            0,
            |a| {
                a.len()
                    + (
                        // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Increasing the authority preallocation hint timed out during mutation testing.")]
                        // #[gamma::skip(literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "Lowering the authority prefix capacity hint only changes initial allocation size.")]
                        2
                    )
            },
        ) + path.len()
            + query.map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the absent-query capacity hint only changes initial allocation size.")]
                0,
                |q| {
                    q.len()
                        +
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the query separator capacity hint only changes initial allocation size.")]
                        1
                },
            )
            + fragment.map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the absent-fragment capacity hint only changes initial allocation size.")]
                0,
                |f| {
                    f.len()
                        +
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the fragment separator capacity hint only changes initial allocation size.")]
                        1
                },
            ),
    );
    if let Some(s) = scheme {
        out.push_str(s);
        out.push(':');
    }
    if let Some(a) = authority {
        out.push_str("//");
        out.push_str(a);
    }
    out.push_str(path);
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Apply RFC 3986 §5.2.4 dot-segment removal to `"/" + ref_path` directly against an already-clean
/// `out` buffer (where `out` previously ended with `'/'`, which the caller popped).
fn append_slash_dot_resolved(out: &mut String, ref_path: &str) {
    let rest = if ref_path.starts_with("./") {
        &ref_path[1..] // keep leading '/'
    } else if ref_path == "." {
        out.push('/');
        return;
    } else if ref_path.starts_with("../") {
        pop_segment(out, 0);
        &ref_path[2..] // keep leading '/'
    } else if ref_path == ".." {
        pop_segment(out, 0);
        out.push('/');
        return;
    } else {
        // First segment starts with the virtual '/'.
        let end = memchr(b'/', ref_path.as_bytes()).unwrap_or(ref_path.len());
        out.push('/');
        out.push_str(&ref_path[..end]);
        &ref_path[end..]
    };
    remove_dot_segments_into_at(out, rest, 0);
}

fn remove_dot_segments_into(out: &mut String, path: &str) {
    let floor = out.len();
    remove_dot_segments_into_at(out, path, floor);
}

// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Every call site passes floor == 0 (either literal 0 or out.len() on a cleared/empty buffer), so defaulting floor to 0 is identical.")]
fn remove_dot_segments_into_at(out: &mut String, mut input: &str, floor: usize) {
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix(
            // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "Stripping an empty prefix never shrinks input and loops indefinitely.")]
            "../",
        ) {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to advance input after stripping '../' loops indefinitely.")]
            input = rest;
        } else if let Some(rest) = input.strip_prefix(
            // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "Stripping an empty prefix never shrinks input and loops indefinitely.")]
            "./",
        ) {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to advance input after stripping './' loops indefinitely.")]
            input = rest;
        } else if input.starts_with("/./") {
            // #[gamma::skip(stmt.delete_assign, literal.int_to_zero, tag = "timeout", reason = "Failing to advance past '/./' loops indefinitely.")]
            input = &input[2..];
        } else if
        // #[gamma::skip(cond.always_true, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Forcing the '/.' branch rewrites arbitrary input to '/' and loops indefinitely.")]
        input == "/." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to replace '/.' with '/' loops indefinitely.")]
            input = "/";
        } else if input.starts_with("/../") {
            // #[gamma::skip(stmt.delete_assign, literal.int_to_zero, tag = "timeout", reason = "Failing to advance past '/../' loops indefinitely.")]
            input = &input[3..];
            pop_segment(out, floor);
        } else if
        // #[gamma::skip(cond.always_true, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Forcing the '/..' branch rewrites arbitrary input to '/' and loops indefinitely.")]
        input == "/.." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to replace '/..' with '/' loops indefinitely.")]
            input = "/";
            pop_segment(out, floor);
        } else if input == "." || input == ".." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Failing to clear '.' or '..' loops indefinitely.")]
            input = "";
        } else {
            // #[gamma::skip(string.starts_with_to_ends_with, literal.char_to_distinct, literal.char_to_nul, tag = "timeout", reason = "Miscomputing the leading-slash offset leaves a leading '/' unconsumed and loops indefinitely.")]
            let start = usize::from(input.starts_with('/'));
            // #[gamma::skip(expr.decrement, arith.add_to_mul, tag = "timeout", reason = "Computing a zero or shortened segment end stops advancing input and loops indefinitely.")]
            let end = memchr(b'/', &input.as_bytes()[start..]).map_or(input.len(), |i| start + i);
            out.push_str(&input[..end]);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Failing to advance input appends the same segment forever until memory is exhausted.")]
            input = &input[end..];
        }
    }
}

// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Every call site passes floor == 0, so defaulting floor to 0 is identical.")]
fn pop_segment(out: &mut String, floor: usize) {
    let cut = out[floor..].rfind('/').unwrap_or(0);
    out.truncate(floor + cut);
}

fn relative_parts(reference: &str) -> (&str, Option<&str>, Option<&str>) {
    let (rest, fragment) = reference
        .split_once('#')
        .map_or((reference, None), |(rest, fragment)| (rest, Some(fragment)));
    let (path, query) = rest
        .split_once('?')
        .map_or((rest, None), |(path, query)| (path, Some(query)));
    (path, query, fragment)
}

/// Whether `uri` begins with an RFC 3986 `scheme` followed by `:` (so it is an absolute URI rather
/// than a relative reference).
#[cfg(feature = "dsig")]
pub(crate) fn has_scheme_uri(uri: &str) -> bool {
    has_scheme(uri)
}

fn has_scheme(uri: &str) -> bool {
    let mut chars = uri.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
            return false;
        }
    }
    false
}

/// Remove `.` and interior `..` segments from a relative path.
/// Preserve empty segments and leading `..` segments, which a relative `xml:base` chain must keep.
/// `../bar/` + `foo` is `../bar/foo`, not `bar/foo`.
fn remove_relative_dot_segments(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    let mut segments = path.split('/').peekable();
    while let Some(seg) = segments.next() {
        match seg {
            "." => {
                if segments.peek().is_none() {
                    stack.push("");
                }
            }
            ".." => match stack.pop() {
                // An empty segment is a real segment, so `a//..` pops the empty one, exactly as
                // RFC 3986 §5.2.4 does.
                Some(last) if last != ".." => {
                    if segments.peek().is_none() {
                        stack.push("");
                    }
                }
                Some(last) => {
                    stack.push(last);
                    stack.push("..");
                }
                None => stack.push(".."),
            },
            s => stack.push(s),
        }
    }
    stack.join("/")
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    #[cfg(all(feature = "std", feature = "dsig"))]
    use alloc::format;
    use alloc::vec;

    #[test]
    fn ordinary_base_and_lang_attributes_do_not_shadow_xml_attributes() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xml:base='https://example.test/root/' xml:lang='en'>\
             <child base='ordinary-base' lang='ordinary-lang'/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let child = root.child_elements().next().unwrap();
        let mut attrs = vec![AttrEntry {
            ns: "",
            local: "base",
            prefix: None,
            value: "ordinary-base".into(),
        }];
        inherit_xml_attributes(child, CanonicalizationMode::InclusiveXml11, &mut attrs);
        assert!(attrs.iter().any(|entry| entry.ns.is_empty()
            && entry.local == "base"
            && entry.value == "ordinary-base"));
        assert!(attrs.iter().any(|entry| entry.ns == XML_NS_URI
            && entry.local == "base"
            && entry.value == "https://example.test/root/"));
        assert!(
            attrs.iter().any(|entry| entry.ns == XML_NS_URI
                && entry.local == "lang"
                && entry.value == "en")
        );
    }

    #[test]
    fn xml_base_fixup_stops_at_the_nearest_output_ancestor() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:base="http://example.test/root/"><m xml:base="middle/"><c/></m></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let middle = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let child = doc
            .child_elements(middle)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let mut attrs = Vec::new();

        fixup_xml_base(
            crate::dom::NodeRef::new(&doc, child).as_element().unwrap(),
            Some(&PositionSet::resolve(&doc, [root]).unwrap()),
            &mut attrs,
        );

        assert_eq!(attrs.len(), 1);
        assert_eq!(attrs[0].local, "base");
        assert_eq!(attrs[0].value, "middle/");
    }

    #[test]
    fn base_resolution_distinguishes_uri_and_relative_join_rules() {
        assert_eq!(split_uri_scheme("x:a"), (Some("x"), "a"));
        assert_eq!(split_uri_scheme("a+b-c.1:rest"), (Some("a+b-c.1"), "rest"));
        assert_eq!(
            combine_xml_bases(&["dir/file", "child"]),
            Some("dir/file/child".into())
        );
        assert_eq!(
            combine_xml_bases(&["http://example.test/a/file", "child"]),
            Some("http://example.test/a/child".into())
        );
        assert_eq!(
            combine_xml_bases(&["http://outer.test/dir/", "x:child"]),
            Some("x:child".into())
        );
        assert_eq!(
            combine_xml_bases(&["http://outer.test/dir/", "ex+a-b.1:child"]),
            Some("ex+a-b.1:child".into())
        );
    }

    #[test]
    fn xml_base_chains_preserve_empty_paths_absolute_dot_segments_and_directory_separators() {
        for (base, next, expected) in [
            ("", "child", "child"),
            ("a", "?next", "a?next"),
            ("a/", "child", "a/child"),
            ("a/x", "child", "a/x/child"),
            ("/a/..", "?next", "/a/..?next"),
        ] {
            assert_eq!(
                combine_xml_bases(&[base, next]).as_deref(),
                Some(expected),
                "{base:?} + {next:?}"
            );
        }
    }

    #[cfg(all(feature = "std", feature = "dsig"))]
    fn shadowed_chain(depth: usize, width: usize, body: &str) -> (Document, String) {
        use core::fmt::Write as _;

        let mut xml = String::new();
        for level in 0..depth {
            xml.push_str("<n");
            for name in 0..width {
                write!(xml, " xml:a{name}='{level}'").unwrap();
            }
            xml.push('>');
        }
        xml.push_str(body);
        xml.push_str(&"</n>".repeat(depth));
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut names: Vec<String> = (0..width).map(|name| format!("a{name}")).collect();
        names.sort();
        let mut inherited = String::new();
        for name in &names {
            write!(inherited, " xml:{name}=\"{}\"", depth - 1).unwrap();
        }
        (doc, inherited)
    }

    #[cfg(all(feature = "std", feature = "dsig"))]
    #[test]
    fn signed_info_inherits_deep_xml_attributes_in_linear_visits() {
        use crate::c14n::CanonicalizationEngine;

        const DEPTH: usize = 9;
        const WIDTH: usize = 512;
        let (doc, inherited) = shadowed_chain(DEPTH, WIDTH, "<SignedInfo/>");
        let signed_info = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node())
            .descendants()
            .find(|node| node.local_name() == Some("SignedInfo"))
            .unwrap();
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
        ] {
            let engine = CanonicalizationEngine::builder().mode(mode).build();
            let _ = take_attribute_visits();
            let mut output = Vec::new();
            for chunk in engine.signature_subtree(signed_info) {
                output.extend_from_slice(&chunk.unwrap());
            }
            let visits = take_attribute_visits();
            let expected = format!("<SignedInfo{inherited}></SignedInfo>");
            assert_eq!(String::from_utf8(output).unwrap(), expected);
            assert!(
                visits <= 2 * DEPTH * WIDTH,
                "{visits} attribute visits for {DEPTH} ancestors of {WIDTH} attributes"
            );

            let parent = signed_info.parent().unwrap();
            let mut start_tag = String::new();
            engine.signature_new_child_start_tag(
                parent,
                ("ds", "SignedInfo"),
                "urn:ds",
                &mut start_tag,
            );
            let visits = take_attribute_visits();
            assert_eq!(
                start_tag,
                format!("<ds:SignedInfo xmlns:ds=\"urn:ds\"{inherited}>")
            );
            assert!(
                visits <= 2 * DEPTH * WIDTH,
                "{visits} attribute visits for a new child under {DEPTH} ancestors of {WIDTH} attributes"
            );
        }
    }

    #[cfg(all(feature = "std", feature = "dsig", feature = "readwrite-dom"))]
    #[test]
    fn a_new_child_start_tag_inherits_nothing_from_the_document_node_and_keeps_unprefixed_names() {
        use crate::c14n::CanonicalizationEngine;

        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let engine = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml10)
            .build();
        let start_tag = |doc: &Document, parent| {
            let mut out = String::new();
            engine.signature_new_child_start_tag(
                crate::dom::NodeRef::new(doc, parent),
                ("ds", "SignedInfo"),
                "urn:ds",
                &mut out,
            );
            out
        };
        assert_eq!(
            start_tag(&doc, doc.root_handle().as_node()),
            "<ds:SignedInfo xmlns:ds=\"urn:ds\">"
        );

        let root = doc.document_element_handle().unwrap();
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute_ns(Some(XML_NS_URI), None, "lang", "en")
            .unwrap();
        assert_eq!(
            start_tag(&doc, root.as_node()),
            "<ds:SignedInfo xmlns:ds=\"urn:ds\" lang=\"en\">"
        );
    }

    #[cfg(all(feature = "std", feature = "dsig"))]
    #[test]
    fn subset_apexes_share_one_inherited_xml_scope() {
        use crate::c14n::CanonicalizationEngine;

        const DEPTH: usize = 16;
        const WIDTH: usize = 64;
        const APEXES: usize = 128;
        let (doc, inherited) = shadowed_chain(DEPTH, WIDTH, &"<c/>".repeat(APEXES));
        let selected: BTreeSet<_> = crate::dom::NodeRef::new(&doc, doc.root_handle().as_node())
            .descendants()
            .filter(|node| node.local_name() == Some("c"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        assert_eq!(selected.len(), APEXES);
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
        ] {
            let engine = CanonicalizationEngine::builder().mode(mode).build();
            let _ = take_attribute_visits();
            let mut output = Vec::new();
            for chunk in engine.signature_subset(&doc, &selected) {
                output.extend_from_slice(&chunk.unwrap());
            }
            let visits = take_attribute_visits();
            let expected = format!("<c{inherited}></c>").repeat(APEXES);
            assert_eq!(String::from_utf8(output).unwrap(), expected);
            assert!(
                visits <= 2 * (DEPTH + APEXES) * WIDTH,
                "{visits} attribute visits for {APEXES} apexes under {DEPTH} ancestors of {WIDTH} attributes"
            );
        }
    }

    #[test]
    fn scheme_and_relative_dot_segment_recognition_are_exact() {
        assert!(has_scheme("a+b.c:part"));
        assert!(!has_scheme("1scheme:part"));
        assert!(!has_scheme("scheme?:part"));
        assert_eq!(remove_relative_dot_segments("a/./b"), "a/b");
        assert_eq!(remove_relative_dot_segments("a/b/../c"), "a/c");
        assert_eq!(combine_xml_bases::<&str>(&[]), None);
    }

    #[test]
    fn xml_scope_stops_ancestor_base_collection_at_selected_ancestor_and_keeps_own_base() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:base="http://example.test/root/"><mid xml:base="mid/"><leaf xml:base="own/"/></mid></r>"#,
        ))
        .expect("fixture parses");
        let root = doc.document_element().expect("root");
        let mid = root.as_node().child_elements().next().expect("mid");
        let leaf = mid.as_node().child_elements().next().expect("leaf");

        let selected =
            PositionSet::resolve(&doc, [mid.as_node().handle()]).expect("selected ancestor");
        let mut scope = XmlScope::of_ancestors(
            leaf.as_node(),
            CanonicalizationMode::InclusiveXml11,
            Some(&selected),
        );
        assert_eq!(scope.resolve_ancestor_base(), None);

        let mut attrs = Vec::new();
        scope.inherit(leaf, CanonicalizationMode::InclusiveXml11, None, &mut attrs);
        assert!(attrs.iter().any(|entry| {
            entry.ns == XML_NS_URI
                && entry.local == "base"
                && entry.prefix == Some("xml")
                && entry.value == "own/"
        }));
    }

    #[test]
    fn xml_scope_restores_base_pushes_and_resets_across_sibling_branches() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:base="http://example.test/root/"><a xml:base="a/"><a1/></a><b xml:base="b/"><b1/></b></r>"#,
        ))
        .expect("fixture parses");
        let root = doc.document_element().expect("root");
        let mut children = root.as_node().child_elements();
        let branch_a = children.next().expect("a");
        let branch_b = children.next().expect("b");

        let mut scope = XmlScope::default();
        scope.enter(root, CanonicalizationMode::InclusiveXml11, false);
        assert_eq!(
            scope.resolve_ancestor_base(),
            Some("http://example.test/root/")
        );

        let mark = scope.mark();
        scope.enter(branch_a, CanonicalizationMode::InclusiveXml11, false);
        assert_eq!(
            scope.resolve_ancestor_base(),
            Some("http://example.test/root/a/")
        );
        scope.restore(mark);
        assert_eq!(
            scope.resolve_ancestor_base(),
            Some("http://example.test/root/")
        );

        scope.enter(branch_b, CanonicalizationMode::InclusiveXml11, false);
        assert_eq!(
            scope.resolve_ancestor_base(),
            Some("http://example.test/root/b/")
        );
        scope.restore(mark);

        scope.enter(branch_a, CanonicalizationMode::InclusiveXml11, true);
        assert_eq!(scope.resolve_ancestor_base(), None);
        scope.restore(mark);
        scope.enter(branch_b, CanonicalizationMode::InclusiveXml11, false);
        assert_eq!(
            scope.resolve_ancestor_base(),
            Some("http://example.test/root/b/")
        );
    }

    #[test]
    fn inherit_keeps_own_xml_base_alongside_ordinary_base_and_xml_lang() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r><leaf xml:base="own/" xml:lang="en" base="plain"/></r>"#,
        ))
        .expect("fixture parses");
        let leaf = doc
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .next()
            .expect("leaf");

        for existing in [
            AttrEntry {
                ns: "",
                local: "base",
                prefix: None,
                value: "plain".into(),
            },
            AttrEntry {
                ns: XML_NS_URI,
                local: "lang",
                prefix: Some("xml"),
                value: "en".into(),
            },
        ] {
            let mut scope = XmlScope::default();
            let mut attrs = vec![existing];
            scope.inherit(leaf, CanonicalizationMode::InclusiveXml11, None, &mut attrs);
            assert!(
                attrs.iter().any(|entry| {
                    entry.ns == XML_NS_URI && entry.local == "base" && entry.value == "own/"
                }),
                "own xml:base must not be suppressed by non-xml:base entries"
            );
        }
    }

    #[test]
    fn combine_xml_bases_covers_rfc3986_components_schemes_and_dot_segments() {
        let cases: &[(&[&str], &str)] = &[
            (&["a/./b"], "a/./b"),
            (
                &["http://example.test/a/../b/file", "child"],
                "http://example.test/b/child",
            ),
            (&["rel", "/a#frag"], "/a#frag"),
            (&["rel", "/a/b", "c"], "/a/c"),
            (
                &["http://example.test/a#old", "#new"],
                "http://example.test/a#new",
            ),
            (
                &["http://example.test/a?old#f1", "/b?q2#f2"],
                "http://example.test/b?q2#f2",
            ),
            (
                &["http://example.test/a#old", "b#new"],
                "http://example.test/b#new",
            ),
            (&["urn:", "child"], "urn:child"),
            (&["urn:a/b", "c", "../d"], "urn:/d"),
            (
                &["http://example.test/a#old", "?q"],
                "http://example.test/a?q",
            ),
            (&["x://example.test/a/b", "c"], "x://example.test/a/c"),
            (
                &["a+b-c.d://example.test/x/y", "z"],
                "a+b-c.d://example.test/x/z",
            ),
            (&["file:///a/b", "c"], "file:///a/c"),
            (&["http://example.test/a", "?"], "http://example.test/a?"),
            (&["http://example.test/a", "#"], "http://example.test/a#"),
            (&["/a", "#long_fragment"], "/a#long_fragment"),
            (
                &["http://example.test/a/b", "c", "../x"],
                "http://example.test/x",
            ),
            (
                &["http://example.test/a/b", "c", ".."],
                "http://example.test/",
            ),
            (
                &["http://example.test/a/b", "c", "d/./e"],
                "http://example.test/a/d/e",
            ),
            (
                &["http://example.test/a/b", "c", "d."],
                "http://example.test/a/d.",
            ),
            (
                &["http://example.test/a/b", "c", "./../x"],
                "http://example.test/x",
            ),
            (
                &["http://example.test/a/b", "/x/.."],
                "http://example.test/",
            ),
        ];
        for &(chain, expected) in cases {
            assert_eq!(
                combine_xml_bases(chain).as_deref(),
                Some(expected),
                "chain={chain:?}"
            );
        }
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn has_scheme_uri_distinguishes_absolute_and_relative_uris() {
        assert!(has_scheme_uri("https://example.test/a"));
        assert!(!has_scheme_uri("relative/path"));
    }
}
