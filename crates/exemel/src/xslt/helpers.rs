//! Helper functions and constants shared by the XSLT engine.

use crate::chars::{is_ncname_char, is_ncname_start};
use crate::dom::NodeSource;
use crate::dom::{Navigator, NodeRef};
use crate::xpath::Value;
#[cfg(test)]
use crate::xslt::call::Call;
#[cfg(test)]
pub(super) use crate::xslt::decimal_format::{
    apply_grouping_to_digit_runs, validate_number_picture,
};
pub(super) use crate::xslt::decimal_format::{
    format_decimal_budgeted, parse_decimal_format, validate_decimal_format,
};
use crate::xslt::result::{OutputMethod, OutputSettings};
use crate::xslt::sort_key::SortKey;
use crate::xslt::sort_value::SortValue;
pub(super) use crate::xslt::vars::{VarBinding, Vars};
use crate::{Atom, NodeKind, XML_NS_URI};
use alloc::format;
use alloc::string::{String, ToString};
#[cfg(test)]
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::cmp::Ordering;

pub(super) const XSL_NS: &str = "http://www.w3.org/1999/XSL/Transform";
pub(super) const XML_NS: &str = XML_NS_URI;
/// Reserved for internal result-tree markers. Stylesheet modules must not declare it.
pub(super) const INTERNAL_NS: &str = "urn:x-exemel:xslt-internal";
pub(super) const INTERNAL_PREFIX: &str = "exemel-xslt-internal";
/// Local name, in [`INTERNAL_NS`], of the marker element wrapping `disable-output-escaping` text
/// captured into a result-tree fragment.
/// The marker records raw text, which bypasses escaping, and keeps it separate from adjacent escaped text.
/// `copy-of` emits the content raw again (§16.4), while `value-of` and string-value see ordinary text.
pub(super) const DOE_MARKER: &str = "doe";
pub(super) const PREC_ATTR: &str = "import-precedence";
pub(super) const PREC_LOW_ATTR: &str = "import-low";
/// Marks an imported/included module root in the compilation forest, so directive scope walks
/// remain inside that module (§14.1/§7.1).
pub(super) const SOURCE_ROOT_ATTR: &str = "source-root";

/// Compiler-owned metadata, kept separate from user attributes.
pub(super) fn internal_attribute<'a>(
    elem: crate::xslt::stylesheet_document::SheetRef<'a>,
    local: &str,
) -> Option<&'a str> {
    elem.stylesheet_internal_attribute(local)
}

/// Extract the first argument of every `document(...)` call at any nesting depth.
///
/// The scan respects balanced delimiters and string literals.
#[must_use]
#[cfg(test)]
fn document_call_arguments(expr: &str) -> Vec<String> {
    let bytes = expr.as_bytes();
    let mut args = Vec::new();
    let mut i = 0;
    while let Some(pos) = expr[i..].find("document") {
        let start = i + pos;
        i = start + "document".len();
        if start > 0 {
            let prev = bytes[start - 1];
            if prev == b'_' || prev == b'-' || prev.is_ascii_alphanumeric() {
                continue;
            }
        }
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'(' {
            continue;
        }
        j += 1;
        // Capture the first top-level argument (up to a depth-0 comma or the closing paren),
        // tracking nested parens and string literals.
        let arg_start = j;
        let mut depth = 1;
        let mut quote: Option<u8> = None;
        let mut done = false;
        while j < bytes.len() && !done {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else {
                match b {
                    b'\'' | b'"' => quote = Some(b),
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            done = true;
                        }
                    }
                    b',' if depth == 1 => done = true,
                    _ => {}
                }
            }
            if !done {
                j += 1;
            }
        }
        let arg = expr[arg_start..j].trim();
        if !arg.is_empty() {
            args.push(arg.to_string());
        }
        i = j;
    }
    args
}

/// Collapse `.` and `..` segments in a `/`-separated path.
#[cfg(test)]
fn normalize_uri_path(path: &str) -> String {
    let mut segs: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "." | "" => {
                // Keep a leading empty segment (absolute path) but drop interior `//` and `.`.
                if seg.is_empty() && segs.is_empty() {
                    segs.push(seg);
                }
            }
            ".." => {
                if matches!(segs.last(), Some(&s) if s != ".." && !s.is_empty()) {
                    segs.pop();
                } else {
                    segs.push(seg);
                }
            }
            other => segs.push(other),
        }
    }
    let trailing = path.ends_with('/');
    let mut out = segs.join("/");
    if trailing && !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// Scan `XPath` expression text for `document('literal')` / `document("literal")` calls, returning
/// the referenced URIs (including the empty string for `document('')`, the stylesheet self-doc) in
/// first-seen order.
///
/// Before evaluation, the engine adds static references to the source arena, the storage for tree nodes.
/// Ordinary paths can then navigate their nodes, and `document('')` has an identity distinct from the primary root.
/// Dynamic references resolve at runtime.
#[must_use]
#[cfg(test)]
fn scan_document_literals(xml: &str) -> Vec<String> {
    let bytes = xml.as_bytes();
    let mut uris = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'\'' | b'"') {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            i += usize::from(i < bytes.len());
            continue;
        }
        if !bytes[i..].starts_with(b"document") {
            i += 1;
            continue;
        }
        let start = i;
        i = start + "document".len();
        // Require a word boundary before "document" so we don't match e.g. "unparsed-document".
        let name_char_before = start > 0 && {
            let prev = bytes[start - 1];
            prev == b'_' || prev == b'-' || prev == b':' || prev.is_ascii_alphanumeric()
        };
        if name_char_before {
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || bytes[j] != b'(' {
            continue;
        }
        j += 1;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        if j >= bytes.len() || (bytes[j] != b'\'' && bytes[j] != b'"') {
            continue;
        }
        let quote = bytes[j];
        j += 1;
        let lit_start = j;
        while j < bytes.len() && bytes[j] != quote {
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        let mut end = j + 1;
        while end < bytes.len() && bytes[end].is_ascii_whitespace() {
            end += 1;
        }
        if end >= bytes.len() || !matches!(bytes[end], b')' | b',') {
            continue;
        }
        let Some(uri) = xml.get(lit_start..j) else {
            continue;
        };
        if !uris.iter().any(|u: &String| u == uri) {
            uris.push(uri.to_string());
        }

        i = j + 1;
    }
    uris
}

#[cfg(test)]
fn compare_sort_keys(a: &[SortKey], b: &[SortKey]) -> Ordering {
    compare_sort_keys_counted(a, b).0
}

/// Compare two sort-key rows and return both the ordering and the byte-level work performed.
pub(super) fn compare_sort_keys_counted(a: &[SortKey], b: &[SortKey]) -> (Ordering, u64) {
    let mut work = 0u64;
    for (ak, bk) in a.iter().zip(b) {
        let mut ord = match (&ak.value, &bk.value) {
            (SortValue::Number(x), SortValue::Number(y)) => {
                work = work.saturating_add(1);
                match (x.is_nan(), y.is_nan()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => x.partial_cmp(y).unwrap_or(
                        // #[gamma::skip(ordering.equal_to_less, ordering.equal_to_greater, tag = "equivalent", reason = "Both operands were checked non-NaN; partial_cmp is always Some for finite numbers and infinities.")]
                        Ordering::Equal,
                    ),
                }
            }
            (
                SortValue::Text {
                    text: x,
                    folded: x_folded,
                },
                SortValue::Text {
                    text: y,
                    folded: y_folded,
                },
            ) => {
                let (ord, cost) = compare_text_sort_counted(
                    (x, x_folded.as_deref()),
                    (y, y_folded.as_deref()),
                    ak.upper_first,
                    ak.descending,
                );
                work = work.saturating_add(cost);
                ord
            }
            _ => {
                work = work.saturating_add(1);
                Ordering::Equal
            }
        };
        if ak.descending
            && !matches!(
                (&ak.value, &bk.value),
                (SortValue::Text { .. }, SortValue::Text { .. })
            )
        {
            ord = ord.reverse();
        }
        if ord != Ordering::Equal {
            return (ord, work);
        }
    }
    (Ordering::Equal, work)
}

/// The per-character lowercase fold of a sort key, or `None` when the key is its own fold.
pub(super) fn fold_sort_text(text: &str) -> Option<String> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For ASCII text, char::to_lowercase produces exactly the same one-byte mapping as to_ascii_lowercase. The general changes predicate detects precisely uppercase ASCII, so both branches return None or the identical folded String, without budget charges.")]
    text.is_ascii() {
        text.bytes()
            .any(|byte| byte.is_ascii_uppercase())
            .then(|| text.to_ascii_lowercase())
    } else {
        let changes = |c: char| {
            let mut lower = c.to_lowercase();
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "In this toolchain's Unicode18 lowercase table the only multi-scalar mapping is U+0130 to i plus combining dot, whose first scalar already differs. Every non-singleton mapping therefore satisfies the second disjunct; the iterator has no side effects.")]
            lower.len() != 1 || lower.next() != Some(c)
        };
        text.chars().any(changes).then(|| {
            let mut folded = String::with_capacity(text.len());
            folded.extend(text.chars().flat_map(char::to_lowercase));
            folded
        })
    }
}

fn cmp_str_counted(a: &str, b: &str) -> (Ordering, u64) {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let common = ab.iter().zip(bb.iter()).take_while(|(x, y)| x == y).count();
    let ord = match (ab.get(common), bb.get(common)) {
        (Some(x), Some(y)) => x.cmp(y),
        (None, Some(_)) => Ordering::Less,
        // #[gamma::skip(ordering.greater_to_less, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        (Some(_), None) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    (
        ord,
        u64::try_from(common.saturating_add(1)).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "common <= usize::MAX fits in u64 on all 32-bit and 64-bit targets, so u64::try_from never returns Err and unwrap_or is unreachable.")]
            u64::MAX,
        ),
    )
}

/// Compare `(text, fold_sort_text(text))` pairs. UTF-8 byte order is code point order, so
/// comparing the folded strings matches comparing the folded characters.
#[cfg(test)]
fn compare_text_sort(
    a: (&str, Option<&str>),
    b: (&str, Option<&str>),
    upper_first: bool,
    descending: bool,
) -> Ordering {
    compare_text_sort_counted(a, b, upper_first, descending).0
}

fn compare_text_sort_counted(
    (a, a_folded): (&str, Option<&str>),
    (b, b_folded): (&str, Option<&str>),
    upper_first: bool,
    descending: bool,
) -> (Ordering, u64) {
    let (mut lower, mut work) = cmp_str_counted(a_folded.unwrap_or(a), b_folded.unwrap_or(b));
    if descending {
        lower = lower.reverse();
    }
    if lower != Ordering::Equal {
        return (lower, work);
    }
    // Same-case aliases such as K and K must tie. Comparing complete case-rank
    // sequences also defines a transitive ordering when lowercase expands a character.
    work = work.saturating_add(u64::try_from(a.len().min(b.len())).unwrap_or(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "a.len().min(b.len()) <= usize::MAX fits in u64 on all 32-bit and 64-bit targets, so u64::try_from never returns Err and unwrap_or is unreachable.")]
        u64::MAX,
    ));
    let case = if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For ASCII strings, the Unicode character branch yields exactly the same !is_lowercase case-rank sequence as the byte branch using !is_ascii_lowercase. Their folded-string comparison and descending/case-order reversals are shared and unchanged.")]
    a.is_ascii() && b.is_ascii() {
        a.bytes()
            .map(|byte| !byte.is_ascii_lowercase())
            .cmp(b.bytes().map(|byte| !byte.is_ascii_lowercase()))
    } else {
        a.chars()
            .map(|c| !c.is_lowercase())
            .cmp(b.chars().map(|c| !c.is_lowercase()))
    };
    let ord = if upper_first == descending {
        case
    } else {
        case.reverse()
    };
    (ord, work)
}

#[cfg(test)]
mod sort_order_tests {
    use super::{compare_text_sort, fold_sort_text};
    use core::cmp::Ordering;

    fn compare(a: &str, b: &str, upper_first: bool, descending: bool) -> Ordering {
        compare_text_sort(
            (a, fold_sort_text(a).as_deref()),
            (b, fold_sort_text(b).as_deref()),
            upper_first,
            descending,
        )
    }

    #[test]
    fn sort_text_fold_is_skipped_only_when_lowercasing_changes_nothing() {
        assert_eq!(fold_sort_text("abc-é"), None);
        assert_eq!(fold_sort_text("abc"), None);
        assert_eq!(fold_sort_text("aBc").as_deref(), Some("abc"));
        assert_eq!(fold_sort_text("xÉ").as_deref(), Some("xé"));
        assert_eq!(fold_sort_text("é\u{1c5}").as_deref(), Some("é\u{1c6}"));
        assert_eq!(fold_sort_text("é\u{130}").as_deref(), Some("éi\u{307}"));
    }

    #[test]
    fn unicode_sort_is_a_total_preorder() {
        let values = [
            "",
            "K",
            "k",
            "\u{212a}",
            "KK",
            "Kk",
            "\u{212a}k",
            "kK",
            "kk",
            "k\u{212a}",
            "Å",
            "\u{212b}",
            "å",
            "İ",
            "i\u{307}",
            "I\u{307}",
            "S",
            "s",
            "ſ",
        ];
        for upper_first in [false, true] {
            for descending in [false, true] {
                let cmp = |a, b| compare(a, b, upper_first, descending);
                for a in values {
                    assert_eq!(cmp(a, a), Ordering::Equal);
                    for b in values {
                        assert_eq!(cmp(a, b), cmp(b, a).reverse(), "{a:?}, {b:?}");
                        assert_eq!(
                            compare(a, b, upper_first, true),
                            compare(a, b, upper_first, false).reverse(),
                        );
                        for c in values {
                            if cmp(a, b).is_le() && cmp(b, c).is_le() {
                                assert!(cmp(a, c).is_le(), "{a:?}, {b:?}, {c:?}");
                            }
                        }
                    }
                }
                assert_eq!(cmp("K", "\u{212a}"), Ordering::Equal);
                assert_eq!(cmp("Å", "\u{212b}"), Ordering::Equal);
            }
        }
    }
}

#[cfg(test)]
fn parse_call_prefix(expr: &str) -> Option<Call> {
    let expr = expr.trim_ascii();
    let mut chars = expr.char_indices();
    let (_, first) = chars.next()?;
    if !(first == '_' || first.is_alphabetic()) {
        return None;
    }
    let mut name_end = first.len_utf8();
    for (i, c) in chars {
        if c == '_' || c == '-' || c == '.' || c.is_alphanumeric() {
            name_end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if expr[name_end..].chars().next()? != '(' {
        return None;
    }
    let mut depth = 0usize;
    let mut quote = None;
    for (i, c) in expr[name_end..].char_indices() {
        let abs = name_end + i;
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let args = split_args(&expr[name_end + 1..abs]);
                    let suffix = expr[abs + 1..].trim_ascii().to_string();
                    return Some(Call {
                        name: CompactString::from(&expr[..name_end]),
                        args: args.into_iter().map(String::into_boxed_str).collect(),
                        suffix: suffix.into_boxed_str(),
                    });
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
fn split_args(s: &str) -> Vec<String> {
    // Top-level commas (outside quotes and parentheses); empty parts are kept so `f(a,)` and
    // `f(a,,b)` preserve their argument arity.
    split_top_level(s, ',', false, true)
}

#[cfg(test)]
fn key_values(value: Value, doc: &(impl Navigator + ?Sized)) -> Vec<String> {
    match value {
        Value::Nodes(nodes) => nodes
            .iter()
            .map(|&n| crate::dom::NodeRef::new(doc, n).string_value().into_owned())
            .collect(),
        other => vec![other.into_string(doc)],
    }
}

pub(super) fn default_priority(pattern: &str) -> f64 {
    let p = pattern.trim_ascii();
    if p.contains('/') || p.contains('[') {
        return 0.5;
    }
    // Classify by the node test, independent of axis abbreviation: the priority of e.g.
    // `attribute::node()` equals that of `@node()`, and `child::*` equals that of `*` (XSLT 1.0
    // §5.5). Strip a leading `child::`/`attribute::` axis or `@`, then look at the node test.
    let node_test = p
        .strip_prefix("child::")
        .or_else(|| p.strip_prefix("attribute::"))
        .unwrap_or(p);
    let node_test = node_test
        .strip_prefix('@')
        .unwrap_or(node_test)
        .trim_ascii();
    // `processing-instruction(Literal)` matches a specific target and has priority 0, like a
    // QName; only the bare `processing-instruction()` node test has priority -0.5.
    let bare_pi = node_test.starts_with("processing-instruction(")
        && node_test.ends_with(')')
        && node_test["processing-instruction(".len()..node_test.len() - 1]
            .trim_ascii()
            .is_empty();
    if matches!(node_test, "*" | "node()" | "text()" | "comment()") || bare_pi {
        -0.5
    } else if node_test.ends_with(":*") {
        // A namespace wildcard `NCName:*` (or `@NCName:*`) has default priority -0.25,
        // between a generic node test (-0.5) and a specific QName (0) - XSLT 1.0 §5.5.
        -0.25
    } else {
        0.0
    }
}

pub(super) fn split_pattern_alternatives(pattern: &str) -> Vec<String> {
    // Top-level `|` (outside quotes, `[...]` predicates, and parentheses); empty alternatives are
    // dropped.
    split_top_level(pattern, '|', true, false)
}

/// The number of alternatives [`split_pattern_alternatives`] yields, counted without allocating.
pub(super) fn count_pattern_alternatives(pattern: &str) -> usize {
    let mut count = 0usize;
    visit_top_level(pattern, '|', true, false, |_| count += 1);
    count
}

/// Split `s` on top-level occurrences of `sep`.
/// Ignore separators inside quoted strings, parenthesized groups, or, when `track_brackets` is true, `[...]` predicates.
/// Trim each part with `trim_ascii`.
/// When `keep_empty` is true, retain empty parts so trailing and inner separators preserve arity, as in function-argument lists.
/// When `keep_empty` is false, drop empty parts.
/// In either mode, input that is empty after trimming and has no separator yields no parts.
fn split_top_level(s: &str, sep: char, track_brackets: bool, keep_empty: bool) -> Vec<String> {
    let mut out = Vec::new();
    visit_top_level(s, sep, track_brackets, keep_empty, |part| {
        out.push(part.to_string());
    });
    out
}

/// Pass each part [`split_top_level`] would return to `visit`, in order.
fn visit_top_level(
    s: &str,
    sep: char,
    track_brackets: bool,
    keep_empty: bool,
    mut visit: impl FnMut(&str),
) {
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut quote = None;
    let mut push_part = |part: &str| {
        let trimmed = part.trim_ascii();
        if keep_empty || !trimmed.is_empty() {
            visit(trimmed);
        }
    };
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '[' if track_brackets => bracket_depth += 1,
            ']' if
                // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "This is only the closing-bracket guard. When track_brackets is false, opening brackets never increment bracket_depth; it stays zero. Entering the closing arm unconditionally performs zero.saturating_sub(1), still zero. When tracking is true the original guard already enters the same arm. The separators and emitted slices are unchanged.")]
                track_brackets => bracket_depth = bracket_depth.saturating_sub(1),
            _ if c == sep && paren_depth == 0 && bracket_depth == 0 => {
                push_part(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    // The final part is emitted unless the whole input is blank, which would otherwise spuriously
    // yield a single empty part in `keep_empty` mode. A blank input holds no separator, because
    // every caller separates on a non-whitespace character.
    if !s.trim_ascii().is_empty() {
        push_part(&s[start..]);
    }
}

/// Resolve a relative `xsl:import`/`xsl:include` href against the containing stylesheet's base URI.
/// Nested imports therefore resolve relative to their own stylesheets (XSLT 1.0 §3.2, RFC 3986).
/// URI components and dot segments are resolved without treating an authority as a path.
pub(super) fn resolve_href(base: &str, href: &str) -> String {
    // A `file:`-scheme href with an opaque (non-`/`) path — e.g. `file:imp27c.xsl` — is a relative
    // reference resolved against the base URI (as Xalan treats it); strip the scheme and fall
    // through to relative resolution. `file://host/…` and `file:/abs` stay absolute.
    let href = match href.strip_prefix("file:") {
        Some(rest) if !rest.starts_with('/') => rest,
        _ => href,
    };
    crate::schema_loading::resolve_location(Some(base), href)
}

pub(super) fn gather_namespaces(
    root: crate::xslt::stylesheet_document::SheetRef<'_>,
) -> Vec<(String, String)> {
    let doc = root.document();
    let mut namespaces = Vec::new();
    for ns in root
        .as_element()
        .into_iter()
        .flat_map(|element| element.namespaces().map(crate::dom::NamespaceRef::as_node))
    {
        if let Some((prefix, uri)) = ns.raw_namespace_binding()
            && let Some(p) = prefix
        {
            namespaces.push((
                doc.interner().resolve(p).to_string(),
                doc.interner().resolve(uri).to_string(),
            ));
        }
    }
    namespaces
}

pub(super) fn parse_output(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    output: &mut OutputSettings,
) {
    if let Some(method) = node.stylesheet_attribute("method") {
        output.method = match method {
            "html" => OutputMethod::Html,
            "text" => OutputMethod::Text,
            _ => OutputMethod::Xml,
        };
        output.method_specified = true;
    }
    if let Some(indent) = node.stylesheet_attribute("indent") {
        output.indent = indent == "yes";
    }
    if let Some(omit) = node.stylesheet_attribute("omit-xml-declaration") {
        output.omit_xml_declaration = omit == "yes";
    }
    if let Some(encoding) = node.stylesheet_attribute("encoding") {
        output.encoding = Some(encoding.into());
    }
    if let Some(standalone) = node.stylesheet_attribute("standalone") {
        output.standalone = Some(standalone == "yes");
    }
    if let Some(public_id) = node.stylesheet_attribute("doctype-public") {
        output.doctype_public = Some(public_id.into());
    }
    if let Some(system_id) = node.stylesheet_attribute("doctype-system") {
        output.doctype_system = Some(system_id.into());
    }
    if let Some(media_type) = node.stylesheet_attribute("media-type") {
        output.media_type = Some(media_type.into());
    }
    if let Some(cdata) = node.stylesheet_attribute("cdata-section-elements") {
        for tok in cdata.split_whitespace() {
            let expanded = match tok.split_once(':') {
                Some((prefix, local)) => match node.namespace_for_prefix(Some(prefix)) {
                    Some(uri) => format!("{{{uri}}}{local}"),
                    None => tok.to_string(),
                },
                None => match node.namespace_for_prefix(None) {
                    Some(uri) if !uri.is_empty() => format!("{{{uri}}}{tok}"),
                    _ => tok.to_string(),
                },
            };
            output.cdata_section_elements.insert(expanded);
        }
    }
}

/// Whether `s` is a lexically valid `QName` (`Prefix:LocalPart` or `LocalPart`, each a non-empty
/// `NCName`). Used for §7.1.2/§7.1.3 recovery when a computed element/attribute name is malformed.
pub(super) fn is_valid_qname(s: &str) -> bool {
    fn is_ncname(part: &str) -> bool {
        let mut chars = part.chars();
        match chars.next() {
            Some(c) if is_ncname_start(c) => {}
            _ => return false,
        }
        chars.all(is_ncname_char)
    }
    let mut parts = s.split(':');
    let first = parts.next().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "str::split always yields a first item, even for an empty input string. Therefore the unwrap_or fallback selected by this mutation is unreachable; QName validation always examines the actual first part.")]
        "",
    );
    match parts.next() {
        None => is_ncname(first),
        Some(second) => parts.next().is_none() && is_ncname(first) && is_ncname(second),
    }
}

/// Resolve a `QName` that names a mode or key to a canonical expanded-name string `{namespace}local` (XSLT 1.0 §5.7, §12.2).
/// Two prefixes bound to the same namespace URI then compare equal.
/// An unprefixed name is in no namespace (the default namespace does not apply to
/// mode/key names).
/// An unresolved prefix uses the raw `QName` instead.
/// Both sides normalize the same way, so matching remains consistent.
pub(super) fn expanded_name(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    qname: &str,
) -> String {
    match qname.split_once(':') {
        Some((prefix, local)) => match node.namespace_for_prefix(Some(prefix)) {
            Some(ns) => {
                let mut s = String::with_capacity(
                    ns.len() + local.len() +
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The selected 2 is only a String reservation hint for braces in an expanded name. All four pushes (opening brace, namespace, closing brace, local) remain unchanged, and the String grows if the hint is smaller. No retained-capacity/work meter observes this reservation.")]

                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The selected 2 is only a String reservation hint for braces in an expanded name. All four pushes (opening brace, namespace, closing brace, local) remain unchanged, and the String grows if the hint is smaller. No retained-capacity/work meter observes this reservation.")]

                    // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "The selected 2 is only a String reservation hint for braces in an expanded name. All four pushes (opening brace, namespace, closing brace, local) remain unchanged, and the String grows if the hint is smaller. No retained-capacity/work meter observes this reservation.")]
                    2,
                );
                s.push('{');
                s.push_str(ns);
                s.push('}');
                s.push_str(local);
                s
            }
            None => qname.to_string(),
        },
        None => qname.to_string(),
    }
}

/// Whether an `XPath` expression string contains a variable reference (`$name`) outside a string
/// literal. Used to enforce XSLT 1.0 §12.2 (an `xsl:key` `match`/`use` must not use a variable).
pub(super) fn expr_has_variable_ref(s: &str) -> bool {
    let mut quote: Option<char> = None;
    for c in s.chars() {
        if let Some(q) = quote {
            if c == q {
                quote =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The selected expression is the absent Option value None (the quote state or traversal termination). Option::default() is None for every payload type, with no payload construction or side effects.")]
                    None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '$' {
            return true;
        }
    }
    false
}

/// Whether a pattern string calls the `current()` function outside a string literal (a bare `current`
/// name immediately followed by `(`). XSLT 1.0 §12.4 forbids `current()` in a pattern.
pub(super) fn pattern_has_current(s: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut prev: Option<char> = None;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default Option<char> is exactly None.")]
                    None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if s[i..].starts_with("current")
            && prev.is_none_or(|p| !is_xml_name_char(p))
            && s[i + "current".len()..].trim_start().starts_with('(')
        {
            return true;
        }
        prev = Some(c);
    }
    false
}

fn is_xml_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == ':'
}

pub(super) fn system_property(namespace: Option<&str>, local: &str) -> Value {
    // §15: xsl:version is a number; the vendor properties are strings; unknown properties are the
    // empty string.
    if namespace != Some(XSL_NS) {
        return Value::Str(String::new());
    }
    match local {
        "version" => Value::Num(1.0),
        "vendor" => Value::Str("Exemel".into()),
        "vendor-url" => Value::Str("https://github.com/geeknoid/xml".into()),
        _ => Value::Str(String::new()),
    }
}

pub(super) fn function_available(namespace: Option<&str>, local: &str) -> bool {
    (namespace.is_none() || namespace == Some(XSL_NS))
        && matches!(
            local,
            "boolean"
                | "ceiling"
                | "concat"
                | "contains"
                | "count"
                | "current"
                | "document"
                | "element-available"
                | "false"
                | "floor"
                | "format-number"
                | "function-available"
                | "generate-id"
                | "id"
                | "key"
                | "lang"
                | "last"
                | "local-name"
                | "name"
                | "namespace-uri"
                | "normalize-space"
                | "not"
                | "number"
                | "position"
                | "round"
                | "starts-with"
                | "string"
                | "string-length"
                | "substring"
                | "substring-after"
                | "substring-before"
                | "sum"
                | "system-property"
                | "translate"
                | "true"
                | "unparsed-entity-uri"
        )
}

pub(super) fn element_available(namespace: Option<&str>, local: &str) -> bool {
    // XSLT 1.0 §15.2/§2.4: true only for *instructions* (elements usable in a template body).
    // attribute-set/sort/when/otherwise/with-param/param are structural sub-elements, not
    // instructions, so element-available is false for them.
    namespace == Some(XSL_NS)
        && matches!(
            local,
            "apply-imports"
                | "apply-templates"
                | "attribute"
                | "call-template"
                | "choose"
                | "comment"
                | "copy"
                | "copy-of"
                | "element"
                | "fallback"
                | "for-each"
                | "if"
                | "message"
                | "number"
                | "processing-instruction"
                | "text"
                | "value-of"
                | "variable"
        )
}

/// A compiled `NameTest` from `xsl:strip-space` or `xsl:preserve-space` with prefixes resolved in
/// the declaring element's namespace scope (XSLT 1.0 §3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SpaceNameTest {
    /// `*` (default priority -0.5)
    Any,
    /// `prefix:*` resolved to a namespace URI (default priority -0.25)
    Namespace(CompactString),
    /// `local` (null namespace) or `prefix:local` (default priority 0.0)
    Name {
        namespace: Option<CompactString>,
        local: CompactString,
    },
}

impl SpaceNameTest {
    fn priority_rank(&self) -> u8 {
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "priority_rank is private and only compared for order between two SpaceNameTest variants; shifting (0, 1, 2) to (1, 2, 3) is strictly order-preserving.")]
        match self {
            Self::Any => 0,
            Self::Namespace(_) => 1,
            Self::Name { .. } =>
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "priority_rank is private and only compared for order between two SpaceNameTest variants; mapping (0, 1, 2) to (0, 1, 3) is strictly order-preserving.")]
            {
                2
            }
        }
    }

    pub(super) fn matches(&self, node: NodeRef<'_, impl Navigator + ?Sized>) -> bool {
        if node.kind() != NodeKind::Element {
            return false;
        }
        match self {
            Self::Any => true,
            Self::Namespace(uri) => node.namespace_uri() == Some(uri.as_str()),
            Self::Name { namespace, local } => {
                node.namespace_uri() == namespace.as_deref()
                    && node.local_name() == Some(local.as_str())
            }
        }
    }
}

/// One resolved `xsl:strip-space` or `xsl:preserve-space` `NameTest` together with its declaring
/// module's import precedence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SpaceRule {
    pub(super) test: SpaceNameTest,
    pub(super) import_precedence: i32,
}

/// Parse whitespace-separated `NameTests` from an `xsl:strip-space` or `xsl:preserve-space`
/// `elements` attribute, resolving any prefixes against the declaring element `node`.
pub(super) fn parse_space_rules(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    import_precedence: i32,
    out: &mut Vec<SpaceRule>,
) {
    let attr = node.stylesheet_attribute("elements").unwrap_or_default();
    for raw in attr.split_whitespace() {
        let test = if raw == "*" {
            SpaceNameTest::Any
        } else if let Some((prefix, local)) = raw.split_once(':') {
            let Some(uri) = node.namespace_for_prefix(Some(prefix)) else {
                continue;
            };
            if local == "*" {
                SpaceNameTest::Namespace(CompactString::from(uri))
            } else {
                SpaceNameTest::Name {
                    namespace: Some(CompactString::from(uri)),
                    local: CompactString::from(local),
                }
            }
        } else {
            SpaceNameTest::Name {
                namespace: None,
                local: CompactString::from(raw),
            }
        };
        out.push(SpaceRule {
            test,
            import_precedence,
        });
    }
}

/// Whether `xsl:strip-space` strips a whitespace-only source text node (§3.4).
/// Conflicts rank by import precedence first, then `NameTest` specificity (`local` > `ns:*` > `*`).
pub(super) fn source_text_stripped_rules(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    strip: &[SpaceRule],
    preserve: &[SpaceRule],
    space_preserved: bool,
) -> bool {
    if !matches!(node.kind(), NodeKind::Text | NodeKind::CData) {
        return false;
    }
    if !node
        .node_text()
        .unwrap_or_default()
        .chars()
        .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return false;
    }
    let parent = node.parent().unwrap_or(node);
    if space_preserved {
        return false;
    }
    let best = |rules: &[SpaceRule]| {
        rules
            .iter()
            .filter(|rule| rule.test.matches(parent))
            .map(|rule| (rule.import_precedence, rule.test.priority_rank()))
            .max()
    };
    match (best(strip), best(preserve)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(s), Some(p)) => s > p,
    }
}

/// The default priority of a strip-space/preserve-space `NameTest`: `*` is -0.5, a
/// namespace wildcard `ns:*` is -0.25, and a specific name is 0.
#[cfg(test)]
fn name_test_priority(pattern: &str) -> f64 {
    let p = pattern.trim_ascii();
    if p == "*" {
        -0.5
    } else if p.ends_with(":*") {
        -0.25
    } else {
        0.0
    }
}

/// Whether source element `node` matches an `xsl:strip-space`/`preserve-space` `elements` name test
/// (`*`, `ns:*`, `ns:local`, or `local`), resolving prefixes against the stylesheet `namespaces`.
#[cfg(test)]
pub(super) fn strip_name_matches(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    pattern: &str,
    namespaces: &[(String, String)],
) -> bool {
    if node.kind() != NodeKind::Element {
        return false;
    }
    let pattern = pattern.trim_ascii();
    if pattern == "*" {
        return true;
    }
    let node_ns = node.namespace_uri().unwrap_or("");
    if let Some((prefix, local)) = pattern.split_once(':') {
        let Some(uri) = namespaces
            .iter()
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.as_str())
        else {
            return false;
        };
        return node_ns == uri && (local == "*" || node.local_name() == Some(local));
    }
    node_ns.is_empty() && node.local_name() == Some(pattern)
}

/// Effective `xml:space` scope at `node`, given its parent's effective scope.
pub(super) fn xml_space_scope(node: NodeRef<'_, impl Navigator + ?Sized>, inherited: bool) -> bool {
    node.as_element()
        .and_then(|element| element.attribute_ns(Some(XML_NS), "space"))
        .map_or(inherited, |value| value == "preserve")
}

/// Whether `xsl:strip-space` strips a whitespace-only source text node (§3.4).
/// A strip pattern must match its parent with default-priority strictly greater than every matching preserve pattern.
/// The node must also be outside any `xml:space="preserve"` region.
#[cfg(test)]
fn source_text_stripped(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    strip: &[CompactString],
    preserve: &[CompactString],
    namespaces: &[(String, String)],
    space_preserved: bool,
) -> bool {
    if !matches!(node.kind(), NodeKind::Text | NodeKind::CData) {
        return false;
    }
    if !node
        .node_text()
        .unwrap_or_default()
        .chars()
        .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return false;
    }
    // Text/CDATA nodes produced by the DOM reader always have a parent; the fallback keeps the
    // helper total for alternate `NavigatorExt` implementations that might expose orphan text nodes.
    let parent = node.parent().unwrap_or(node);
    if space_preserved {
        return false;
    }
    let best = |patterns: &[CompactString]| {
        patterns
            .iter()
            .filter(|p| strip_name_matches(parent, p, namespaces))
            .map(|p| name_test_priority(p))
            .fold(None, |acc: Option<f64>, pr| {
                Some(acc.map_or(pr, |a| a.max(pr)))
            })
    };
    match (best(strip), best(preserve)) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(s), Some(p)) => s > p,
    }
}

pub(super) fn default_number_match(node: NodeRef<'_, impl Navigator + ?Sized>) -> bool {
    node.kind() != NodeKind::DocumentType
}

/// Whether `candidate` belongs to the same default `xsl:number` counting class as `target`.
/// Both must have the same node type, with text and CDATA counted together.
/// Elements must also have the same expanded name.
pub(super) fn same_number_class(
    candidate: NodeRef<'_, impl Navigator + ?Sized>,
    target: NodeRef<'_, impl Navigator + ?Sized>,
) -> bool {
    number_class(candidate) == number_class(target)
}

/// The identity of a node's default `xsl:number` counting class, as an orderable key.
///
/// Two nodes belong to the same [`same_number_class`] class exactly when their keys are equal.
/// A counting pass can keep one running counter per class in a map and answer every target in one walk.
/// It does not need to walk again for each target with a pairwise predicate.
/// Deriving the predicate from this function keeps both forms of the relation consistent.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct NumberClass {
    /// The node kind, with `CData` folded into `Text`, as an orderable discriminant.
    kind: u8,
    /// The expanded name for elements and attributes.
    name: Option<(Option<Atom>, Atom)>,
    other_name: Option<String>,
}

pub(super) fn number_class(node: NodeRef<'_, impl Navigator + ?Sized>) -> NumberClass {
    let kind = match node.kind() {
        NodeKind::CData => NodeKind::Text,
        other => other,
    };
    let name =
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Valid navigators expose raw_expanded_name only for elements and attributes. Every other normalized kind already yields None, with PI targets and namespace names stored separately.")]
    if matches!(kind, NodeKind::Element | NodeKind::Attribute) {
        node.raw_expanded_name().map(|en| (en.namespace, en.local))
    } else {
        None
    };
    NumberClass {
        kind: kind as u8,
        name,
        other_name: match kind {
            NodeKind::ProcessingInstruction => node.pi_target().map(str::to_string),
            NodeKind::Namespace => node.namespace_node_name().map(str::to_string),
            _ =>
            // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Only the fallback other_name for kinds other than ProcessingInstruction/Namespace changes from None to Some(empty String). Every node of each affected kind receives that same constant; kind is the first derived Ord/Eq field, so equality and order among NumberClass keys are unchanged, including versus unaffected kinds. This private type is used only for equality and BTreeMap grouping/counts, never exposed or formatted in output; String::default() allocates no bytes.")]
            {
                None
            }
        },
    }
}

fn attr_any<'a>(
    node: crate::xslt::stylesheet_document::SheetRef<'a>,
    local: &str,
) -> Option<&'a str> {
    for attr in node
        .as_element()
        .into_iter()
        .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
    {
        if attr.local_name() == Some(local) {
            return attr.stylesheet_text();
        }
    }
    None
}

pub(super) fn attr_eq(
    node: crate::xslt::stylesheet_document::SheetRef<'_>,
    local: &str,
    value: &str,
) -> bool {
    attr_any(node, local) == Some(value)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use crate::stream::adapters::StringEventReader;
    use core::error::Error;

    #[test]
    fn dec10_default_numbering_excludes_real_doctype_nodes() {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(
                "<!DOCTYPE r SYSTEM 'urn:doctype'><r/>",
            ))
            .unwrap();
        let doctype = document
            .root()
            .as_node()
            .children()
            .find(|node| node.kind() == crate::NodeKind::DocumentType)
            .unwrap();
        assert!(!super::default_number_match(doctype));
        assert!(super::default_number_match(
            document.document_element().unwrap().as_node()
        ));
    }

    #[test]
    fn interrupted_campaign_variable_detection_ignores_both_quote_styles() {
        assert!(!super::expr_has_variable_ref(r#""$quoted""#));
        assert!(!super::expr_has_variable_ref("'$quoted'"));
        assert!(super::expr_has_variable_ref(r#""$quoted" + $actual"#));
    }

    #[test]
    fn interrupted_campaign_alternative_count_ignores_nested_and_empty_alternatives() {
        let pattern = "| a[@x='a|b'] | b[foo|bar] | c[(d|e)] ||";
        assert_eq!(super::count_pattern_alternatives(pattern), 3);
        assert_eq!(
            super::split_pattern_alternatives(pattern),
            ["a[@x='a|b']", "b[foo|bar]", "c[(d|e)]"]
        );
    }

    #[test]
    fn interrupted_campaign_expanded_names_allow_local_names_longer_than_the_namespace() {
        use crate::xslt::stylesheet_document::StylesheetDocument;

        let doc = StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='u'/>",
        ))
        .expect("fixture");
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().expect("root"));
        assert_eq!(
            super::expanded_name(root, "p:long_local_name"),
            "{u}long_local_name"
        );
    }

    #[test]
    fn interrupted_campaign_expanded_names_reserve_only_the_complete_name() {
        use crate::xslt::stylesheet_document::StylesheetDocument;
        let namespace = "urn:".to_string() + &"n".repeat(40);
        let local = "local".repeat(8);
        let doc = StylesheetDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            &format!("<r xmlns:p='{namespace}'/>"),
        ))
        .expect("fixture");
        let root = crate::dom::NodeRef::new(&doc, doc.document_element_handle().expect("root"));
        let expanded = super::expanded_name(root, &format!("p:{local}"));
        assert_eq!(expanded, format!("{{{namespace}}}{local}"));
        assert_eq!(expanded.capacity(), expanded.len());
    }

    use crate::dom::{LegacyNavigator, Navigator, NodeSource};
    use alloc::format;
    use alloc::string::ToString;

    #[test]
    fn default_priorities_distinguish_paths_attributes_and_incomplete_pi_tests() {
        for (pattern, expected) in [
            ("r/i", 0.5),
            ("/", 0.5),
            ("i[true()]", 0.5),
            ("@*", -0.5),
            ("@node()", -0.5),
            ("attribute::node()", -0.5),
            ("@p:*", -0.25),
            ("p:*", -0.25),
            ("@id", 0.0),
            ("processing-instruction(", 0.0),
            ("processing-instruction()", -0.5),
            ("processing-instruction('target')", 0.0),
        ] {
            assert_eq!(super::default_priority(pattern), expected, "{pattern}");
        }
    }

    #[test]
    fn split_top_level_preserves_arg_and_pattern_semantics() {
        use super::{split_args, split_pattern_alternatives};
        use alloc::string::{String, ToString};
        use alloc::{vec, vec::Vec};
        let empty = Vec::<String>::new();
        // split_args keeps empty parts (argument arity) but yields nothing for empty input.
        assert_eq!(split_args(""), empty);
        assert_eq!(split_args("   "), empty);
        assert_eq!(split_args("a"), vec!["a".to_string()]);
        assert_eq!(split_args("a, b"), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            split_args("a[b,c],d"),
            vec!["a[b".to_string(), "c]".to_string(), "d".to_string()]
        );
        assert_eq!(
            split_args("a,,b"),
            vec!["a".to_string(), String::new(), "b".to_string()]
        );
        assert_eq!(split_args("a,"), vec!["a".to_string(), String::new()]);
        // Commas inside quotes or parentheses are not top-level.
        assert_eq!(
            split_args("f(a, b), 'x,y'"),
            vec!["f(a, b)".to_string(), "'x,y'".to_string()]
        );
        // split_pattern_alternatives drops empty alternatives and ignores `|` in [] and ().
        assert_eq!(split_pattern_alternatives(""), empty);
        assert_eq!(
            split_pattern_alternatives("a | b"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            split_pattern_alternatives("|a||b|"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            split_pattern_alternatives("a[@x='1|2'] | b(c|d)"),
            vec!["a[@x='1|2']".to_string(), "b(c|d)".to_string()]
        );
        assert_eq!(
            split_pattern_alternatives("a[outer[inner|value]|tail] | b"),
            vec!["a[outer[inner|value]|tail]".to_string(), "b".to_string()]
        );
        assert_eq!(
            split_pattern_alternatives("a(outer(inner|value)|tail) | b"),
            vec!["a(outer(inner|value)|tail)".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn document_call_scanners_and_uri_resolution_handle_nested_edges() {
        use super::{
            document_call_arguments, normalize_uri_path, resolve_href, scan_document_literals,
        };
        use alloc::{
            string::{String, ToString},
            vec,
        };

        assert_eq!(
            document_call_arguments(
                "my-document('skip') + document ( concat('a,b', document('inner')), /base )"
            ),
            vec!["concat('a,b', document('inner'))".to_string()]
        );
        assert_eq!(
            document_call_arguments("document($uris[. = 'a,b'])"),
            vec!["$uris[. = 'a,b']".to_string()]
        );
        assert_eq!(
            document_call_arguments("document $not_a_call document('ok')"),
            vec!["'ok'".to_string()]
        );
        assert_eq!(document_call_arguments("document()"), Vec::<String>::new());

        assert_eq!(
            scan_document_literals(
                "undocument('skip') unparsed-document('skip') document x document ( \"a.xml\" ) document('a.xml') document('unterminated"
            ),
            vec!["a.xml".to_string()]
        );
        assert_eq!(normalize_uri_path("/a//b/./../c/"), "/a/c/");
        assert_eq!(normalize_uri_path("../a"), "../a");

        assert_eq!(resolve_href("", "rel.xml"), "rel.xml");
        assert_eq!(
            resolve_href("base/dir/main.xsl", "../other/./doc.xml"),
            "base/other/doc.xml"
        );
        assert_eq!(resolve_href("main.xsl", "doc.xml"), "doc.xml");
        assert_eq!(resolve_href("/base/main.xsl", "/abs.xml"), "/abs.xml");
        assert_eq!(resolve_href("base/main.xsl", r"\abs.xml"), r"base/\abs.xml");
        assert_eq!(
            resolve_href("base/main.xsl", "file:abs.xml"),
            "base/abs.xml"
        );
        assert_eq!(
            resolve_href("base/main.xsl", "http://example/doc.xml"),
            "http://example/doc.xml"
        );
        assert_eq!(resolve_href("base/dir/main.xsl", "urn:leaf"), "urn:leaf");
        assert_eq!(
            resolve_href("base/dir/main.xsl", "x+y-z.1:part"),
            "x+y-z.1:part"
        );
        assert_eq!(
            resolve_href("base/dir/main.xsl", "bad_scheme:part"),
            "base/dir/bad_scheme:part"
        );
        assert_eq!(resolve_href("a/b/c.xsl", "../"), "a/");
        assert_eq!(resolve_href("pkg/main.xsl", "./same.xsl"), "pkg/same.xsl");
        assert_eq!(
            resolve_href("pkg/main.xsl", "nested//same.xsl"),
            "pkg/nested//same.xsl"
        );

        assert_eq!(
            resolve_href("pkg/sub/main.xsl", "file:../imp.xsl"),
            "pkg/imp.xsl"
        );
        assert_eq!(resolve_href("pkg/main.xsl", "../../imp.xsl"), "../imp.xsl");
        assert_eq!(resolve_href("", "../../imp.xsl"), "../../imp.xsl");
        assert_eq!(
            resolve_href("pkg/sub/main.xsl", "file:/abs.xsl"),
            "file:/abs.xsl"
        );
    }

    #[test]
    fn document_scanners_respect_boundaries_quotes_and_literals() {
        use super::{document_call_arguments, scan_document_literals};
        use alloc::{string::ToString, vec};

        assert_eq!(document_call_arguments("document   ").len(), 0);
        assert_eq!(
            document_call_arguments("document('unterminated"),
            vec!["'unterminated".to_string()]
        );
        assert_eq!(
            document_call_arguments(r#"document("a)b", more)"#),
            vec![r#""a)b""#.to_string()]
        );

        assert_eq!(scan_document_literals("document").len(), 0);
        assert_eq!(scan_document_literals("document   ").len(), 0);
        assert_eq!(
            scan_document_literals("document   ('spaced.xsl')"),
            vec!["spaced.xsl".to_string()]
        );
        assert_eq!(
            scan_document_literals("document(   'after-open-paren-space.xsl')"),
            vec!["after-open-paren-space.xsl".to_string()]
        );
        assert_eq!(scan_document_literals("document(   ").len(), 0);
        assert_eq!(scan_document_literals("document($bad$)").len(), 0);
        assert_eq!(
            scan_document_literals(r#"document("quoted.xml") document('second.xml')"#),
            vec!["quoted.xml".to_string(), "second.xml".to_string()]
        );
        assert_eq!(
            scan_document_literals("document('é') document('after-multibyte.xml')"),
            vec!["é".to_string(), "after-multibyte.xml".to_string()]
        );
        assert_eq!(scan_document_literals("document('unterminated").len(), 0);
    }

    #[test]
    fn call_and_split_helpers_keep_quoted_and_bracketed_text_opaque() {
        use super::{parse_call_prefix, split_args, split_pattern_alternatives};
        use alloc::{boxed::Box, string::ToString, vec};

        let call = parse_call_prefix("fn(')')tail").unwrap();
        assert_eq!(&*call.args, [Box::<str>::from("')'")]);
        assert_eq!(&*call.suffix, "tail");

        assert_eq!(
            split_pattern_alternatives("a[b|c] | d[e|f]"),
            vec!["a[b|c]".to_string(), "d[e|f]".to_string()]
        );
        assert_eq!(
            split_args("a[b,c], d"),
            vec!["a[b".to_string(), "c]".to_string(), "d".to_string()]
        );
    }

    use super::{
        Ordering, SortKey, SortValue, compare_sort_keys, default_number_match, default_priority,
        name_test_priority, parse_call_prefix, same_number_class,
    };
    use crate::NodeKind;
    use crate::dom::Document;
    use crate::dom::NavigatorExt;
    use crate::xslt::stylesheet_document::StylesheetDocument;
    use alloc::vec::Vec;

    #[test]
    fn sort_keys_of_mismatched_types_compare_equal() {
        let key = |value| SortKey {
            value,
            descending: false,
            upper_first: false,
        };
        let a = [key(SortValue::Number(1.0))];
        let budget = crate::xpath::MaterializationBudget::default();
        let b = [key(SortValue::text("x".into(), &budget).unwrap())];
        assert_eq!(compare_sort_keys(&a, &b), Ordering::Equal);

        let text = |s: &str| SortKey {
            value: SortValue::text(s.into(), &budget).unwrap(),
            descending: false,
            upper_first: false,
        };
        assert_eq!(
            compare_sort_keys(&[text("a")], &[text("aa")]),
            Ordering::Less
        );
        assert_eq!(
            compare_sort_keys(&[text("abc")], &[text("ab")]),
            Ordering::Greater
        );
    }

    #[test]
    fn grouping_preserves_non_digits_and_groups_digit_runs() {
        assert_eq!(super::apply_grouping_to_digit_runs("abc", 0, ','), "abc");
        assert_eq!(
            super::apply_grouping_to_digit_runs("x1234y", 3, ','),
            "x1,234y"
        );
    }

    #[test]
    fn name_test_priority_covers_all_classes() {
        assert_eq!(name_test_priority("*"), -0.5);
        assert_eq!(name_test_priority("ns:*"), -0.25);
        assert_eq!(name_test_priority("local"), 0.0);
    }

    #[test]
    fn number_picture_and_qname_helpers_cover_error_and_quote_cases() {
        use super::{
            expanded_name, expr_has_variable_ref, is_valid_qname, pattern_has_current,
            validate_number_picture,
        };
        use crate::xslt::decimal_format::DecimalFormat;

        let df = DecimalFormat::default();
        validate_number_picture("'prefix'0;neg", &df).unwrap();
        assert!(validate_number_picture("0;0;0", &df).is_err());
        assert!(validate_number_picture("0x0", &df).is_err());
        assert!(validate_number_picture("0.##0", &df).is_err());
        assert!(validate_number_picture("0#", &df).is_err());
        validate_number_picture("';;x'0", &df).unwrap();
        validate_number_picture("'0'0", &df).unwrap();
        validate_number_picture("';0#'", &df).unwrap();
        assert!(validate_number_picture("0'x'0", &df).is_err());

        assert!(is_valid_qname("p:local"));
        assert!(!is_valid_qname(":local"));
        assert!(!is_valid_qname("p:bad:name"));

        let doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><p:c/></r>"#,
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap();
        assert_eq!(
            expanded_name(crate::dom::NodeRef::new(&doc, root), "p:local"),
            "{urn:p}local"
        );
        assert_eq!(
            expanded_name(crate::dom::NodeRef::new(&doc, root), "missing:local"),
            "missing:local"
        );
        assert_eq!(
            expanded_name(crate::dom::NodeRef::new(&doc, root), "local"),
            "local"
        );

        assert!(!expr_has_variable_ref("'$not'"));
        assert!(!expr_has_variable_ref("'x$not'"));
        assert!(expr_has_variable_ref("\"not\" $yes"));
        assert!(!pattern_has_current("'current('"));
        // A quoted literal containing ` current()` must stay suppressed: mutating the closing-quote
        // test (`c == q` -> `c != q`) would end the string after its first character, exposing the
        // inner `current()` and wrongly reporting a match.
        assert!(!pattern_has_current("' current()'"));
        assert!(!pattern_has_current("'xcurrent('"));
        assert!(pattern_has_current("a/current()"));
        assert!(!pattern_has_current("notcurrent()"));
        assert!(pattern_has_current("a[@x='y'][current()]"));
        assert!(pattern_has_current("a[current ()]"));
        for c in ['a', '9', '_', '-', '.', ':'] {
            assert!(super::is_xml_name_char(c));
        }
    }

    #[test]
    fn default_priority_distinguishes_bare_and_targeted_pi() {
        // Bare processing-instruction() is a generic node test (-0.5); a targeted
        // processing-instruction('literal') matches like a QName (0.0). XSLT 1.0 §5.5.
        assert_eq!(default_priority("processing-instruction()"), -0.5);
        assert_eq!(default_priority("processing-instruction( )"), -0.5);
        assert_eq!(
            default_priority("processing-instruction('xml-stylesheet')"),
            0.0
        );
        assert_eq!(default_priority("comment()"), -0.5);
        assert_eq!(default_priority("node()"), -0.5);
        // Priority is independent of axis abbreviation (XSLT 1.0 §5.5).
        assert_eq!(default_priority("attribute::node()"), -0.5);
        assert_eq!(default_priority("child::node()"), -0.5);
        assert_eq!(default_priority("attribute::*"), -0.5);
        assert_eq!(default_priority("child::*"), -0.5);
        assert_eq!(default_priority("attribute::x2"), 0.0);
        assert_eq!(default_priority("@x2"), 0.0);
        assert_eq!(default_priority("attribute::ns:*"), -0.25);
    }

    #[test]
    fn parse_call_prefix_rejects_non_calls_and_unterminated() {
        assert!(parse_call_prefix("foo bar").is_none());
        assert!(parse_call_prefix("f(unterminated").is_none());
        assert!(parse_call_prefix("1bad()").is_none());
        assert!(parse_call_prefix("").is_none());
        let call = parse_call_prefix("fn(a, b)tail").unwrap();
        assert_eq!(call.name, "fn");
        assert_eq!(&*call.suffix, "tail");
    }

    #[test]
    fn number_class_helpers_over_a_document() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r><a/><a/><b/>tx<x/><![CDATA[cd]]><!--c--></r>",
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        // The default count matches the context node for every XPath node kind.
        let elems: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        assert!(default_number_match(crate::dom::NodeRef::new(
            &doc, elems[0]
        )));
        assert!(default_number_match(crate::dom::NodeRef::new(&doc, root)));
        let cdata = doc
            .cursor_children(root)
            .find(|&n| doc.kind(n) == NodeKind::CData)
            .unwrap();
        let text = doc
            .cursor_children(root)
            .find(|&n| doc.kind(n) == NodeKind::Text)
            .unwrap();
        assert!(default_number_match(crate::dom::NodeRef::new(&doc, cdata)));
        assert!(default_number_match(crate::dom::NodeRef::new(&doc, text)));
        let comment = doc
            .cursor_children(root)
            .find(|&n| doc.kind(n) == NodeKind::Comment)
            .unwrap();
        assert!(default_number_match(crate::dom::NodeRef::new(
            &doc, comment
        )));
        // Two same-named elements share a class; a differently-named one does not.
        assert!(same_number_class(
            crate::dom::NodeRef::new(&doc, elems[1]),
            crate::dom::NodeRef::new(&doc, elems[0])
        ));
        assert!(!same_number_class(
            crate::dom::NodeRef::new(&doc, elems[2]),
            crate::dom::NodeRef::new(&doc, elems[0])
        ));
        // CDATA and text share a class (both normalize to text).
        assert!(same_number_class(
            crate::dom::NodeRef::new(&doc, cdata),
            crate::dom::NodeRef::new(&doc, text)
        ));
        assert!(!super::source_text_stripped(
            crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
            &["*".into()],
            &[],
            &[],
            false
        ));
    }

    #[test]
    fn namespace_number_classes_use_prefixes_not_bound_uris_or_owners() {
        let document = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:outer' xmlns:q='urn:outer'><child xmlns:p='urn:inner'/></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node().handle();
        let child = document
            .child_elements(root)
            .next()
            .unwrap()
            .as_node()
            .handle();
        let view = document.namespace_axis_view().unwrap();
        let namespace = |owner, prefix| {
            view.storage_namespace_axis_nodes(view.storage_resolve(owner).unwrap())
                .unwrap()
                .map(|position| crate::dom::NodeRef::from_position(&view, position))
                .find(|node| node.namespace_node_name() == Some(prefix))
                .unwrap()
        };
        let outer = namespace(root, "p");
        let inner = namespace(child, "p");
        let different_prefix = namespace(root, "q");
        assert_ne!(outer.string_value(), inner.string_value());
        assert_eq!(outer.string_value(), different_prefix.string_value());
        assert!(same_number_class(outer, inner));
        assert!(!same_number_class(outer, different_prefix));
        assert!(!same_number_class(outer, view.resolve(root).unwrap()));
    }

    #[test]
    fn whitespace_stripping_honors_namespace_patterns_and_xml_space() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><p:a> </p:a><b space="preserve"> </b><c> </c><d>some text</d></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let elems: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        assert!(super::strip_name_matches(
            crate::dom::NodeRef::new(&doc, elems[0]),
            "p:*",
            &[("p".into(), "urn:p".into())]
        ));
        assert!(super::strip_name_matches(
            crate::dom::NodeRef::new(&doc, elems[0]),
            "p:a",
            &[("p".into(), "urn:p".into())]
        ));
        assert!(!super::strip_name_matches(
            crate::dom::NodeRef::new(&doc, elems[0]),
            "p:b",
            &[("p".into(), "urn:p".into())]
        ));
        assert!(!super::strip_name_matches(
            crate::dom::NodeRef::new(&doc, elems[0]),
            "p:a",
            &[("p".into(), "urn:other".into())]
        ));
        assert!(!super::strip_name_matches(
            crate::dom::NodeRef::new(&doc, elems[0]),
            "q:*",
            &[("p".into(), "urn:p".into())]
        ));
        let text_b = doc.cursor_children(elems[1]).next().unwrap();
        assert!(!super::xml_space_scope(
            crate::dom::NodeRef::new(&doc, elems[1]),
            false
        ));
        assert!(super::source_text_stripped(
            crate::dom::NodeRef::new(&doc, text_b),
            &["*".into()],
            &[],
            &[],
            false
        ));
        let text_c = doc.cursor_children(elems[2]).next().unwrap();
        assert!(!super::source_text_stripped(
            crate::dom::NodeRef::new(&doc, text_c),
            &["*".into()],
            &["*".into()],
            &[],
            false
        ));
        let text_d = doc.cursor_children(elems[3]).next().unwrap();
        assert!(!super::source_text_stripped(
            crate::dom::NodeRef::new(&doc, text_d),
            &["*".into()],
            &[],
            &[],
            false
        ));

        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xml:space="preserve"><a> </a></r>"#,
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
        let text = doc.cursor_children(a).next().unwrap();
        assert!(!super::source_text_stripped(
            crate::dom::NodeRef::new(&doc, text),
            &["*".into()],
            &[],
            &[],
            true
        ));
    }

    #[test]
    fn precedence_metadata_is_separate_from_source_attributes() {
        let mut doc = StylesheetDocument::parse(StringEventReader::from_str(
            "<template import-precedence='forged'/>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap();
        doc.set_precedence(root, 3);
        assert_eq!(
            super::internal_attribute(crate::dom::NodeRef::new(&doc, root), super::PREC_ATTR),
            Some("3")
        );
        assert_eq!(doc.attribute(root, "import-precedence"), Some("forged"));
    }

    #[test]
    fn compilation_rejects_a_document_without_a_stylesheet_root() {
        crate::xslt::Stylesheet::compile(Document::new().unwrap()).unwrap_err();
    }

    #[test]
    fn mutation_regression_sort_key_and_value_helpers_are_observable() {
        use super::{SortKey, SortValue, attr_eq, compare_sort_keys, key_values};
        use crate::xpath::Value;

        let number = |n| SortKey {
            value: SortValue::Number(n),
            descending: false,
            upper_first: false,
        };
        assert_eq!(
            compare_sort_keys(&[number(1.0), number(1.0)], &[number(1.0), number(2.0)]),
            Ordering::Less
        );

        let doc =
            StylesheetDocument::parse(StringEventReader::from_str("<r><a>one</a><a>two</a></r>"))
                .unwrap();
        let root = doc.document_element_handle().unwrap();
        let nodes: Vec<_> = doc
            .node(root)
            .expect("source node")
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(
            key_values(Value::Nodes(nodes), &doc),
            ["one".to_string(), "two".to_string()]
        );
        assert_eq!(key_values(Value::Num(12.0), &doc), ["12".to_string()]);
        assert!(!attr_eq(
            crate::dom::NodeRef::new(&doc, root),
            "missing",
            ""
        ));
    }

    #[test]
    fn stopped_campaign_sort_nan_ties_and_scanner_quotes_are_observable() {
        let number = |n| SortKey {
            value: SortValue::Number(n),
            descending: false,
            upper_first: false,
        };
        assert_eq!(
            compare_sort_keys(&[number(f64::NAN)], &[number(f64::NAN)]),
            Ordering::Equal
        );
        assert_eq!(
            compare_sort_keys(
                &[number(f64::NAN), number(1.0)],
                &[number(f64::NAN), number(2.0)],
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_sort_keys(
                &[number(f64::NAN), number(2.0)],
                &[number(f64::NAN), number(1.0)],
            ),
            Ordering::Greater
        );
        assert_eq!(
            compare_sort_keys(&[number(f64::NAN)], &[number(1.0)]),
            Ordering::Less
        );
        assert_eq!(
            compare_sort_keys(
                &[number(f64::NAN), number(2.0)],
                &[number(1.0), number(1.0)],
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_sort_keys(&[number(1.0)], &[number(f64::NAN)]),
            Ordering::Greater
        );
        for (pattern, expected) in [
            (r#"a["current()"]"#, false),
            ("a['current()']", false),
            ("a[current]", false),
            ("a[current-name]", false),
            ("a[current ()]", true),
        ] {
            assert_eq!(super::pattern_has_current(pattern), expected, "{pattern}");
        }
    }

    #[test]
    fn mutation_regression_specific_preserve_pattern_beats_wildcard_strip() {
        use super::source_text_stripped;

        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><p:a> </p:a></r>"#,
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
        let text = doc.cursor_children(a).next().unwrap();
        assert!(source_text_stripped(
            crate::dom::NodeRef::new(&doc, text),
            &["*".into(), "p:a".into()],
            &["p:*".into()],
            &[("p".into(), "urn:p".into())],
            false
        ));
    }

    #[test]
    fn preprocessing_errors_report_the_exact_failed_rule() {
        use crate::xslt::test_support::compile;

        let xsl = super::XSL_NS;
        let cases = [
            (
                format!(r#"<xsl:stylesheet xmlns:xsl="{xsl}"/>"#),
                "xsl:stylesheet is missing the required version attribute",
            ),
            (
                format!(r#"<xsl:stylesheet version="bad" xmlns:xsl="{xsl}"/>"#),
                "xsl:stylesheet version must be a number",
            ),
            (
                "<not-a-stylesheet/>".to_string(),
                "root is not xsl:stylesheet",
            ),
            (
                format!(
                    r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:include href=""/></xsl:stylesheet>"#
                ),
                "xsl:import/include requires a non-empty href",
            ),
            (
                format!(
                    r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"/><xsl:import href="late.xsl"/></xsl:stylesheet>"#
                ),
                "xsl:import must precede all other top-level elements",
            ),
        ];
        for (xml, expected) in cases {
            let error = compile(&xml).unwrap_err().to_string();
            assert!(error.contains(expected), "{error:?}");
        }

        let missing = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:include href="missing.xsl"/></xsl:stylesheet>"#
        );
        let step = crate::xslt::Stylesheet::compile(
            Document::parse(StringEventReader::from_str(&missing)).unwrap(),
        )
        .unwrap();
        let crate::CompilationStep::Document(request) = step else {
            panic!("missing include must suspend compilation");
        };
        assert_eq!(request.location(), "missing.xsl");
        let error = request.unavailable().unwrap_err();
        let cause = Error::source(&error).unwrap().to_string();
        assert!(
            cause.contains("xsl:import/include target could not be retrieved"),
            "{cause:?}"
        );
    }

    #[test]
    fn space_name_test_rejects_non_element_nodes() {
        let doc = Document::parse(StringEventReader::from_str("<r><!--c-->text</r>")).unwrap();
        let root = doc.root().as_node();
        let elem = doc.document_element().unwrap().as_node();
        let comment = elem.first_child().unwrap();
        let text = comment.next_sibling().unwrap();
        assert!(!super::SpaceNameTest::Any.matches(root));
        assert!(!super::SpaceNameTest::Any.matches(comment));
        assert!(!super::SpaceNameTest::Any.matches(text));
        assert!(super::SpaceNameTest::Any.matches(elem));
    }

    #[test]
    fn sort_work_counts_output_cdata_and_availability_helpers_are_exact() {
        use super::{
            OutputSettings, SortKey, SortValue, compare_sort_keys_counted,
            compare_text_sort_counted, element_available, function_available, parse_output,
            system_property,
        };
        use crate::xpath::{MaterializationBudget, Value};
        use alloc::string::String;

        let budget = MaterializationBudget::default();
        let num = SortKey {
            value: SortValue::Number(1.0),
            descending: false,
            upper_first: false,
        };
        let txt = SortKey {
            value: SortValue::text("x".into(), &budget).unwrap(),
            descending: false,
            upper_first: false,
        };
        assert_eq!(
            compare_sort_keys_counted(&[num], &[txt]),
            (Ordering::Equal, 1)
        );
        // Kelvin sign (3 UTF-8 bytes) vs ASCII 'K' (1 byte), same folded "k":
        // cmp_str_counted("k", "k") = 2, plus a.len().min(b.len()) = 1 => 3.
        assert_eq!(
            compare_text_sort_counted(("\u{212A}", Some("k")), ("K", Some("k")), false, false),
            (Ordering::Equal, 3)
        );

        let doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns="urn:default"><xsl:output cdata-section-elements="item"/><xsl:output xmlns="" cdata-section-elements="item"/></xsl:stylesheet>"#,
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap();
        let outputs: Vec<_> = doc.node(root).unwrap().child_elements().collect();
        let mut with_default = OutputSettings::default();
        parse_output(outputs[0].as_node(), &mut with_default);
        assert!(
            with_default
                .cdata_section_elements
                .contains("{urn:default}item")
        );
        assert_eq!(with_default.cdata_section_elements.len(), 1);
        let mut with_undeclared = OutputSettings::default();
        parse_output(outputs[1].as_node(), &mut with_undeclared);
        assert!(with_undeclared.cdata_section_elements.contains("item"));
        assert_eq!(with_undeclared.cdata_section_elements.len(), 1);

        assert_eq!(system_property(None, "version"), Value::Str(String::new()));
        assert!(function_available(Some(super::XSL_NS), "count"));
        assert!(!function_available(Some("urn:other"), "count"));
        assert!(!element_available(None, "value-of"));
        assert!(!element_available(Some("urn:other"), "value-of"));
    }

    #[test]
    fn space_rules_parsing_matching_and_precedence_are_exact() {
        use super::{SpaceNameTest, SpaceRule, parse_space_rules, source_text_stripped_rules};

        let sheet_doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<xsl:strip-space xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p" elements="missing:a p:* p:b"/>"#,
        ))
        .unwrap();
        let rule_node = sheet_doc
            .node(sheet_doc.document_element_handle().unwrap())
            .unwrap();
        let mut parsed = Vec::new();
        parse_space_rules(rule_node, 7, &mut parsed);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].import_precedence, 7);
        assert_eq!(parsed[1].import_precedence, 7);

        let src = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p"><p:b> </p:b><p:b> a </p:b></r>"#,
        ))
        .unwrap();
        let root = src.document_element().unwrap().as_node();
        let mut children = root.child_elements();
        let ws_elem = children.next().unwrap().as_node();
        let non_ws_elem = children.next().unwrap().as_node();
        let ws_text = ws_elem.first_child().unwrap();
        let non_ws_text = non_ws_elem.first_child().unwrap();

        assert!(parsed[0].test.matches(ws_elem));
        assert!(parsed[1].test.matches(ws_elem));
        assert!(!SpaceNameTest::Namespace("urn:other".into()).matches(ws_elem));
        assert!(
            !SpaceNameTest::Name {
                namespace: Some("urn:other".into()),
                local: "b".into(),
            }
            .matches(ws_elem)
        );
        assert!(
            !SpaceNameTest::Name {
                namespace: Some("urn:p".into()),
                local: "other".into(),
            }
            .matches(ws_elem)
        );

        let rule = |test, import_precedence| SpaceRule {
            test,
            import_precedence,
        };
        let any = SpaceNameTest::Any;
        let ns = SpaceNameTest::Namespace("urn:p".into());
        let exact = SpaceNameTest::Name {
            namespace: Some("urn:p".into()),
            local: "b".into(),
        };

        assert!(!source_text_stripped_rules(
            non_ws_text,
            &[rule(any.clone(), 1)],
            &[],
            false
        ));
        assert!(!source_text_stripped_rules(
            ws_text,
            &[rule(any.clone(), 1)],
            &[rule(any.clone(), 1)],
            false
        ));
        assert!(source_text_stripped_rules(
            ws_text,
            &[rule(ns.clone(), 1)],
            &[rule(any.clone(), 1)],
            false
        ));
        assert!(source_text_stripped_rules(
            ws_text,
            &[rule(exact.clone(), 1)],
            &[rule(ns.clone(), 1)],
            false
        ));
        assert!(source_text_stripped_rules(
            ws_text,
            &[rule(any, 1), rule(exact, 1)],
            &[rule(ns, 1)],
            false
        ));
    }
}
#[cfg(all(test, feature = "std"))]
pub(super) mod campaign_probe {
    use alloc::vec::Vec;

    pub(in crate::xslt) fn record(label: &'static str, value: usize) {
        crate::xpath::Context::record_campaign_work(label, value);
    }

    pub(in crate::xslt) fn measure<T>(
        label: &'static str,
        operation: impl FnOnce() -> T,
    ) -> (T, Vec<usize>) {
        crate::xpath::Context::measure_campaign_work(label, operation)
    }
}
