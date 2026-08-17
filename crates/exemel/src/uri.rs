//! Resolve URI references and `xml:base` chains.
//!
//! [`resolve`] applies RFC 3986 to a reference and base URI. [`combine_bases`]
//! joins a sequence of `xml:base` values, including relative ancestors.
//! This module is available to standalone benchmarks through `internal-bench`;
//! applications usually access URI resolution through XML Catalogs or canonicalization.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use memchr::{memchr, memchr3};
#[cfg(feature = "std")]
use std::path;
#[cfg(feature = "std")]
use std::path::Path;

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Whether an identifier contains characters that can split or disguise a caller's log line or
/// display: controls (Cc), format characters such as bidi overrides (Cf), and the line and
/// paragraph separators (Zl, Zp).
pub(crate) fn has_control_characters(reference: &str) -> bool {
    reference
        .chars()
        .any(|c| c.is_control() || is_format_or_separator(c))
}

/// Unicode 16 general categories Cf, Zl, and Zp.
fn is_format_or_separator(c: char) -> bool {
    const RANGES: &[(char, char)] = &[
        ('\u{00AD}', '\u{00AD}'),
        ('\u{0600}', '\u{0605}'),
        ('\u{061C}', '\u{061C}'),
        ('\u{06DD}', '\u{06DD}'),
        ('\u{070F}', '\u{070F}'),
        ('\u{0890}', '\u{0891}'),
        ('\u{08E2}', '\u{08E2}'),
        ('\u{180E}', '\u{180E}'),
        ('\u{200B}', '\u{200F}'),
        ('\u{2028}', '\u{202E}'),
        ('\u{2060}', '\u{2064}'),
        ('\u{2066}', '\u{206F}'),
        ('\u{FEFF}', '\u{FEFF}'),
        ('\u{FFF9}', '\u{FFFB}'),
        ('\u{110BD}', '\u{110BD}'),
        ('\u{110CD}', '\u{110CD}'),
        ('\u{13430}', '\u{1343F}'),
        ('\u{1BCA0}', '\u{1BCA3}'),
        ('\u{1D173}', '\u{1D17A}'),
        ('\u{E0001}', '\u{E0001}'),
        ('\u{E0020}', '\u{E007F}'),
    ];
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The lower-bound test is redundant with RANGES membership: every range starts at U+00AD or later; weakening the preliminary bound admits no additional range members. Campaign: b6c0efd0024c.")]
    c >=
    // #[gamma::skip(literal.char_to_distinct, literal.char_to_nul, tag = "equivalent", reason = "The lower-bound test is redundant with RANGES membership: every range starts at U+00AD or later; weakening the preliminary bound admits no additional range members. Campaign: 7c2543a01bb2 1e1c8939f4d5.")]
    '\u{00AD}'
        && RANGES.iter().any(|&(low, high)| (low..=high).contains(&c))
}

/// Reject a document request whose location or base URI contains the characters that
/// [`has_control_characters`] reports, before a caller resolver sees it.
#[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
pub(crate) fn check_request_location(location: &str, base_uri: Option<&str>) -> crate::Result<()> {
    if has_control_characters(location) || base_uri.is_some_and(has_control_characters) {
        return Err(crate::Error::well_formedness(crate::Position::START)
            .with_context("document request location contains control characters"));
    }
    Ok(())
}

#[cfg(feature = "std")]
pub(crate) fn file_uri(path: &Path) -> crate::Result<String> {
    let path =
        path::absolute(path).map_err(|error| crate::Error::io(crate::Position::START, &error))?;
    let bytes = path.as_os_str().as_encoded_bytes();
    let mut uri = String::from("file://");
    #[cfg(windows)]
    let bytes = bytes.strip_prefix(br"\\?\").unwrap_or(bytes);
    #[cfg(windows)]
    let bytes = if let Some(unc) = bytes
        .strip_prefix(br"UNC\")
        .or_else(|| bytes.strip_prefix(br"\\"))
        .or_else(|| bytes.strip_prefix(b"//"))
    {
        unc
    } else {
        uri.push('/');
        bytes
    };
    for &byte in bytes {
        #[cfg(windows)]
        let byte = if byte == b'\\' { b'/' } else { byte };
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[usize::from(byte >> 4)]));
            uri.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    Ok(uri)
}

struct Parts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

#[cfg(test)]
mod interrupted_campaign_tests {
    #[test]
    fn dec10_relative_resolution_keeps_trailing_dot_directories_and_empty_components() {
        for (base, reference, expected) in [
            ("a/b", "c/.", "a/c/"),
            ("a/b", "c/..", "a/"),
            ("a/b", "./c", "a/c"),
            ("a/b", "../c", "c"),
            ("b", "..", "../"),
            ("x/a", "../../c", "../c"),
            ("/a", "../../c", "/c"),
            ("/a/b", "../c", "/c"),
            ("a/b", "//host/c", "//host/c"),
            ("//host/a/b", "c", "//host/a/c"),
            ("//host", "child", "//host/child"),
            ("a/b", "xyzzy", "a/xyzzy"),
            ("a/b", "c?", "a/c?"),
            ("a/b", "c#", "a/c#"),
            ("a/b", "c?#", "a/c?#"),
        ] {
            assert_eq!(super::resolve_reference(base, reference), expected);
        }
        for (authority, query, fragment, expected) in [
            (Some(""), None, None, "//"),
            (None, Some(""), None, "?"),
            (None, None, Some(""), "#"),
            (None, Some("query"), None, "?query"),
            (None, None, Some("fragment"), "#fragment"),
        ] {
            assert_eq!(
                super::recompose(None, authority, "", query, fragment),
                expected
            );
        }
    }

    #[test]
    fn relative_references_preserve_network_authorities_and_absolute_paths() {
        for (base, reference, expected) in [
            ("//host/a/b", "c", "//host/a/c"),
            ("a/b", "//other/c", "//other/c"),
            ("/a/b", "../c", "/c"),
            ("a/b", "/absolute/c", "/absolute/c"),
            ("a/b", "../c", "c"),
        ] {
            assert_eq!(super::resolve_reference(base, reference), expected);
        }
        let parts = super::parse("//ho\0st/path?query#fragment");
        assert_eq!(parts.authority, Some("ho\0st"));
        assert_eq!(parts.path, "/path");
        assert_eq!(parts.query, Some("query"));
        assert_eq!(parts.fragment, Some("fragment"));
    }

    #[test]
    fn malformed_percent_digits_remain_literal_and_long_query_fragments_recompose() {
        for uri in ["http://host/%g0", "http://host/%0g", "http://host/%Gf"] {
            assert_eq!(super::normalize_location(uri), uri);
        }
        assert_eq!(
            super::resolve("a:", "?a-very-long-query#an-even-longer-fragment"),
            "a:?a-very-long-query#an-even-longer-fragment"
        );
    }

    #[cfg(any(feature = "xsd", feature = "schematron", feature = "xslt"))]
    #[test]
    fn invalid_base_is_rejected_even_when_request_location_is_clean() {
        for base in ["http://host/\n", "base\u{202e}", "base\u{200b}"] {
            let error = super::check_request_location("clean.xml", Some(base))
                .expect_err("the base URI is also untrusted input");
            assert_eq!(
                error.context(),
                Some("document request location contains control characters")
            );
        }
        super::check_request_location("clean.xml", Some("http://host/base/"))
            .expect("an ordinary relative location is valid");
    }
}

fn parse(uri: &str) -> Parts<'_> {
    let (rest, fragment) = split_once(uri, b'#');
    let (rest, query) = split_once(rest, b'?');
    // Scheme: only when the segment before the first ':' precedes any '/', '?' or '#'.
    let (scheme, after_scheme) = match memchr(b':', rest.as_bytes()) {
        Some(i)
            if rest[..i]
                .chars()
                .enumerate()
                .all(|(n, c)| is_scheme_char(c, n))
                && i > 0 =>
        {
            (Some(&rest[..i]), &rest[i + 1..])
        }
        _ => (None, rest),
    };
    let (authority, path) = if let Some(after) = after_scheme.strip_prefix("//") {
        let end = memchr3(b'/', b'?', b'#', after.as_bytes()).unwrap_or(after.len());
        (Some(&after[..end]), &after[end..])
    } else {
        (None, after_scheme)
    };
    Parts {
        scheme,
        authority,
        path,
        query,
        fragment,
    }
}

fn is_scheme_char(c: char, index: usize) -> bool {
    if index == 0 {
        c.is_ascii_alphabetic()
    } else {
        c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
    }
}

/// Split `s` at the first occurrence of the ASCII byte `sep`.
fn split_once(s: &str, sep: u8) -> (&str, Option<&str>) {
    match memchr(sep, s.as_bytes()) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

/// RFC 3986 §5.2.4 — remove `.` and `..` complete path segments.
#[cfg(test)]
fn remove_dot_segments(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    remove_dot_segments_into(&mut out, path);
    out
}

/// Append `path` to `out` with its dot segments removed. A `..` never removes text that `out`
/// held before the call.
fn remove_dot_segments_into(out: &mut String, path: &str) {
    let floor = out.len();
    let mut input = path;
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix(
            // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "An empty removable prefix matches without consuming any URI input.")]
            "../",
        ) {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The matched parent prefix must be consumed before the dot-segment loop repeats.")]
            input = rest;
        } else if let Some(rest) = input.strip_prefix(
            // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "An empty removable prefix matches without consuming any URI input.")]
            "./",
        ) {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The matched current-directory prefix must be consumed before the dot-segment loop repeats.")]
            input = rest;
        } else if input.starts_with("/./") {
            // Replace the "/./" prefix with "/": dropping "/." leaves the trailing "/…".
            // #[gamma::skip(stmt.delete_assign, literal.int_to_zero, tag = "timeout", reason = "The matched dot prefix must shorten the remaining URI before the loop repeats.")]
            input = &input[2..];
        } else if
        // #[gamma::skip(cond.always_true, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Misclassifying the terminal dot segment can repeatedly replace slash input with itself.")]
        input == "/." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The terminal dot segment must become its remaining slash so the next iteration consumes it.")]
            input = "/";
        } else if input.starts_with("/../") {
            // #[gamma::skip(stmt.delete_assign, literal.int_to_zero, tag = "timeout", reason = "The matched parent segment must shorten the remaining URI before the loop repeats.")]
            input = &input[3..];
            pop_segment(out, floor);
        } else if
        // #[gamma::skip(cond.always_true, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Misclassifying the terminal parent segment can repeatedly replace slash input with itself.")]
        input == "/.." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The terminal parent segment must become its remaining slash so the next iteration consumes it.")]
            input = "/";
            pop_segment(out, floor);
        } else if input == "." || input == ".." {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The terminal relative dot segment must be consumed before the loop repeats.")]
            input = "";
        } else {
            // Move the first path segment (the leading "/", if any, plus everything up to but not
            // including the next "/") from input to output.
            let start = usize::from(
                // #[gamma::skip(string.starts_with_to_ends_with, literal.char_to_distinct, literal.char_to_nul, tag = "timeout", reason = "Missing the leading slash makes the next separator appear at offset zero, so no input is consumed.")]
                input.starts_with('/'),
            );
            let end = memchr(b'/', &input.as_bytes()[start..]).map_or(
                // #[gamma::skip(expr.decrement, tag = "timeout", reason = "A shortened terminal-segment end can reach zero and leave the final URI byte unconsumed.")]
                input.len(),
                |i|
                // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Multiplying a zero-based separator offset can produce a zero-length segment and stop URI progress.")]
                start + i,
            );
            out.push_str(&input[..end]);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Not consuming the emitted path segment repeatedly appends the same bytes to the output.")]
            input = &input[end..];
        }
    }
}

/// Remove the last path segment that `out` gained after byte `floor`.
fn pop_segment(out: &mut String, floor: usize) {
    let cut = out[floor..].rfind('/').unwrap_or(0);
    out.truncate(floor + cut);
}

/// Normalize a *relative* path (no leading `/`), collapsing `.` and interior `..` but **preserving**
/// leading `..` segments that cannot be popped. RFC 3986 §5.2.4 discards leading `..` (meaningless for
/// an absolute target), but joining relative `xml:base` references must keep them (matching
/// `xmlBuildURI`), e.g. `../bar/` + `foo` → `../bar/foo`, not `bar/foo`.
fn remove_dot_segments_relative(path: &str) -> String {
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split_terminator('/') {
        match seg {
            "." => {}
            ".." => match stack.last() {
                Some(&last) if last != ".." => {
                    stack.pop();
                }
                _ => stack.push(".."),
            },
            s => stack.push(s),
        }
    }
    let mut out = stack.join("/");
    if trailing && !out.is_empty() {
        out.push('/');
    }
    out
}

/// RFC 3986 §5.3 — merge a relative-reference path onto a base path.
fn merge(base_authority: Option<&str>, base_path: &str, ref_path: &str) -> String {
    let directory = if base_authority.is_some() && base_path.is_empty() {
        "/"
    } else {
        &base_path[..base_path.rfind('/').map_or(0, |i| i + 1)]
    };
    let mut merged = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 168b877ef0f6.")]
        directory.len() + ref_path.len(),
    );
    merged.push_str(directory);
    merged.push_str(ref_path);
    merged
}

fn recompose(
    scheme: Option<&str>,
    authority: Option<&str>,
    path: &str,
    query: Option<&str>,
    fragment: Option<&str>,
) -> String {
    let mut out = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "outofmem", reason = "Replacing a sum of unbounded URI component lengths with their product makes this reservation quadratic without changing URI bytes.")]
        scheme.map_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 0add7324a3a5.")]
            0,
            |s|
        // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 1035ef248b82.")]
        s.len() +
        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 7ecb105c343f 7211a95e9342.")]
        1,
        ) + authority.map_or(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The mutated expression only chooses initial String capacity. Every component is appended independently; String grows as needed, and these arithmetic changes remain nonnegative for admitted components. Campaign: 32eee5eefe2c.")]
            0,
            |a| {
                a.len() +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:ab61b5dbf039 Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:75ca9e16f02c Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:2892e733ea45 Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            2
            },
        ) + path.len()
            + query.map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:31cacf623d29 Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
                0,
                |q| {
                    q.len() +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:f123e657dc5a Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:8e4c2b30dc0a Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            1
                },
            )
            + fragment.map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:436673954e2a Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
                0,
                |f| {
                    f.len() +
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:c64a4b03c442 Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:16c71b6af128 Only a nonnegative initial URI output capacity changes by at most one or two bytes. All components and separators are appended independently and String grows as needed.")]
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

/// Resolve `reference` against `base` per RFC 3986 §5.2.2 (non-strict is not needed here).
///
/// ```
/// # #[cfg(feature = "internal-bench")]
/// # {
/// use exemel::uri::resolve;
/// assert_eq!(resolve("https://example.org/a/b.xml", "../c.xml"), "https://example.org/c.xml");
/// # }
/// ```
#[must_use]
#[cfg_attr(
    not(feature = "internal-bench"),
    expect(unreachable_pub, reason = "public for standalone benchmarks only")
)]
pub fn resolve(base: &str, reference: &str) -> String {
    let b = parse(base);
    let r = parse(reference);
    let (scheme, authority, query) = if r.scheme.is_some() {
        (r.scheme, r.authority, r.query)
    } else if r.authority.is_some() {
        (b.scheme, r.authority, r.query)
    } else if r.path.is_empty() {
        (b.scheme, b.authority, r.query.or(b.query))
    } else {
        (b.scheme, b.authority, r.query)
    };
    // Each component comes from one input with its delimiter; only `merge` can add a `/`.
    let mut out = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "outofmem", reason = "Multiplying the two input lengths makes URI reservation quadratic; the outer multiply-by-one variant is harmless unavoidable collateral in the same capacity expression.")]
        // #[gamma::skip(literal.int_increment, literal.int_decrement, tag = "equivalent", reason = "Adding or omitting one initial capacity byte does not alter URI components or logical charges; String grows as needed.")]
        base.len() + reference.len() + 1,
    );
    if let Some(s) = scheme {
        out.push_str(s);
        out.push(':');
    }
    if let Some(a) = authority {
        out.push_str("//");
        out.push_str(a);
    }
    if r.scheme.is_some() || r.authority.is_some() || r.path.starts_with('/') {
        remove_dot_segments_into(&mut out, r.path);
    } else if r.path.is_empty() {
        out.push_str(b.path);
    } else {
        remove_dot_segments_into(&mut out, &merge(b.authority, b.path, r.path));
    }
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    if let Some(f) = r.fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// Resolve against a source URI that may itself still be relative.
pub(crate) fn resolve_reference(base: &str, reference: &str) -> String {
    let b = parse(base);
    let r = parse(reference);
    if b.scheme.is_none()
        && r.scheme.is_none()
        && b.authority.is_none()
        && !b.path.starts_with('/')
        && !r.path.starts_with('/')
        && !r.path.is_empty()
    {
        let mut merged = merge(None, b.path, r.path);
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:8699c02d434d Relative dot-segment removal already preserves trailing /. and /.. directory separators. These predicates only redundantly insert a slash for those suffixes; the necessary exact-dot/exact-parent case remains. Admitted relative merged paths cannot start with slash.")]
        (
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Dec10:82f92ccc4eae Relative dot-segment removal already preserves trailing /. and /.. directory separators. These predicates only redundantly insert a slash for those suffixes; the necessary exact-dot/exact-parent case remains. Admitted relative merged paths cannot start with slash.")]
            // #[gamma::skip(logical.or_to_and, tag = "equivalent", reason = "Dec10:427fcf488e7a Relative dot-segment removal already preserves trailing /. and /.. directory separators. These predicates only redundantly insert a slash for those suffixes; the necessary exact-dot/exact-parent case remains. Admitted relative merged paths cannot start with slash.")]
            // #[gamma::skip(string.ends_with_to_starts_with, tag = "equivalent", reason = "Dec10:44d3bd5e20fd Relative dot-segment removal already preserves trailing /. and /.. directory separators. These predicates only redundantly insert a slash for those suffixes; the necessary exact-dot/exact-parent case remains. Admitted relative merged paths cannot start with slash.")]
            merged.ends_with("/.")
            ||
            // #[gamma::skip(string.ends_with_to_starts_with, tag = "equivalent", reason = "Dec10:adeae4e675ca Relative dot-segment removal already preserves trailing /. and /.. directory separators. These predicates only redundantly insert a slash for those suffixes; the necessary exact-dot/exact-parent case remains. Admitted relative merged paths cannot start with slash.")]
            merged.ends_with("/..")
        ) || matches!(merged.as_str(), "." | "..")
        {
            merged.push('/');
        }
        let path = remove_dot_segments_relative(&merged);
        return recompose(None, None, &path, r.query, r.fragment);
    }
    resolve(base, reference)
}

/// Give a request location one spelling for caller allowlists (RFC 3986 §6.2.2): lowercase the
/// scheme and host, decode percent-encoded unreserved characters, write other escapes with
/// uppercase hex digits, and collapse dot segments consistently for both schemed and schemeless
/// paths (preserving leading `..` on relative schemeless paths). Userinfo and the port stay as
/// written.
pub(crate) fn normalize_location(location: &str) -> Cow<'_, str> {
    let parts = parse(location);
    let (userinfo, host) = match parts
        .authority
        .map(|authority| (authority, authority.rfind('@')))
    {
        Some((authority, Some(at))) => (&authority[..=at], Some(&authority[at + 1..])),
        Some((authority, None)) => ("", Some(authority)),
        None => (
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Without an authority, host is None and the userinfo value is never emitted or inspected.")]
            "", None,
        ),
    };
    let has_uppercase =
        |text: Option<&str>| text.is_some_and(|text| text.bytes().any(|b| b.is_ascii_uppercase()));
    let dotted = parts
        .path
        .split('/')
        .any(|segment| matches!(segment, "." | ".."));
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For inputs satisfying this fast-path condition, the owned slow path produces identical normalized bytes; forcing the slow path only changes allocation.")]
    !dotted
        && !has_uppercase(parts.scheme)
        && !has_uppercase(host)
        && memchr(b'%', location.as_bytes()).is_none()
    {
        return Cow::Borrowed(location);
    }
    let mut out = String::with_capacity(location.len());
    if let Some(scheme) = parts.scheme {
        out.extend(scheme.chars().map(|c| c.to_ascii_lowercase()));
        out.push(':');
    }
    if let Some(host) = host {
        out.push_str("//");
        out.push_str(userinfo);
        push_normalized(&mut out, host, true);
    }
    let path_start = out.len();
    if push_normalized(&mut out, parts.path, false) || dotted {
        let path = out.split_off(path_start);
        if (
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "An authority has an empty path or an absolute path; the absolute-path guard covers the latter, and both normalization algorithms preserve an empty path.")]
            parts.scheme.is_some() || host.is_some()
        ) || path.starts_with('/')
        {
            remove_dot_segments_into(&mut out, &path);
        } else {
            out.push_str(&remove_dot_segments_relative(&path));
        }
    }
    if let Some(query) = parts.query {
        out.push('?');
        push_normalized(&mut out, query, false);
    }
    if let Some(fragment) = parts.fragment {
        out.push('#');
        push_normalized(&mut out, fragment, false);
    }
    Cow::Owned(out)
}

/// [`normalize_location`] for an owned location, reusing its allocation when nothing changes.
#[cfg(any(
    feature = "xsd",
    feature = "schematron",
    feature = "xslt",
    all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) fn normalize_owned_location(location: String) -> String {
    match normalize_location(&location) {
        Cow::Owned(normalized) => normalized,
        Cow::Borrowed(_) => location,
    }
}

/// Append `text` with percent-encoded unreserved characters decoded and other escapes in
/// uppercase hex, lowercasing ASCII letters when `lowercase` is set. Returns whether a `.` was
/// decoded.
fn push_normalized(out: &mut String, text: &str, lowercase: bool) -> bool {
    let mut decoded_dot =
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dot-segment removal is an exact identity on paths without `.` or `..` segments; returning true only runs that idempotent pass unconditionally.")]
        false;
    let mut rest = text;
    while let Some(percent) = memchr(b'%', rest.as_bytes()) {
        push_text(out, &rest[..percent], lowercase);
        let bytes = &rest.as_bytes()[percent..];
        if let (Some(high), Some(low)) = (hex_digit(bytes.get(1)), hex_digit(bytes.get(2))) {
            let byte = (high << 4) | low;
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                decoded_dot |= byte == b'.';
                out.push(char::from(if lowercase {
                    byte.to_ascii_lowercase()
                } else {
                    byte
                }));
            } else {
                out.push('%');
                out.push(char::from(HEX[usize::from(high)]));
                out.push(char::from(HEX[usize::from(low)]));
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Not consuming the percent escape repeatedly appends the same decoded or preserved bytes.")]
            rest = &rest[percent +
                // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Advancing by zero reaches the same percent sign on every subsequent iteration.")]
                3..];
        } else {
            out.push('%');
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Not consuming the invalid percent escape repeatedly appends the same percent sign.")]
            rest = &rest[
                // #[gamma::skip(arith.add_to_sub, arith.add_to_mul, literal.int_decrement, tag = "outofmem", reason = "A non-advancing invalid-escape offset repeatedly appends percent signs without consuming input.")]
                percent + 1..
            ];
        }
    }
    push_text(out, rest, lowercase);
    decoded_dot
}

fn push_text(out: &mut String, text: &str, lowercase: bool) {
    if lowercase {
        out.extend(text.chars().map(|c| c.to_ascii_lowercase()));
    } else {
        out.push_str(text);
    }
}

fn hex_digit(byte: Option<&u8>) -> Option<u8> {
    let digit = char::from(*byte?).to_digit(16)?;
    u8::try_from(digit).ok()
}

/// Combine a chain of `xml:base` values (outermost first) into one effective base URI.
///
/// Matches the Canonical XML 1.1 `xml:base` fix-up (as implemented by `xmlBuildURI`): absolute parts
/// resolve per RFC 3986; a chain of relative references is *directory-joined* (`..` + `..` + `x` →
/// `../../x`) with leading `..` preserved, rather than collapsed as strict RFC 3986 resolution would.
///
/// ```
/// # #[cfg(feature = "internal-bench")]
/// # {
/// use exemel::uri::combine_bases;
/// let bases = ["..", "..", "chapter.xml"].map(String::from);
/// assert_eq!(combine_bases(&bases).as_deref(), Some("../../chapter.xml"));
/// # }
/// ```
#[must_use]
#[cfg_attr(
    not(feature = "internal-bench"),
    expect(unreachable_pub, reason = "public for standalone benchmarks only")
)]
#[cfg_attr(
    all(not(feature = "internal-bench"), not(test)),
    expect(dead_code, reason = "used by URI benchmarks")
)]
pub fn combine_bases(bases: &[String]) -> Option<String> {
    let mut iter = bases.iter();
    let mut acc = iter.next()?.clone();
    for next in iter {
        if parse(next).scheme.is_some() {
            acc.clone_from(next);
        } else if parse(&acc).scheme.is_some() || acc.starts_with('/') {
            acc = resolve(&acc, next);
        } else {
            // Both relative: directory-join, preserving a `..` base as a `../` segment.
            if !acc.is_empty() && !acc.ends_with('/') {
                acc.push('/');
            }
            acc.push_str(next);
        }
    }
    if parse(&acc).scheme.is_some() || acc.starts_with('/') {
        Some(acc)
    } else {
        Some(remove_dot_segments_relative(&acc))
    }
}

#[cfg(test)]
mod tests {
    use super::remove_dot_segments;
    #[cfg(feature = "std")]
    use std::path::Path;

    #[test]
    #[cfg(feature = "std")]
    fn file_uri_reports_a_path_that_cannot_be_made_absolute() {
        let error = super::file_uri(Path::new("")).expect_err("empty path");
        assert!(error.is_io_error());
    }

    #[test]
    fn dot_segment_removal_examples() {
        assert_eq!(remove_dot_segments("/a/b/c/./../../g"), "/a/g");
        assert_eq!(remove_dot_segments("mid/content=5/../6"), "mid/6");
    }

    #[test]
    fn location_normalization_decodes_only_valid_unreserved_escapes() {
        for (location, expected) in [
            (
                "HTTP://Ex%41mple.ORG/%7e?%2a#%c3%a9",
                "http://example.org/~?%2A#%C3%A9",
            ),
            ("http://u%41@h/%zz%+1%4%", "http://u%41@h/%zz%+1%4%"),
            ("FILE:///%41/%2E", "file:///A/"),
            ("%2e%2e/%2E/x.xsd", "../x.xsd"),
            ("urn:A:%42", "urn:A:B"),
            ("caf\u{e9}/%2d", "caf\u{e9}/-"),
            (
                "http://good.example/dtds/../internal/./x",
                "http://good.example/internal/x",
            ),
            ("http://h/a/..", "http://h/"),
            ("dtds/../x.dtd", "x.dtd"),
            ("dtds/%2e%2e/x.dtd", "x.dtd"),
            ("/allowed/../secret", "/secret"),
            ("/allowed/%2e%2e/secret", "/secret"),
            (".././x.xsd", "../x.xsd"),
            ("../x.xsd", "../x.xsd"),
        ] {
            assert_eq!(super::normalize_location(location), expected, "{location}");
        }
    }

    #[test]
    fn location_normalization_distinguishes_each_component_and_dot_policy() {
        for (location, expected) in [
            ("UrN:Keep", "urn:Keep"),
            ("//ExAmPlE.test/Keep", "//example.test/Keep"),
            ("urn:a/../b", "urn:/b"),
            ("//h/a/../b", "//h/b"),
            ("/a/%2e%2e/b", "/b"),
            ("/a/../b", "/b"),
            ("a/%2e%2e/b", "b"),
            ("a/../b", "b"),
            ("/%2e%2e/b", "/b"),
            ("/../b", "/b"),
            ("%2e%2e/b", "../b"),
            ("../b", "../b"),
            ("a/../%41", "A"),
            ("a/%2e%2e/%41", "A"),
            ("urn:p?q=Keep%41#Keep%41", "urn:p?q=KeepA#KeepA"),
        ] {
            assert_eq!(super::normalize_location(location), expected, "{location}");
        }
    }

    #[test]
    fn relative_directory_references_keep_trailing_slashes_and_uri_components() {
        assert_eq!(
            super::recompose(
                Some("https"),
                Some("example.test"),
                "/rules/main.sch",
                Some("version=2"),
                Some("pattern")
            ),
            "https://example.test/rules/main.sch?version=2#pattern"
        );
        for (base, reference, expected) in [
            ("dir/base.xml", ".", "dir/"),
            ("dir/base.xml", "./.", "dir/"),
            ("base.xml", ".", ""),
            ("base.xml", "..", "../"),
            ("dir/base.xml", "../..?q#f", "../?q#f"),
            ("a//main.xsd", "child.xsd", "a//child.xsd"),
            ("a/main.xsd", "b//child.xsd?q#f", "a/b//child.xsd?q#f"),
            ("a//main.xsd", "./b/../child.xsd", "a//child.xsd"),
            ("a//main.xsd", "../child.xsd", "a/child.xsd"),
            ("../a//main.xsd", "child.xsd", "../a//child.xsd"),
            ("main.xsd", "a//", "a//"),
        ] {
            assert_eq!(super::resolve_reference(base, reference), expected);
        }
        assert_eq!(
            super::combine_bases(&["a//".into(), "b//".into(), "c".into()]).as_deref(),
            Some("a//b//c")
        );
    }

    #[test]
    #[cfg(feature = "xsd")]
    fn format_and_separator_table_matches_the_unicode_categories() {
        use unicode_general_category::{GeneralCategory, get_general_category};
        for c in (0..=u32::from(char::MAX)).filter_map(char::from_u32) {
            let expected = matches!(
                get_general_category(c),
                GeneralCategory::Format
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
            );
            assert_eq!(
                super::is_format_or_separator(c),
                expected,
                "U+{:04X}",
                u32::from(c)
            );
        }
    }
}

#[cfg(test)]
mod uri_tests {
    use super as uri;
    use alloc::string::{String, ToString};
    use alloc::vec;

    const RFC3986_BASE: &str = "http://a/b/c/d;p?q";

    #[test]
    fn resolves_relative_reference_example() {
        assert_eq!(
            uri::resolve("https://example.org/a/b.xml", "../c.xml"),
            "https://example.org/c.xml"
        );
    }

    #[test]
    fn relative_reference_fast_path_does_not_discard_a_scheme_or_authority() {
        for (base, reference, expected) in [
            ("urn:a/b", "child", "urn:a/child"),
            ("//server/base", "child", "//server/child"),
            ("a/b", "//other/c", "//other/c"),
        ] {
            assert_eq!(uri::resolve_reference(base, reference), expected);
        }
    }

    #[test]
    fn relative_base_dot_suffixes_and_absolute_base_chains_keep_their_meaning() {
        for (bases, expected) in [
            (vec!["a/.".into()], "a/"),
            (vec!["a/b/..".into()], "a/"),
            (vec!["/.hidden/child".into()], "/.hidden/child"),
            (vec!["/a/b".into(), "../c".into()], "/c"),
            (vec!["http://host/a/../b".into()], "http://host/a/../b"),
            (vec!["/a/../b".into()], "/a/../b"),
        ] {
            assert_eq!(uri::combine_bases(&bases).as_deref(), Some(expected));
        }
        let parts = uri::parse("a?query#fragment");
        assert_eq!(parts.path, "a");
        assert_eq!(parts.query, Some("query"));
        assert_eq!(parts.fragment, Some("fragment"));
    }

    #[test]
    fn combines_relative_bases_example() {
        let bases = ["..", "..", "chapter.xml"].map(String::from);
        assert_eq!(
            uri::combine_bases(&bases).as_deref(),
            Some("../../chapter.xml")
        );
    }

    #[test]
    fn uri_resolution_preserves_all_reference_components() {
        assert_eq!(
            uri::resolve(
                "http://base.example/a/b",
                "https://other.example/x/../y?q#f"
            ),
            "https://other.example/y?q#f"
        );
        assert_eq!(
            uri::resolve("http://base.example/a/b", "//other.example/x/../y?q"),
            "http://other.example/y?q"
        );
    }

    #[test]
    fn relative_base_normalization_handles_leading_parents_and_trailing_dots() {
        assert_eq!(
            uri::combine_bases(&["../a/../b".to_string()]).as_deref(),
            Some("../b")
        );
        assert_eq!(
            uri::combine_bases(&["a/../".to_string()]).as_deref(),
            Some("")
        );
        assert_eq!(
            uri::combine_bases(&["a/".to_string(), "b".to_string()]).as_deref(),
            Some("a/b")
        );
        assert_eq!(
            uri::combine_bases(&["parent/child".to_string(), "sibling".to_string()]).as_deref(),
            Some("parent/child/sibling")
        );
    }

    #[test]
    fn uri_resolution_edge_cases_cover_dot_segments_and_merge() {
        assert_eq!(uri::resolve("", "../a"), "a");
        assert_eq!(uri::resolve("", "./a"), "a");
        assert_eq!(uri::resolve("", "a/../b"), "/b");
        assert_eq!(uri::resolve("", "."), "");
        assert_eq!(uri::resolve("", ".."), "");
        assert_eq!(
            uri::resolve("http://example.org", "a"),
            "http://example.org/a"
        );
        assert_eq!(uri::resolve("urn:base:path", "rel"), "urn:rel");
        assert_eq!(uri::resolve("1:not-a-scheme/base", "x"), "1:not-a-scheme/x");
        assert_eq!(
            uri::resolve("http://a/b/c", "g?y/./x"),
            "http://a/b/g?y/./x"
        );
    }

    #[test]
    fn uri_scheme_detection_distinguishes_colon_contexts() {
        // A ':' preceded by '/', at index 0, or after an invalid scheme char is NOT a scheme separator.
        assert_eq!(
            uri::resolve("http://example.com/a/", "foo/bar:baz"),
            "http://example.com/a/foo/bar:baz"
        );
        assert_eq!(
            uri::resolve("http://example.com/a/", ":foo"),
            "http://example.com/a/:foo"
        );
        assert_eq!(
            uri::resolve("http://example.com/a/", "1:foo"),
            "http://example.com/a/1:foo"
        );
        // A valid scheme (alpha then alnum/+/-/.) IS absolute and returned as-is.
        assert_eq!(uri::resolve("http://example.com/a/", "a+b:x"), "a+b:x");
    }

    #[test]
    fn rfc3986_normal_examples() {
        assert_eq!(uri::resolve(RFC3986_BASE, "g:h"), "g:h");
        assert_eq!(uri::resolve(RFC3986_BASE, "g"), "http://a/b/c/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "./g"), "http://a/b/c/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "g/"), "http://a/b/c/g/");
        assert_eq!(uri::resolve(RFC3986_BASE, "/g"), "http://a/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "//g"), "http://g");
        assert_eq!(uri::resolve(RFC3986_BASE, "?y"), "http://a/b/c/d;p?y");
        assert_eq!(uri::resolve(RFC3986_BASE, "g?y"), "http://a/b/c/g?y");
        assert_eq!(uri::resolve(RFC3986_BASE, "#s"), "http://a/b/c/d;p?q#s");
        assert_eq!(uri::resolve(RFC3986_BASE, "g#s"), "http://a/b/c/g#s");
        assert_eq!(uri::resolve(RFC3986_BASE, ""), "http://a/b/c/d;p?q");
        assert_eq!(uri::resolve(RFC3986_BASE, "."), "http://a/b/c/");
        assert_eq!(uri::resolve(RFC3986_BASE, ".."), "http://a/b/");
        assert_eq!(uri::resolve(RFC3986_BASE, "../g"), "http://a/b/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "../../g"), "http://a/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "../../../g"), "http://a/g");
    }

    #[test]
    fn rfc3986_abnormal_examples() {
        assert_eq!(uri::resolve(RFC3986_BASE, "/./g"), "http://a/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "/../g"), "http://a/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "g."), "http://a/b/c/g.");
        assert_eq!(uri::resolve(RFC3986_BASE, ".g"), "http://a/b/c/.g");
        assert_eq!(uri::resolve(RFC3986_BASE, "g.."), "http://a/b/c/g..");
        assert_eq!(uri::resolve(RFC3986_BASE, "./../g"), "http://a/b/g");
        assert_eq!(uri::resolve(RFC3986_BASE, "./g/."), "http://a/b/c/g/");
        assert_eq!(uri::resolve(RFC3986_BASE, "g/./h"), "http://a/b/c/g/h");
        assert_eq!(uri::resolve(RFC3986_BASE, "g/../h"), "http://a/b/c/h");
    }

    #[test]
    fn combine_chains_bases() {
        let bases = vec![
            "http://example.org/a/".to_string(),
            "b/".to_string(),
            "c".to_string(),
        ];
        assert_eq!(
            uri::combine_bases(&bases).as_deref(),
            Some("http://example.org/a/b/c")
        );
        assert_eq!(uri::combine_bases(&[]), None);
        assert_eq!(
            uri::combine_bases(&["http://x/y".to_string()]).as_deref(),
            Some("http://x/y")
        );
    }

    #[test]
    fn combine_relative_bases_preserves_leading_dotdot() {
        assert_eq!(
            uri::combine_bases(&["..".to_string(), "..".to_string(), "x".to_string()]).as_deref(),
            Some("../../x")
        );
        assert_eq!(
            uri::combine_bases(&["../bar/".to_string(), "foo".to_string()]).as_deref(),
            Some("../bar/foo")
        );
        assert_eq!(
            uri::combine_bases(&["bar/".to_string(), "foo".to_string()]).as_deref(),
            Some("bar/foo")
        );
        assert_eq!(
            uri::combine_bases(&["foo/bar".to_string()]).as_deref(),
            Some("foo/bar")
        );
        assert_eq!(
            uri::combine_bases(&["a/b".to_string(), "../c".to_string()]).as_deref(),
            Some("a/c")
        );
        assert_eq!(
            uri::combine_bases(&["a/".to_string(), "b/".to_string()]).as_deref(),
            Some("a/b/")
        );
        assert_eq!(
            uri::combine_bases(&["rel/".to_string(), "http://x/y".to_string()]).as_deref(),
            Some("http://x/y")
        );
    }

    #[test]
    fn combine_bases_scheme_and_empty_accumulator_edges() {
        assert_eq!(
            uri::combine_bases(&["http://h/a/b".to_string(), "c".to_string()]).as_deref(),
            Some("http://h/a/c")
        );
        assert_eq!(
            uri::combine_bases(&[String::new(), "foo".to_string()]).as_deref(),
            Some("foo")
        );
    }
}

#[cfg(test)]
mod uri_property_tests {
    use super as uri;
    use alloc::string::String;
    use bolero::check;

    /// URI resolution never panics, and resolving against an absolute reference is idempotent.
    #[test]
    fn uri_resolution_never_panics_and_absolute_is_idempotent() {
        check!().with_type::<(String, String, String)>().for_each(
            |(base, reference, other): &(String, String, String)| {
                let resolved = uri::resolve(base, reference);
                // A resolved URI with a scheme (`scheme:`) is absolute; resolving it again is a fixpoint.
                if is_absolute(&resolved) {
                    assert_eq!(
                        uri::resolve(other, &resolved),
                        resolved,
                        "resolving an absolute URI must be idempotent"
                    );
                }
            },
        );
    }

    /// A crude absolute-URI test: a `scheme:` prefix where scheme is `ALPHA (ALPHA|DIGIT|+|-|.)*`.
    fn is_absolute(s: &str) -> bool {
        let Some(colon) = s.find(':') else {
            return false;
        };
        let scheme = &s[..colon];
        !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    }
}
