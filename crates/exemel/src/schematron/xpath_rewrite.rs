//! Rewrite `XPath` source text during Schematron compilation.
//! This substitutes abstract-pattern parameters, handles `document()` calls, rewrites rule contexts as selections, and validates namespace prefixes.

use alloc::borrow::Cow;
use core::mem;

use super::compilation_error::CompilationResult;
use super::expansion_budget::ExpansionBudget;
use crate::chars::{is_ncname_char as ncname_char, is_ncname_start as ncname_start_char};
use crate::reader::secure_collections::{Map as SecureMap, Set as SecureSet};

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use compact_str::format_compact;
use core::cell::RefCell;

/// Substitute `$name` references with abstract-pattern `<param>` values in an `XPath` source string.
/// Replace a `$name` token only when `name` is a bound parameter.
/// Insert its value unchanged because parameter values are `XPath` fragments.
/// Leave non-parameter `$vars` unchanged.
pub(super) fn subst<'a>(
    src: &'a str,
    params: &SecureMap<&str, &str>,
    budget: &ExpansionBudget,
    location: Option<&str>,
) -> CompilationResult<Cow<'a, str>> {
    if params.is_empty() || !src.contains('$') {
        return Ok(Cow::Borrowed(src));
    }
    budget.charge_at(src.len(), location)?;
    let mut out = String::with_capacity(src.len());
    let mut chars = src.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        let name_start = i + 1;
        let mut name_end = name_start;
        while let Some(&(j, nc)) = chars.peek() {
            let accepted = if name_end == name_start {
                ncname_start_char(nc)
            } else {
                ncname_char(nc)
            };
            if accepted {
                name_end = j + nc.len_utf8();
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A peeked parameter-name character must be consumed before the next iteration.")]
                chars.next();
            } else {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "The first non-name character remains peeked, so substitution must leave this loop.")]
                break;
            }
        }
        let name = &src[name_start..name_end];
        if let Some(&value) = params.get(name) {
            budget.charge_at(value.len(), location)?;
            out.push_str(value);
        } else {
            out.push('$');
            out.push_str(name);
        }
    }
    Ok(Cow::Owned(out))
}

/// Find the next `document('literal')` / `document("literal")` call in an `XPath` source at or after `from`.
/// Return `(call_start, call_end, literal)` spanning `document( … )`.
/// `from` must be zero or the end of a previously returned call.
/// Recognize a string literal or a `concat()` of literals used to quote rebased URIs.
/// Skip dynamic forms (`document($x)`, `document(concat($x, ...))`).
/// They keep the unsupported `document()` function name and fail rather than accept unsupported input.
#[expect(
    clippy::blocks_in_conditions,
    reason = "isolate the equivalent quote-closure predicate from the fallible closing-parenthesis guard"
)]
pub(super) fn next_document_call_at_boundary(
    src: &str,
    from: usize,
) -> Option<(usize, usize, String)> {
    let bytes = src.as_bytes();
    let mut search = from;
    while search < bytes.len() {
        if matches!(bytes[search], b'\'' | b'"') {
            let quote = bytes[search];
            search += 1;
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            while search < bytes.len() && bytes[search] != quote {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The quoted-string cursor must advance.")]
                search += 1;
            }
            // #[gamma::skip(assign_value.default, tag = "timeout", reason = "Resetting the cursor revisits the same quoted string.")]
            search = search.saturating_add(1);
            continue;
        }
        if !bytes[search..].starts_with(b"document(") {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The document-call search cursor must advance.")]
            search += 1;
            continue;
        }
        let start = search;
        let after_name = start
            // #[gamma::skip(literal.str_to_empty, tag = "timeout", reason = "An empty function name leaves the search cursor unchanged.")]
            + "document(".len();
        // Reject a suffix match such as `xdocument(` — the name must stand alone.
        let standalone = start == 0 || {
            let p = bytes[start - 1];
            !(is_ncname_char(p) || matches!(p, b':' | b'$'))
        };
        let mut j = after_name;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The whitespace cursor must advance.")]
            j += 1;
        }
        if standalone
            && bytes[j..].starts_with(b"concat(")
            && let Some((end, literal)) = constant_concat(src, j)
        {
            j = end;
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "The inverted whitespace loop continues beyond the input.")]
            while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The whitespace cursor must advance.")]
                j += 1;
            }
            if bytes.get(j) == Some(&b')') {
                return Some((start, j + 1, literal));
            }
        }
        if standalone && j < bytes.len() && (bytes[j] == b'\'' || bytes[j] == b'"') {
            let quote = bytes[j];
            j += 1;
            let lit_start = j;
            while j < bytes.len() && bytes[j] != quote {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The quoted document argument cursor must advance.")]
                j += 1;
            }
            if
            // #[gamma::skip(cond.always_true, relational.lt_to_le, tag="equivalent", reason="The quote scan stops at a quote or EOF. At EOF entering this branch only advances the cursor to len+1; the final closing-parenthesis guard rejects it before any slicing or allocation. An allocated str is shorter than usize::MAX, so the increment cannot overflow.")]
            {
                let length = bytes.len();
                j < length
            } {
                let lit_end = j;
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The whitespace cursor must advance.")]
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b')' {
                    return Some((start, j + 1, src[lit_start..lit_end].to_string()));
                }
            }
        }
        // #[gamma::skip(assign_value.default, stmt.delete_assign, tag = "timeout", reason = "A rejected document call must not be scanned again.")]
        search = after_name;
    }
    None
}

fn constant_concat(src: &str, start: usize) -> Option<(usize, String)> {
    let bytes = src.as_bytes();
    let mut pos = start + "concat(".len();
    let mut out = String::new();
    let mut count = 0;
    loop {
        while
        // #[gamma::skip(cond.negate, tag = "timeout", reason = "Inverting the whitespace scan repeats positions after the input has ended.")]
        bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The concatenation whitespace cursor must advance.")]
            pos += 1;
        }
        let quote = *bytes.get(pos)?;
        if !matches!(quote, b'\'' | b'"') {
            return
                // #[gamma::skip(option.none_to_some, tag = "outofmem", reason = "A spurious empty document call prevents rewriting from making progress.")]
                None;
        }
        pos += 1;
        let start = pos;
        while bytes.get(pos).is_some_and(|&b| b != quote) {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The concatenated literal cursor must advance until its closing quote.")]
            pos += 1;
        }
        bytes.get(pos)?;
        out.push_str(&src[start..pos]);
        count += 1;
        pos += 1;
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The post-literal whitespace cursor must advance.")]
            pos += 1;
        }
        match bytes.get(pos)? {
            b')' => return (count >= 2).then_some((pos + 1, out)),
            b',' => pos += 1,
            _ => {
                return
                    // #[gamma::skip(option.none_to_some, tag = "outofmem", reason = "A spurious empty document call prevents rewriting from making progress.")]
                    None;
            }
        }
    }
}

#[cfg(test)]
fn next_document_call(src: &str, from: usize) -> Option<(usize, usize, String)> {
    let mut position = 0;
    loop {
        let found = next_document_call_at_boundary(src, position)?;
        if found.0 >= from {
            return Some(found);
        }
        position = found.1;
    }
}

/// Rewrite each `document('literal')` call to a synthetic variable reference (`$__sch_docN`),
/// recording the (already base-resolved) literal in `doc_refs` so it can be loaded and bound at
/// validation time. The `XPath` engine has no `document()` function, so this threads cross-document
/// node-sets through the ordinary variable mechanism.
pub(super) fn rewrite_document_calls<'a>(
    src: &'a str,
    doc_refs: &RefCell<Vec<Box<str>>>,
    doc_ref_base_uris: &RefCell<Vec<Option<Box<str>>>>,
    mut base_uri: impl FnMut() -> CompilationResult<Option<String>>,
    budget: &ExpansionBudget,
    location: Option<&str>,
) -> CompilationResult<Cow<'a, str>> {
    let Some(first) = next_document_call_at_boundary(src, 0) else {
        return Ok(Cow::Borrowed(src));
    };
    let mut cached_base: Option<Option<Box<str>>> = None;
    let mut out = String::new();
    let mut pos = 0;
    let mut next = Some(first);
    while let Some((start, end, literal)) = next {
        let prefix = &src[pos..start];
        budget.charge_at(prefix.len(), location)?;
        out.push_str(prefix);
        let base = if let Some(base) = &cached_base {
            base.clone()
        } else {
            let resolved = base_uri()?.map(String::into_boxed_str);
            cached_base = Some(resolved.clone());
            resolved
        };
        let id = doc_refs.borrow().len();
        let replacement = format_compact!("$__sch_doc{id}");
        budget.charge_at(
            literal
                .len()
                .saturating_add(mem::size_of::<Box<str>>())
                .saturating_add(mem::size_of::<Option<Box<str>>>())
                .saturating_add(base.as_ref().map_or(0, |b| b.len()))
                .saturating_add(replacement.len()),
            location,
        )?;
        doc_refs.borrow_mut().push(literal.into_boxed_str());
        doc_ref_base_uris.borrow_mut().push(base);
        out.push_str(&replacement);
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, rewriting appends the same call without bound.")]
        pos = end;
        next = next_document_call_at_boundary(src, pos);
    }
    let tail = &src[pos..];
    // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    budget.charge_at(tail.len(), location)?;
    out.push_str(tail);
    Ok(Cow::Owned(out))
}

/// Rewrite a Schematron rule `@context` pattern into an `XPath` selection.
/// Use an absolute path unchanged. Add a leading `//` to match a relative path anywhere.
pub(super) fn rewrite_context(src: &str) -> String {
    split_union(src)
        .into_iter()
        .map(|part| {
            let trimmed = part.trim();
            if trimmed.starts_with('/') {
                trimmed.to_string()
            } else {
                let mut s = String::from("//");
                s.push_str(trimmed);
                s
            }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn split_union(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote = None;
    for (i, c) in src.char_indices() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                parts.push(&src[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    parts
}

/// Whether `b` can start an `NCName`. Bytes >= 0x80 are accepted wholesale: treating every
/// continuation byte as a name character keeps the scanner's slices on `char` boundaries without
/// decoding, and an over-broad name run can only make the scan *less* eager to flag a prefix.
const fn is_ncname_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// Whether `b` can continue an `NCName`.
const fn is_ncname_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.' || b >= 0x80
}

/// Find the first namespace prefix in the `XPath` expression `expr` that is not in `declared`.
///
/// Only *name* prefixes are considered: an `NCName` run followed by a single `:` (a `::` makes it
/// an axis, a leading `$` makes it a variable reference), and runs inside string literals are
/// skipped. `xml` is implicitly bound by the XML specification and always accepted.
pub(super) fn undeclared_prefix<'e>(expr: &'e str, declared: &SecureSet<&str>) -> Option<&'e str> {
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut after_dollar = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' || b == b'"' {
            i += 1;
            while bytes.get(i).is_some_and(|&byte| byte != b) {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Removing this advance leaves the quoted XPath literal scan at the same byte forever.")]
                i += 1;
            }
            i = i.saturating_add(1);
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default bool value is false, exactly the value assigned here.")]
            after_dollar = false;
            continue;
        }
        if
        // #[gamma::skip(cond.always_true, tag = "timeout", reason = "Treating punctuation as a name start can enter this branch without advancing the cursor.")]
        is_ncname_start(b) {
            let start = i;
            while
            // #[gamma::skip(cond.negate, relational.lt_to_gt, tag = "timeout", reason = "Stopping before the accepted name-start byte leaves the outer scanner unchanged.")]
            i < bytes.len() &&
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "timeout", reason = "A false name-continuation result leaves the scanner at its already accepted name-start byte.")]
            is_ncname_char(bytes[i])
            {
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Removing this advance leaves the namespace-prefix scan at the same byte forever.")]
                i += 1;
            }
            let was_variable = mem::take(&mut after_dollar);
            if bytes.get(i) == Some(&b':') && bytes.get(i + 1) != Some(&b':') {
                i += 1;
                if !was_variable {
                    let prefix = &expr[start..i - 1];
                    if prefix != "xml" && !declared.contains(prefix) {
                        return Some(prefix);
                    }
                }
            }
        } else {
            after_dollar = b == b'$';
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Removing this advance leaves the punctuation scan at the same byte forever.")]
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        ExpansionBudget, SecureMap, SecureSet, next_document_call, next_document_call_at_boundary,
        rewrite_context, split_union,
    };
    use alloc::borrow::Cow;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::RefCell;

    fn subst<'a>(src: &'a str, params: &[(&str, &str)]) -> Cow<'a, str> {
        let mut map = SecureMap::default();
        for &(k, v) in params {
            map.entry(k).or_insert(v);
        }
        super::subst(src, &map, &ExpansionBudget::default(), None).expect("bounded subst fixture")
    }

    fn rewrite_document_calls(src: &str, doc_refs: &RefCell<Vec<Box<str>>>) -> String {
        let bases = RefCell::new(Vec::new());
        super::rewrite_document_calls(
            src,
            doc_refs,
            &bases,
            || Ok(None),
            &ExpansionBudget::default(),
            None,
        )
        .expect("bounded document rewrite fixture")
        .into_owned()
    }

    fn undeclared_prefix<'e>(expr: &'e str, declared: &[&str]) -> Option<&'e str> {
        let set: SecureSet<&str> = declared.iter().copied().collect();
        super::undeclared_prefix(expr, &set)
    }

    #[test]
    fn subst_borrows_when_no_substitution_possible() {
        // A `$` alone does not require allocation when no parameters are bound.
        let r = subst("a$b", &[]);
        assert_eq!(r, "a$b");
        assert!(matches!(r, Cow::Borrowed(_)));
        let parameters = [("name", "@id")];
        let source = "child[@attribute='unchanged']".repeat(1024);
        let r = subst(&source, &parameters);
        assert_eq!(r, source);
        assert!(matches!(r, Cow::Borrowed(_)));
    }

    #[test]
    fn subst_substitutes_bound_params_only() {
        let params = [("x", "1")];
        assert_eq!(subst("$x and $y", &params), "1 and $y");
    }

    #[test]
    fn subst_scans_non_ascii_parameter_names_whole() {
        let params = [("prénom", "@given")];
        assert_eq!(subst("$prénom = 'x'", &params), "@given = 'x'");
        let params = [("p", "@né")];
        assert_eq!(subst("$pé and $p", &params), "$pé and @né");
    }

    #[test]
    fn split_union_splits_top_level_pipes_only() {
        assert_eq!(split_union("a | b"), vec!["a ", " b"]);
        assert_eq!(split_union("a[x|y] | b"), vec!["a[x|y] ", " b"]);
        assert_eq!(split_union("f(x|y) | b"), vec!["f(x|y) ", " b"]);
        assert_eq!(split_union("'a|b' | c"), vec!["'a|b' ", " c"]);
        assert_eq!(split_union("\"a|b\" | c"), vec!["\"a|b\" ", " c"]);
        assert_eq!(split_union("a[b[c|d]] | e"), vec!["a[b[c|d]] ", " e"]);
    }

    #[test]
    fn document_call_scanner_accepts_literals_and_skips_dynamic_forms() {
        assert_eq!(
            next_document_call("document(  \"a.xml\"  )", 0),
            Some((0, 21, "a.xml".to_string()))
        );
        assert_eq!(next_document_call("xdocument('a.xml')", 0), None);
        assert_eq!(next_document_call("document($uri)", 0), None);
        assert_eq!(next_document_call("document('unterminated", 0), None);
        assert_eq!(next_document_call("document('a.xml'  ", 0), None);
    }

    #[test]
    fn document_concat_rewriting_accepts_only_complete_literal_argument_lists() {
        let source = r#"document(concat( 'dir/', "a'b", '.xml' )   )/r"#;
        let references = RefCell::new(Vec::new());
        assert_eq!(rewrite_document_calls(source, &references), "$__sch_doc0/r");
        assert_eq!(
            references.borrow().as_slice(),
            [Box::<str>::from("dir/a'b.xml")]
        );
        for rejected in [
            "document(concat(",
            "document(concat('only-one'))",
            "document(concat('prefix', $suffix))",
            "document(concat('prefix' + 'suffix'))",
            "document(concat('prefix', 'suffix') trailing)",
            "document(concat('prefix', 'unterminated))",
            "document(concat('prefix', 'suffix')",
            "document(concat('prefix', 'suffix'",
            "document(concat(xabx, 'tail'))",
            ") document(concat($name, 'tail'))",
            ") document(concat('prefix' + 'suffix'))",
        ] {
            let references = RefCell::new(Vec::new());
            assert_eq!(rewrite_document_calls(rejected, &references), rejected);
            assert!(references.borrow().is_empty(), "{rejected}");
        }
    }

    #[test]
    fn substitution_requires_a_valid_parameter_name_start() {
        let parameters = [("1name", "replaced")];
        assert_eq!(subst("$1name", &parameters), "$1name");
        assert_eq!(subst("unchanged", &parameters), "unchanged");
    }

    #[test]
    fn document_scanner_ignores_quoted_calls_and_qualified_names() {
        let source = "'' | document('real')";
        assert_eq!(
            next_document_call(source, 0),
            Some((5, source.len(), "real".to_string()))
        );
        let source = r#""document('ghost')" | document("real") | 'document("other")'"#;
        let refs = RefCell::new(Vec::new());
        assert_eq!(
            rewrite_document_calls(source, &refs),
            r#""document('ghost')" | $__sch_doc0 | 'document("other")'"#
        );
        assert_eq!(refs.borrow().as_slice(), [Box::<str>::from("real")]);
        for source in ["p:document('x')", "édocument('x')", "$document('x')"] {
            assert_eq!(next_document_call(source, 0), None);
        }
        assert_eq!(next_document_call(r#""document('x')""#, 2), None);
    }

    #[test]
    fn document_names_inside_either_quote_style_are_not_calls() {
        for literal in [
            "'document(\"masked\")'",
            "\"document('masked')\"",
            "'skip document(\"masked\")'",
            "\"skip document('masked')\"",
        ] {
            let source = format!("{literal}|document('real')");
            assert_eq!(
                next_document_call_at_boundary(&source, 0),
                Some((literal.len() + 1, source.len(), "real".to_string()))
            );
            let references = RefCell::new(Vec::new());
            assert_eq!(
                rewrite_document_calls(&source, &references),
                format!("{literal}|$__sch_doc0")
            );
            assert_eq!(references.borrow().as_slice(), [Box::<str>::from("real")]);
        }
    }

    #[test]
    fn quoted_double_strings_hide_prefixes_and_reset_variable_state() {
        assert_eq!(undeclared_prefix("\"bad:item\" | ok:item", &["ok"]), None);
        assert_eq!(
            undeclared_prefix("$\"bad:item\"other:item", &[]),
            Some("other")
        );
        assert_eq!(
            undeclared_prefix("\"bad:item\" | other:item", &[]),
            Some("other")
        );
    }

    fn budget_with_bytes(allowance: usize) -> ExpansionBudget {
        let budget = ExpansionBudget::default();
        budget
            .charge(crate::schematron::expansion_budget::MAX_EXPANSION_BYTES - allowance)
            .expect("reserve allowance");
        budget
    }

    #[test]
    fn subst_charges_exact_source_length_and_preserves_location_on_budget_error() {
        let mut params = SecureMap::default();
        params.insert("x", "");
        let err = super::subst("$x", &params, &budget_with_bytes(1), Some("loc.sch"))
            .expect_err("one byte short of src.len() must fail");
        assert!(matches!(
            err,
            crate::schematron::CompilationError::ResourceLimit {
                location: Some(ref loc),
                resource: crate::schematron::CompilationResource::ExpansionBytes,
                ..
            } if loc == "loc.sch"
        ));
        let ok = super::subst("$x", &params, &budget_with_bytes(2), Some("loc.sch"))
            .expect("exact src.len() fits");
        assert_eq!(ok, "");
    }

    #[test]
    fn rewrite_document_calls_caches_base_uri_propagates_errors_and_charges_exact_budget() {
        // 1. Prefix charge error preserves location.
        let doc_refs = RefCell::new(Vec::new());
        let bases = RefCell::new(Vec::new());
        let err = super::rewrite_document_calls(
            "abc/document('a.xml')",
            &doc_refs,
            &bases,
            || Ok(None),
            &budget_with_bytes(3),
            Some("rules.sch"),
        )
        .expect_err("prefix charge must fail");
        assert!(matches!(
            err,
            crate::schematron::CompilationError::ResourceLimit {
                location: Some(ref loc),
                resource: crate::schematron::CompilationResource::ExpansionBytes,
                ..
            } if loc == "rules.sch"
        ));

        // 2. base_uri returning Err propagates without panicking.
        let err = super::rewrite_document_calls(
            "document('a.xml')",
            &RefCell::new(Vec::new()),
            &RefCell::new(Vec::new()),
            || {
                Err(crate::schematron::CompilationError::ResourceLimit {
                    location: Some(String::from("base.sch")),
                    resource: crate::schematron::CompilationResource::ExpansionBytes,
                    limit: 0,
                })
            },
            &ExpansionBudget::default(),
            Some("rules.sch"),
        )
        .expect_err("base_uri error must propagate");
        assert!(matches!(
            err,
            crate::schematron::CompilationError::ResourceLimit {
                location: Some(ref loc),
                ..
            } if loc == "base.sch"
        ));

        // 3. base_uri returning Some(...) is invoked once across two document() calls and recorded for both.
        let calls = core::cell::Cell::new(0usize);
        let doc_refs = RefCell::new(Vec::new());
        let bases = RefCell::new(Vec::new());
        let rewritten = super::rewrite_document_calls(
            "document('a.xml') | document('b.xml')",
            &doc_refs,
            &bases,
            || {
                calls.set(calls.get() + 1);
                Ok(Some(String::from("https://example.test/dir/main.sch")))
            },
            &ExpansionBudget::default(),
            Some("rules.sch"),
        )
        .expect("rewritten");
        assert_eq!(rewritten, "$__sch_doc0 | $__sch_doc1");
        assert_eq!(calls.get(), 1);
        assert_eq!(
            bases
                .borrow()
                .iter()
                .map(|b| b.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("https://example.test/dir/main.sch"),
                Some("https://example.test/dir/main.sch")
            ]
        );

        // 4. base_uri returning Ok(None) charges 0 for base length (kills 0 -> 1 mutant).
        let exact = "$__sch_doc0".len()
            + "a.xml".len()
            + core::mem::size_of::<Box<str>>()
            + core::mem::size_of::<Option<Box<str>>>();
        let ok = super::rewrite_document_calls(
            "document('a.xml')",
            &RefCell::new(Vec::new()),
            &RefCell::new(Vec::new()),
            || Ok(None),
            &budget_with_bytes(exact),
            None,
        )
        .expect("exact budget with None base_uri succeeds");
        assert_eq!(ok, "$__sch_doc0");
        super::rewrite_document_calls(
            "document('a.xml')",
            &RefCell::new(Vec::new()),
            &RefCell::new(Vec::new()),
            || Ok(None),
            &budget_with_bytes(exact - 1),
            None,
        )
        .expect_err("one byte below budget must fail");
    }

    #[test]
    fn document_call_scanner_rejects_name_suffixes_and_unterminated_whitespace() {
        assert_eq!(next_document_call("_document('a.xml')", 0), None);
        assert_eq!(next_document_call("-document('a.xml')", 0), None);
        assert_eq!(next_document_call(".document('a.xml')", 0), None);
        assert_eq!(next_document_call("document(   ", 0), None);
    }

    #[test]
    fn document_call_scanner_advances_across_rejected_and_adjacent_candidates() {
        let source = "xdocument('skip') document('a')document( \"b\" )";
        assert_eq!(
            next_document_call(source, 0),
            Some((18, 31, "a".to_string()))
        );
        assert_eq!(
            next_document_call(source, 31),
            Some((31, source.len(), "b".to_string()))
        );

        let refs: RefCell<Vec<Box<str>>> = RefCell::new(Vec::new());
        assert_eq!(
            rewrite_document_calls("document('a')/document(\"b\")", &refs),
            "$__sch_doc0/$__sch_doc1"
        );
        assert_eq!(
            refs.borrow().iter().map(|s| &**s).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn document_call_scanner_preserves_malformed_calls_and_nonempty_quoted_text() {
        for source in [
            "'abc' | document($uri)",
            "\"abc\" | document($uri)",
            "'unterminated",
            "document(value)",
            "document('value'",
            "document('value' trailing)",
            "xdocument(concat('a', 'b'))",
            "p:document(concat('a', 'b'))",
            "$document(concat('a', 'b'))",
            "document(concat('a', 'b')   trailing)",
        ] {
            let references = RefCell::new(Vec::new());
            assert_eq!(rewrite_document_calls(source, &references), source);
            assert!(references.borrow().is_empty(), "{source}");
        }
        let references = RefCell::new(Vec::new());
        assert_eq!(
            rewrite_document_calls("'abc'|document(concat('a','b'))", &references),
            "'abc'|$__sch_doc0"
        );
        assert_eq!(references.borrow().as_slice(), [Box::<str>::from("ab")]);
    }

    #[test]
    fn prefix_scanner_skips_literals_variables_and_axes_without_missing_neighbors() {
        let declared = ["ok"];
        assert_eq!(undeclared_prefix("''|bad:item", &declared), Some("bad"));
        assert_eq!(undeclared_prefix("'x'bad:item", &declared), Some("bad"));
        assert_eq!(undeclared_prefix("$bad:item | ok:item", &declared), None);
        assert_eq!(undeclared_prefix("child::ok:item", &declared), None);
        assert_eq!(
            undeclared_prefix("ok:item|bad:item", &declared),
            Some("bad")
        );
        assert_eq!(undeclared_prefix("xml:lang", &[]), None);
    }

    #[test]
    fn prefix_scanner_reports_non_ascii_prefixes() {
        assert_eq!(undeclared_prefix("é:item", &[]), Some("é"));
        assert_eq!(undeclared_prefix("gé:item", &[]), Some("gé"));
    }

    #[test]
    fn context_rewrite_preserves_nested_and_quoted_unions() {
        assert_eq!(
            rewrite_context("a[x='|'] | /root/b | c[d|e]"),
            "//a[x='|'] | /root/b | //c[d|e]"
        );
    }

    #[test]
    fn scanners_preserve_boundary_state_after_whitespace_quotes_and_names() {
        assert_eq!(next_document_call("document('a'   ", 0), None);
        let refs: RefCell<Vec<Box<str>>> = RefCell::new(Vec::new());
        assert_eq!(
            rewrite_document_calls("ordinary(document) + document('a')", &refs),
            "ordinary(document) + $__sch_doc0"
        );
        assert_eq!(
            refs.borrow()
                .iter()
                .map(|value| &**value)
                .collect::<Vec<_>>(),
            ["a"]
        );

        assert_eq!(undeclared_prefix("$'quoted'bad:item", &[]), Some("bad"));
        assert_eq!(undeclared_prefix("name$bad:item", &[]), None);
    }

    #[test]
    fn union_depth_tracks_unmatched_closers_without_leaking_into_later_parts() {
        assert_eq!(split_union("a)] | b | c"), vec!["a)] ", " b ", " c"]);
        assert_eq!(split_union("a[(b|c)] | d"), vec!["a[(b|c)] ", " d"]);
        assert_eq!(split_union("a[(b)|c] | d"), vec!["a[(b)|c] ", " d"]);
    }

    #[test]
    fn truncated_document_literals_and_adjacent_empty_quotes_are_safe() {
        for source in [
            "document('",
            "document(\"",
            "document('abc",
            "document(\"abc",
            "document(foobar('a','b'))",
            "document(xabcx)",
        ] {
            assert_eq!(next_document_call_at_boundary(source, 0), None);
        }
        let source = "''document('real')";
        assert_eq!(
            next_document_call_at_boundary(source, 0),
            Some((2, source.len(), "real".to_string())),
        );
        let source = "'x'document('real')";
        assert_eq!(
            next_document_call_at_boundary(source, 0),
            Some((3, source.len(), "real".to_string())),
        );
    }
}
