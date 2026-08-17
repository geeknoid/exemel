//! Free helper functions and the internal parse-result alias.

use crate::reader::chars;
use crate::reader::parse_failure::ParseFailure;
use crate::{Attribute, Declaration, DoctypeInfo, XmlEvent};
use crate::{XmlText, collapse_ascii_spaces, split_qname_validated};
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::result;

pub(super) type ParseResult<T> = result::Result<T, ParseFailure>;

// Cursor helpers.
//
// Isolating cursor operations concentrates timeout-prone arithmetic in small, directly tested
// helpers rather than repeating it across scan loops.

/// Advance a cursor by `n` in place.
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
// #[gamma::skip(parameter.default_shadow, stmt.delete_assign, tag = "timeout", reason = "The recorded mutants stop the shared scan cursor from advancing.")]
pub(super) fn advance(i: &mut usize, n: usize) {
    *i += n;
}

/// `a + b`, isolated from a cursor's own [`advance`] so a single call site does not expose two
/// independent arithmetic operators to mutation.
// #[gamma::skip(fn_value.zero, parameter.default_shadow, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
pub(super) fn add(a: usize, b: usize) -> usize {
    // #[gamma::skip(arith.add_to_mul, expr.decrement, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    a + b
}

/// Whether a cursor has not yet reached `len` (a scan loop's continuation test).
pub(super) fn lt(i: usize, len: usize) -> bool {
    // #[gamma::skip(relational.lt_to_le, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    i < len
}

/// Whether both conditions hold.
pub(super) fn both(left: bool, right: bool) -> bool {
    left && right
}

/// Whether a scanned run length is zero (a common loop-exit/branch test).
// #[gamma::skip(fn_value.bool_false, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
pub(super) fn is_zero(n: usize) -> bool {
    n == 0
}

/// Whether a byte equals `target` (a dispatch test on the current input byte).
// #[gamma::skip(fn_value.bool_false, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
// #[gamma::skip(parameter.default_shadow, bool_expr.negate, relational.eq_to_ne, tag = "timeout", reason = "The recorded dispatch mutations prevent scan terminators from being recognized.")]
pub(super) fn is_byte(b: u8, target: u8) -> bool {
    b == target
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the referenced cursor keeps mutation-sensitive indexing distinct from value copies"
)]
fn byte_at(bytes: &[u8], index: &usize) -> u8 {
    bytes[*index]
}

/// Logical negation, isolated so a "delete `!`" mutation cannot silently invert a guard's
/// polarity without a matching narrow test catching it immediately.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "mutation campaigns use this polarity-preserving helper even when production paths inline negation"
    )
)]
pub(super) fn not(b: bool) -> bool {
    !b
}

pub(crate) fn event_into_owned(ev: XmlEvent<'_>) -> XmlEvent<'static> {
    match ev {
        XmlEvent::StartDocument { declaration } => XmlEvent::StartDocument { declaration },
        XmlEvent::StartElement {
            name,
            expanded,
            attributes,
            namespaces,
            empty,
        } => XmlEvent::StartElement {
            name,
            expanded,
            attributes: attributes
                .into_iter()
                .map(|a| Attribute {
                    name: a.name,
                    expanded: a.expanded,
                    value: a.value.into_owned(),
                })
                .collect(),
            namespaces,
            empty,
        },
        XmlEvent::EndElement { name, expanded } => XmlEvent::EndElement { name, expanded },
        XmlEvent::Text(t) => XmlEvent::Text(t.into_owned()),
        XmlEvent::EntityReference(t) => XmlEvent::EntityReference(t.into_owned()),
        XmlEvent::CData(t) => XmlEvent::CData(t.into_owned()),
        XmlEvent::Comment(t) => XmlEvent::Comment(t.into_owned()),
        XmlEvent::ProcessingInstruction { target, data } => XmlEvent::ProcessingInstruction {
            target: target.into_owned(),
            data: data.into_owned(),
        },
        XmlEvent::Doctype(d) => XmlEvent::Doctype(DoctypeInfo {
            name: d.name.into_owned(),
            public_id: d.public_id.map(XmlText::into_owned),
            system_id: d.system_id.map(XmlText::into_owned),
        }),
        XmlEvent::EndDocument => XmlEvent::EndDocument,
    }
}

pub(super) fn append_xml_text(out: &mut String, text: &XmlText<'_>) {
    out.push_str(text.as_str());
}

/// Strip and validate a leading text declaration (`'<?xml' VersionInfo? EncodingDecl S? '?>'`,
/// XML §4.3.1) from an external parsed entity's body. `encoding` is mandatory, `version` (if
/// present) must come first, `standalone` is forbidden, and the declaration must be properly
/// terminated by `?>`. Returns the remaining body, or an error message.
pub(super) fn strip_text_declaration(text: &str) -> result::Result<&str, &'static str> {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = trimmed.strip_prefix("<?xml") else {
        return Ok(trimmed);
    };
    // Only a genuine text declaration starts with `<?xml` followed by whitespace.
    if !rest.starts_with(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: cb5c1d85228c.")]
        [' ', '\t', '\r', '\n'],
    ) {
        return Ok(trimmed);
    }
    // The declaration must terminate with `?>` before any `<` (which would begin markup).
    let Some((body, remainder)) = rest.split_once("?>") else {
        return Err("unterminated text declaration");
    };
    if body.contains('<') {
        // The opening `<?xml` is at offset 0; a later `<` before `?>` is malformed.
        return Err("malformed text declaration");
    }
    validate_text_decl_body(body)?;
    Ok(remainder)
}

/// Validate the pseudo-attributes of a text declaration body (between `<?xml` and `?>`).
fn validate_text_decl_body(body: &str) -> result::Result<(), &'static str> {
    // XML `S` is only space/tab/CR/LF; NEL and LS are not whitespace inside a declaration.
    fn trim_s(s: &str) -> &str {
        s.trim_start_matches(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: dd6abdfbb3bb.")]
            [' ', '\t', '\r', '\n'],
        )
    }
    let mut rest = body;
    // Optional VersionInfo must come first.
    let after_ws = trim_s(rest);
    let had_leading_ws = after_ws.len() < rest.len();
    if let Some(v) = after_ws.strip_prefix("version") {
        if !had_leading_ws {
            return Err("text declaration missing whitespace before version");
        }
        let value_end = pseudo_attr_value_end(v).ok_or("malformed version in text declaration")?;
        rest = &v[value_end..];
    }
    // EncodingDecl is required and comes next.
    let after_ws = trim_s(rest);
    let had_ws = after_ws.len() < rest.len();
    let Some(e) = after_ws.strip_prefix("encoding") else {
        return Err("text declaration requires an encoding");
    };
    if !had_ws {
        return Err("text declaration missing whitespace before encoding");
    }
    let value_end = pseudo_attr_value_end(e).ok_or("malformed encoding in text declaration")?;
    rest = &e[value_end..];
    // Nothing but trailing whitespace may follow (no standalone, no extra pseudo-attrs).
    if !trim_s(rest).is_empty() {
        return Err("unexpected content in text declaration");
    }
    Ok(())
}

/// Given the text immediately after a pseudo-attribute name, consume ` Eq ('"' … '"' | "'" …
/// "'")` and return the offset (within `after_name`) just past the closing quote.
fn pseudo_attr_value_end(after_name: &str) -> Option<usize> {
    let b = after_name.as_bytes();
    let mut idx = 0;
    while idx < b.len() && b[idx].is_ascii_whitespace() {
        // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The pseudo-attribute scanner must consume whitespace before equals.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
        advance(
            &mut idx,
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero separator stride repeats the same whitespace.")]
            1,
        );
    }
    if b.get(idx) != Some(&b'=') {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
        return None;
    }
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance_after_equals returns unit and default_after retains its cursor update.")]
    advance_after_equals(&mut idx);
    while idx < b.len() && b[idx].is_ascii_whitespace() {
        // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The pseudo-attribute scanner must consume whitespace after equals.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
        advance(
            &mut idx,
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero separator stride repeats the same whitespace.")]
            1,
        );
    }
    let (_, consumed) = read_quoted_literal(after_name, idx)?;
    Some(consumed)
}

/// The version declared in a leading text/XML declaration, if any: `Some(true)` for 1.1,
/// `Some(false)` for 1.0, `None` when there is no text declaration or no version pseudo-attr.
pub(super) fn text_declaration_is_11(text: &str) -> Option<bool> {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = trimmed.strip_prefix("<?xml")?;
    if !rest.starts_with(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The pattern matches any whitespace member independently of array order.")]
        [' ', '\t', '\r', '\n'],
    ) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option<T>::default() is None, exactly the replaced return value; no side effects are removed. Campaign: 2fea72a7db73.")]
        None;
    }
    let body = rest.split_once("?>")?.0;
    let vpos = body.find("version")?;
    let after = body[vpos + "version".len()..].trim_start();
    let after = after.strip_prefix('=')?.trim_start();
    let (value, _) = read_quoted_literal(after, 0)?;
    Some(value == "1.1")
}

/// Read a quoted string literal (`"…"` or `'…'`) starting at byte offset `at` in `text`,
/// returning its interior and the offset just past the closing quote.
pub(super) fn read_quoted_literal(text: &str, at: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let quote = *bytes.get(at)?;
    if quote != b'"' && quote != b'\'' {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
        return None;
    }
    let start = at + 1;
    let mut e = start;
    while e < bytes.len() && bytes[e] != quote {
        // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The quoted literal scanner must consume every byte before its closing quote.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
        advance(
            &mut e,
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero quoted-literal stride repeats the same byte.")]
            1,
        );
    }
    if e >= bytes.len() {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
        return None;
    }
    Some((&text[start..e], e + 1))
}

/// Byte length of the first character of `s`, or 0 if empty.
pub(super) fn first_char_len(s: &str) -> usize {
    s.chars().next().map_or(0, char::len_utf8)
}

/// Split a `QName` (already known to be a valid XML `Name`, e.g. from `read_name`) into an
/// optional prefix and a local part, verifying the namespace `NCName` structure only. The
/// surrounding `Name` guarantees every character is a `NameChar` and the first is a
/// `NameStartChar`, so the only extra checks are: exactly one colon, non-empty parts, and a
/// local part that itself begins with a `NameStartChar`.
pub(super) fn split_qname(name: &str) -> Option<(Option<&str>, &str)> {
    split_qname_validated(name)
}

pub(super) fn needs_line_normalization(s: &str, doc_is_11: bool) -> bool {
    s.contains('\r')
        || (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "For XML 1.1 this can only request a normalization pass for text with no XML 1.1 line characters; that pass preserves all bytes. Campaign: 8f67a6a9be9f.")]
            doc_is_11 && needs_xml11_line_normalization(s)
        )
}

pub(super) fn needs_xml11_line_normalization(s: &str) -> bool {
    s.contains(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This array is a character-membership pattern for trimming/searching/contains, not an ordered parser; reversing it changes neither membership nor the selected input position. Campaign: 4630a614d31e.")]
        ['\u{85}', '\u{2028}'],
    )
}

/// Collapse tokenized (non-`CDATA`) attribute-value whitespace: discard leading and
/// trailing space (#x20) characters and replace runs of spaces with a single space. Only
/// #x20 is affected; other whitespace (e.g. from character references) is preserved.
pub(super) fn collapse_spaces(s: &str) -> String {
    collapse_ascii_spaces(s)
}

/// [`collapse_spaces`], or `None` when `s` is already collapsed and would come back unchanged.
pub(super) fn collapse_spaces_if_changed(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let collapsed = bytes.first() != Some(&b' ')
        && bytes.last() != Some(&b' ')
        && !bytes.windows(2).any(|pair| pair == b"  ");
    (!collapsed).then(|| collapse_spaces(s))
}

pub(super) fn normalize_line_endings(s: &str, doc_is_11: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars_iter = s.chars().peekable();
    while let Some(c) = chars_iter.next() {
        if c == '\r' {
            if matches!(chars_iter.peek(), Some('\n'))
                || (doc_is_11 && matches!(chars_iter.peek(), Some('\u{85}')))
            {
                chars_iter.next();
            }
            out.push('\n');
        } else if doc_is_11 && is_xml11_line_ending(c) {
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn is_xml11_line_ending(c: char) -> bool {
    matches!(c, '\u{85}' | '\u{2028}')
}

pub(super) fn attr_value(body: &str, key: &str) -> Option<String> {
    let idx = body.find(key)?;
    let after = body[idx + key.len()..].trim_start();
    let after = after.strip_prefix('=')?.trim_start();
    let quote = after.chars().next()?;
    if quote != '"' && quote != '\'' {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option<T>::default() is None, exactly the replaced return value; no side effects are removed. Campaign: 12c69adb7bdc.")]
        None;
    }
    let inner = &after[1..];
    let close = inner.find(quote)?;
    Some(inner[..close].into())
}

/// Strictly parse the body of an XML declaration - the text between `<?xml` and `?>`,
/// with the leading `xml` already consumed. Enforces the `XMLDecl` grammar (productions
/// [23]-[32], [80]-[81]): required whitespace, `version` before `encoding` before
/// `standalone`, the `VersionNum`/`EncName` character classes, and `yes`/`no` for
/// `standalone`. Returns `Err(())` for any violation.
pub(super) fn parse_xml_decl(body: &str) -> result::Result<Declaration, ()> {
    let b = body.as_bytes();
    let mut i = 0usize;

    // VersionInfo ::= S 'version' Eq ("'" VersionNum "'" | '"' VersionNum '"')
    if !decl_skip_ws(b, &mut i) {
        return Err(());
    }
    decl_expect(b, &mut i, "version")?;
    decl_eat_eq(b, &mut i)?;
    let version = decl_eat_quoted(body, b, &mut i)?;
    // VersionNum ::= '1.' [0-9]+
    let ok_version = version
        .strip_prefix("1.")
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()));
    if !ok_version {
        return Err(());
    }

    let mut encoding = None;
    let mut standalone = None;

    // Whitespace is required before each subsequent pseudo-attribute.
    let mut had_ws = decl_skip_ws(b, &mut i);
    if body[i..].starts_with("encoding") {
        if !had_ws {
            return Err(());
        }
        i += "encoding".len();
        decl_eat_eq(b, &mut i)?;
        let value = decl_eat_quoted(body, b, &mut i)?;
        // EncName ::= [A-Za-z] ([A-Za-z0-9._] | '-')*
        let mut cs = value.chars();
        let ok = matches!(cs.next(), Some(c) if c.is_ascii_alphabetic())
            && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !ok {
            return Err(());
        }
        encoding = Some(value);
        had_ws = decl_skip_ws(b, &mut i);
    }

    if body[i..].starts_with("standalone") {
        if !had_ws {
            return Err(());
        }
        i += "standalone".len();
        decl_eat_eq(b, &mut i)?;
        let value = decl_eat_quoted(body, b, &mut i)?;
        if value != "yes" && value != "no" {
            return Err(());
        }
        standalone = Some(value == "yes");
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The whitespace-presence bool is discarded here; default_after retains the cursor advancement.")]
        decl_skip_ws(b, &mut i);
    }

    if i != b.len() {
        return Err(());
    }
    Ok(Declaration {
        version: Some(version),
        encoding,
        standalone,
    })
}

fn decl_skip_ws(b: &[u8], i: &mut usize) -> bool {
    let start = *i;
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\r' | b'\n') {
        // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still executes, retaining cursor advancement; its discarded unit return is replaced with the identical unit Default. Campaign: c17d5d5b1cd1.")]
        advance(i, 1);
    }
    *i > start
}

/// `id` with each run of whitespace replaced by one space and the leading and trailing
/// whitespace removed, as XML 1.0 §4.2.2 requires before a public identifier is matched.
pub(super) fn normalize_public_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for part in id
        .split(chars::is_whitespace)
        .filter(|part| !part.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// `PubidChar ::= #x20 | #xD | #xA | [a-zA-Z0-9] | [-'()+,./:=?;!*#@$_%]` (XML §2.3 [13]).
pub(super) fn is_pubid_char(b: u8) -> bool {
    matches!(b,
        b' ' | b'\r' | b'\n'
        | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
        | b'-' | b'\'' | b'(' | b')' | b'+' | b',' | b'.' | b'/' | b':'
        | b'=' | b'?' | b';' | b'!' | b'*' | b'#' | b'@' | b'$' | b'_' | b'%')
}

fn decl_expect(b: &[u8], i: &mut usize, word: &str) -> result::Result<(), ()> {
    if b[*i..].starts_with(word.as_bytes()) {
        *i += word.len();
        Ok(())
    } else {
        Err(())
    }
}

/// `Eq ::= S? '=' S?`
fn decl_eat_eq(b: &[u8], i: &mut usize) -> result::Result<(), ()> {
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still executes, retaining cursor advancement; its discarded unit return is replaced with the identical unit Default. Campaign: 4dee65d25459.")]
    decl_skip_ws(b, i);
    if *i < b.len() && b[*i] == b'=' {
        *i += 1;
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still executes, retaining cursor advancement; its discarded unit return is replaced with the identical unit Default. Campaign: 5aa89def2700.")]
        decl_skip_ws(b, i);
        Ok(())
    } else {
        Err(())
    }
}

/// Consume a single- or double-quoted value and return its (unvalidated) contents.
fn decl_eat_quoted(body: &str, b: &[u8], i: &mut usize) -> result::Result<String, ()> {
    if *i >= b.len() || (b[*i] != b'"' && b[*i] != b'\'') {
        return Err(());
    }
    let quote = b[*i];
    *i += 1;
    let start = *i;
    while *i < b.len() && b[*i] != quote {
        // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The declaration literal scanner must consume bytes before the quote.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
        advance(
            i,
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero declaration-literal stride repeats the same byte.")]
            1,
        );
    }
    if *i >= b.len() {
        return Err(());
    }
    let value = String::from(&body[start..*i]);
    *i += 1; // closing quote
    Ok(value)
}

type PeInstanceId = usize;
const COMMENT_END: &str = "-->";
const PI_END: &str = "?>";
const CONDITIONAL_OPEN: &str = "<![";
const CONDITIONAL_CLOSE: &str = "]]>";

/// Enforce the "PE Between Declarations" / "Proper Declaration/PE Nesting" constraint (§2.8,
/// production 28a): a comment, PI, or markup declaration must not straddle a parameter-entity
/// boundary. Boundaries are marked with U+0001 sentinels by the external-subset expander; a
/// declaration/comment/PI span that contains an odd number of sentinels crosses a boundary.
pub(super) fn check_pe_nesting(text: &str, validating: bool) -> result::Result<(), &'static str> {
    // U+0001 / U+0002 mark the start/end of a parameter-entity substitution. Track the
    // markup-declaration nesting depth so we can distinguish two situations:
    //   * A PE referenced at DeclSep position (depth 0, between declarations) whose
    //     replacement leaves a declaration unclosed — WFC: PE Between Declarations (28a).
    //   * A PE referenced inside a declaration (depth >= 1) — that is only VC: Proper
    //     Declaration/PE Nesting, enforced when `validating` (a parenthesized group's opening and
    //     closing parens, and a declaration's `<!` and `>`, must lie in the same PE replacement).
    // A comment or PI must additionally lie entirely within a single PE replacement.
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_declaration = false;
    let mut pe_entry: Vec<bool> = Vec::new();
    // A unique instance id per PE substitution, so "same PE" means the same replacement text (not
    // merely the same nesting depth): the innermost containing PE id at the current declaration's
    // `<!` and at each open parenthesis, checked at the matching `>` / `)`.
    let mut pe_counter: PeInstanceId = Default::default();
    let mut pe_id_stack: Vec<PeInstanceId> = Vec::new();
    let mut decl_pe_id: PeInstanceId = Default::default();
    let mut paren_pe_id: Vec<PeInstanceId> = Vec::new();
    while i < bytes.len() {
        let rest = &text[i..];
        let b = { byte_at(bytes, &i) };
        if b == 1 {
            pe_entry.push(in_declaration);
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_pe_id(&mut pe_counter);
            pe_id_stack.push(pe_counter);
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if b == 2 {
            pe_id_stack.pop();
            if let Some(entry) = pe_entry.pop()
                && !entry
                && in_declaration
            {
                return Err("parameter entity in DeclSep must contain complete declarations");
            }
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if rest.starts_with("<!--") {
            let comment = terminated_body(rest, COMMENT_END, "unterminated comment in DTD")?;
            if contains_pe_marker(comment) {
                return Err("comment spans a parameter-entity boundary");
            }
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_after_body(&mut i, comment, COMMENT_END);
        } else if rest.starts_with("<?") {
            let pi = terminated_body(rest, PI_END, "unterminated PI in DTD")?;
            if contains_pe_marker(pi) {
                return Err("PI spans a parameter-entity boundary");
            }
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_after_body(&mut i, pi, PI_END);
        } else if rest.starts_with("<!") {
            in_declaration = true;
            decl_pe_id = pe_id_stack.last().copied().unwrap_or(0);
            paren_pe_id.clear();
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_markup_open(&mut i);
        } else if in_declaration && (b == b'"' || b == b'\'') {
            let close = rest[1..]
                .find(b as char)
                .ok_or("unterminated literal in DTD")?;
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1 + close + 1);
        } else if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "A parenthesis recorded outside a declaration is never popped there; the next declaration clears the parenthesis stack before any nesting validation.")]
        in_declaration && b == b'(' {
            paren_pe_id.push(pe_id_stack.last().copied().unwrap_or(0));
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if in_declaration && b == b')' {
            if validating
                && let Some(open) = paren_pe_id.pop()
                && open != pe_id_stack.last().copied().unwrap_or(0)
            {
                return Err("a parenthesized group spans a parameter-entity boundary");
            }
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if in_declaration && b == b'>' {
            if validating && pe_id_stack.last().copied().unwrap_or(0) != decl_pe_id {
                return Err("a declaration spans a parameter-entity boundary");
            }
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            finish_declaration(&mut in_declaration);
            i += 1;
            debug_assert!(i > 0 && bytes[i - 1] == b'>', "a declaration ends at '>'");
        } else {
            // #[gamma::skip(call.replace_with_default, expr.decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(
                &mut i,
                // #[gamma::skip(call_result.default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                first_char_len(rest),
            );
            // #[gamma::skip(call_result.default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The preceding scalar step always advances; removing this plain-byte shortcut visits the same bytes individually.")]
            i +=
                // #[gamma::skip(call.replace_with_default, tag = "equivalent", reason = "Returning zero disables only the plain-byte shortcut; the preceding scalar step still consumes each byte.")]
                plain_pe_nesting_run(&bytes[i..]);
        }
    }
    Ok(())
}

/// Count the leading bytes that [`check_pe_nesting`] passes over one at a time: everything but
/// the PE markers and the ASCII delimiters it tracks. Those delimiters are all ASCII, so the
/// count always ends on a character boundary.
// #[gamma::skip(fn_value.zero, tag = "equivalent", reason = "Zero disables a plain-byte shortcut after a mandatory scalar step. Adding one only overshoots the final all-plain suffix, after which the enclosing loop terminates without reading again. Campaign: 4b051200cb6e.")]
fn plain_pe_nesting_run(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .position(|&byte| matches!(byte, 1 | 2 | b'<' | b'"' | b'\'' | b'(' | b')' | b'>'))
        .unwrap_or(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Zero disables a plain-byte shortcut after a mandatory scalar step. Adding one only overshoots the final all-plain suffix, after which the enclosing loop terminates without reading again. Campaign: afa3e3c6a3e3.")]
            bytes.len(),
        )
}

/// Enforce the Proper Conditional Section/PE Nesting VC (§3.4): if any of a conditional
/// section's terminal markers (`<![`, the `[` after the keyword, or `]]>`) lies within a
/// parameter-entity replacement, all of them must lie within the *same* replacement.
///
/// Runs on the marker-annotated external-subset text (U+0001/U+0002 delimit each PE
/// substitution) before conditional sections are resolved. Comments, PIs, and markup
/// declarations are skipped (their content is not conditional-section markup) while still
/// accounting for the PE markers inside them, so the nesting stack stays balanced.
#[expect(
    clippy::too_many_lines,
    reason = "single-pass conditional-section scanner handling INCLUDE/IGNORE and PE markers"
)]
pub(super) fn check_conditional_pe_nesting(text: &str) -> result::Result<(), &'static str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut pe_counter: PeInstanceId = Default::default();
    let mut pe_id_stack: Vec<PeInstanceId> = Vec::new();
    // The PE instance id recorded at each open conditional section's `<![`, checked at `]]>`.
    let mut cond_stack: Vec<PeInstanceId> = Vec::new();
    while i < bytes.len() {
        let rest = &text[i..];
        let b = { byte_at(bytes, &i) };
        if b == 1 {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_pe_id(&mut pe_counter);
            pe_id_stack.push(pe_counter);
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if b == 2 {
            pe_id_stack.pop();
            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, 1);
        } else if rest.starts_with("<!--") {
            let comment = terminated_body(rest, COMMENT_END, "unterminated comment in DTD")?;
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            skip_marker_region(
                &mut i,
                comment,
                COMMENT_END,
                &mut pe_counter,
                &mut pe_id_stack,
            );
        } else if rest.starts_with("<?") {
            let pi = terminated_body(rest, PI_END, "unterminated PI in DTD")?;
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            skip_marker_region(&mut i, pi, PI_END, &mut pe_counter, &mut pe_id_stack);
        } else if rest.starts_with(CONDITIONAL_OPEN) {
            let open_pe = pe_id_stack.last().copied().unwrap_or(0);
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(&mut i, CONDITIONAL_OPEN.len());
            i = skip_ws_and_pe_markers(text, i, &mut pe_counter, &mut pe_id_stack);
            let ignore = if text[i..].starts_with("INCLUDE") {
                i += 7;
                false
            } else if text[i..].starts_with("IGNORE") {
                i += 6;
                true
            } else {
                return Err("conditional section requires INCLUDE or IGNORE");
            };
            i = skip_ws_and_pe_markers(text, i, &mut pe_counter, &mut pe_id_stack);
            if bytes.get(i) != Some(&b'[') {
                return Err("malformed conditional section");
            }
            let bracket_pe = pe_id_stack.last().copied().unwrap_or(0);
            if open_pe != bracket_pe {
                return Err("conditional section spans a parameter-entity boundary");
            }
            i += 1;
            debug_assert!(
                i > 0 && bytes[i - 1] == b'[',
                "a conditional section body starts after '['"
            );
            if ignore {
                // An ignored section's contents are uninterpreted except for balanced `<![`
                // and `]]>` delimiters (§3.4); skip to the matching `]]>`, tracking PE markers.
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    let r = &text[i..];
                    match byte_at(bytes, &i) {
                        1 => {
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance_pe_id(&mut pe_counter);
                            pe_id_stack.push(pe_counter);
                            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance_marker(&mut i);
                        }
                        2 => {
                            pe_id_stack.pop();
                            // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance(&mut i, 1);
                        }
                        _ if r.starts_with(CONDITIONAL_OPEN) => {
                            depth += 1;
                            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance_conditional_open(&mut i);
                        }
                        _ if r.starts_with(CONDITIONAL_CLOSE) => {
                            depth -= 1;
                            if depth == 0 && open_pe != pe_id_stack.last().copied().unwrap_or(0) {
                                return Err(
                                    "conditional section spans a parameter-entity boundary",
                                );
                            }
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance_conditional_close(&mut i);
                        }
                        _ =>
                        // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                        {
                            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The ignored conditional-section cursor must advance.")]
                            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                            advance(
                                &mut i,
                                // #[gamma::skip(call.replace_with_default, call_result.default, expr.decrement, tag = "timeout", reason = "Zero-width advance prevents ignored conditional-section scanning from progressing.")]
                                first_char_len(r),
                            );
                        }
                    }
                }
                if depth != 0 {
                    return Err("unterminated conditional section");
                }
            } else {
                cond_stack.push(open_pe);
            }
        } else if rest.starts_with(CONDITIONAL_CLOSE) {
            if let Some(open_pe) = cond_stack.pop()
                && open_pe != pe_id_stack.last().copied().unwrap_or(0)
            {
                return Err("conditional section spans a parameter-entity boundary");
            }
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance_conditional_close(&mut i);
        } else if rest.starts_with("<!") {
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            skip_markup_declaration(text, &mut i, &mut pe_counter, &mut pe_id_stack);
        } else {
            // #[gamma::skip(call.replace_with_default, expr.decrement, stmt.delete_call, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
            advance(
                &mut i,
                // #[gamma::skip(call_result.default, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                first_char_len(rest),
            );
        }
    }
    Ok(())
}

/// Advance the PE-instance stack for every U+0001/U+0002 marker in `seg` (used when a region is
/// skipped wholesale so the nesting stack tracked by [`check_conditional_pe_nesting`] stays
/// balanced).
fn apply_pe_markers(seg: &str, counter: &mut PeInstanceId, stack: &mut Vec<PeInstanceId>) {
    for b in seg.bytes() {
        if b == 1 {
            *counter += 1;
            stack.push(*counter);
        } else if b == 2 {
            stack.pop();
        }
    }
}

fn advance_pe_id(counter: &mut PeInstanceId) {
    *counter = counter.saturating_add(
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only opaque PE identity spacing changes from one to two; identities remain distinct because there are at most isize::MAX marker bytes in the source string. Campaign: 53d653f0e203.")]
        usize::from(true),
    );
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
fn advance_markup_open(cursor: &mut usize) {
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, literal.str_to_empty, tag = "timeout", reason = "Skipping the markup opener must advance the cursor.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:88d118401811 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(
        cursor,
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:a879725852b5 Decrementing the delimiter advance only rescans its final ASCII bracket, greater-than, or exclamation byte. None begins a PE marker or a new recognized delimiter, so the surrounding scanner consumes it without changing nesting, quotes, or output.")]
        "<!".len(),
    );
}

fn finish_declaration(in_declaration: &mut bool) {
    *in_declaration =
    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec10:693861864032 The assignment already stores false, which is bool::default().")]
    false;
}
// #[gamma::skip(fn_value.unit, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
fn advance_marker(cursor: &mut usize) {
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, literal.int_decrement, tag = "outofmem", reason = "The recorded mutations repeat the same parameter-entity marker without consuming it.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:b845bf0d5d59 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(cursor, 1);
}

fn advance_after_equals(cursor: &mut usize) {
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still executes, retaining cursor advancement; its discarded unit return is replaced with the identical unit Default. Campaign: 5ef799eb8bbb.")]
    advance(cursor, 1);
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Skipping a markup declaration must advance the caller cursor before its next iteration.")]
fn skip_markup_declaration(
    text: &str,
    cursor: &mut usize,
    counter: &mut PeInstanceId,
    stack: &mut Vec<PeInstanceId>,
) {
    let start = *cursor;
    let declaration = &text[start..];
    let bytes = declaration.as_bytes();
    let mut scan =
    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "None and Option::default are identical. Scanning at zero only revisits the verified opener; scanning at five still starts within every legal ELEMENT, ATTLIST, ENTITY or NOTATION keyword, before any quote or terminator. Campaign: 2012399df828 64c2cd7ab1c2.")]
    "<!".len();
    let mut quote: Option<u8> = None;
    let end = loop {
        match bytes.get(scan) {
            // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            None => break bytes.len(),
            Some(&byte) => {
                match quote {
                    Some(delimiter) if byte == delimiter => {
                        quote =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "None and Option::default are identical. Scanning at zero only revisits the verified opener; scanning at five still starts within every legal ELEMENT, ATTLIST, ENTITY or NOTATION keyword, before any quote or terminator. Campaign: 338b8759a666.")]
                    None;
                    }
                    None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                    None if byte == b'>' => {
                        // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "A zero declaration length leaves the caller at the same markup opener.")]
                        break scan.saturating_add(usize::from(true));
                    }
                    _ => {}
                }
                // #[gamma::skip(stmt.delete_call, call.replace_with_default, literal.int_decrement, tag = "timeout", reason = "The declaration scanner must consume a byte on each nonterminal iteration.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:295f4ba33911 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
                advance(&mut scan, 1);
            }
        }
    };
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:3c8e4e5497b1 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    apply_pe_markers(&declaration[..end], counter, stack);
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The caller must advance past the declaration before scanning again.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:5f111d83044d call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(cursor, end);
}

fn terminated_body<'a>(
    text: &'a str,
    terminator: &str,
    error: &'static str,
) -> result::Result<&'a str, &'static str> {
    let end = text.find(terminator).ok_or(error)?;
    Ok(text.split_at(end).0)
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
fn advance_after_body(cursor: &mut usize, body: &str, terminator: &str) {
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "The recorded mutants leave the cursor inside an already processed marker region.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:5faeef2fea6a call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(
        cursor,
        body.len().saturating_add(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:531e68774f0c Decrementing the delimiter advance only rescans its final ASCII bracket, greater-than, or exclamation byte. None begins a PE marker or a new recognized delimiter, so the surrounding scanner consumes it without changing nesting, quotes, or output.")]
            terminator.len(),
        ),
    );
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Skipping a marker region must advance the cursor and update parameter-entity nesting.")]
fn skip_marker_region(
    cursor: &mut usize,
    body: &str,
    terminator: &str,
    counter: &mut PeInstanceId,
    stack: &mut Vec<PeInstanceId>,
) {
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:f5dbf39b2d5b call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    apply_pe_markers(body, counter, stack);
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "A skipped marker region must advance to its end.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:423373895eb1 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance_after_body(cursor, body, terminator);
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
fn advance_conditional_open(cursor: &mut usize) {
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "A conditional section must advance past its opening marker.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:5c743d78678e call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(
        cursor,
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:37a6a6910a50 Decrementing the delimiter advance only rescans its final ASCII bracket, greater-than, or exclamation byte. None begins a PE marker or a new recognized delimiter, so the surrounding scanner consumes it without changing nesting, quotes, or output.")]
        CONDITIONAL_OPEN.len(),
    );
}
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
fn advance_conditional_close(cursor: &mut usize) {
    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "A conditional section must advance past its closing marker.")]
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec10:cc9b09403ec7 call_result.default still executes the call and retains all cursor/marker side effects; these calls return unit, whose default is exactly the same unit result.")]
    advance(
        cursor,
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:1be7c32b6745 Decrementing the delimiter advance only rescans its final ASCII bracket, greater-than, or exclamation byte. None begins a PE marker or a new recognized delimiter, so the surrounding scanner consumes it without changing nesting, quotes, or output.")]
        CONDITIONAL_CLOSE.len(),
    );
}

fn contains_pe_marker(text: &str) -> bool {
    text.bytes().any(|byte| byte == 1 || byte == 2)
}

/// Skip ASCII whitespace and PE markers starting at `i`, updating the PE-instance stack, and
/// return the offset of the next significant byte.
fn skip_ws_and_pe_markers(
    text: &str,
    mut i: usize,
    counter: &mut PeInstanceId,
    stack: &mut Vec<PeInstanceId>,
) -> usize {
    let bytes = text.as_bytes();
    while i < bytes.len() {
        match bytes[i] {
            1 => {
                *counter += 1;
                stack.push(*counter);
            }
            2 => {
                stack.pop();
            }
            c if c.is_ascii_whitespace() => {}
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            _ => break,
        }
        // #[gamma::skip(call.replace_with_default, literal.int_decrement, stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still executes, retaining cursor advancement; its discarded unit return is replaced with the identical unit Default. Campaign: 94567db88060.")]
        advance(&mut i, 1);
    }
    i
}

/// Resolve conditional sections in external-subset DTD text (after parameter-entity
/// expansion): `INCLUDE` sections are unwrapped (and their contents processed in turn) and
/// `IGNORE` sections are removed. Non-conditional text is copied verbatim, so text without a
/// `<![` is returned as it is.
///
/// Nested `INCLUDE` sections are handled with an explicit continuation stack rather than by
/// recursing, so a DTD nesting them thousands deep cannot overflow the native stack (an
/// uncatchable abort). It also removes the intermediate `String` the recursive form allocated
/// per level.
#[expect(
    clippy::items_after_statements,
    clippy::too_many_lines,
    reason = "the mutation-sensitive local helpers are kept next to the state machine that uses them"
)]
pub(super) fn process_conditional_sections(
    text: &str,
) -> result::Result<Cow<'_, str>, &'static str> {
    if !text.contains(CONDITIONAL_OPEN) {
        return Ok(Cow::Borrowed(text));
    }
    let original = text;
    let ends = ConditionalEnds::new(original);
    let mut out = String::with_capacity(text.len());
    // Offsets are absolute: the active section is `original[..end]` with the cursor inside it.
    // Each frame is an enclosing section's end and the offset at which to resume it once the
    // section currently being processed has been consumed.
    let mut resume: Vec<(usize, usize)> = Vec::new();
    let mut text = text;
    let mut i = 0;
    loop {
        while lt(
            i,
            // #[gamma::skip(expr.increment, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
            text.len(),
        ) {
            let bytes = text.as_bytes();
            // Comments, PIs, and markup declarations are copied verbatim; a `<![` inside them
            // (e.g. within an entity value) is not a conditional-section marker.
            if text[i..].starts_with("<!--") {
                // #[gamma::skip(call.replace_with_default, stmt.delete_assign, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                // #[gamma::skip(call_result.default, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                i = copy_through_terminator(&mut out, text, i, COMMENT_END);
            } else if text[i..].starts_with("<?") {
                // #[gamma::skip(call.replace_with_default, call_result.default, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "This mutation exceeded the run's time budget.")]
                i = copy_through_terminator(&mut out, text, i, PI_END);
            } else if text[i..].starts_with("<![") {
                let mut j = skip_conditional_separators(bytes, i + CONDITIONAL_OPEN.len());
                let include = if text[j..].starts_with("INCLUDE") {
                    j += 7;
                    true
                } else if text[j..].starts_with("IGNORE") {
                    j += 6;
                    false
                } else {
                    return Err("conditional section requires INCLUDE or IGNORE");
                };
                j = skip_conditional_separators(bytes, j);
                if bytes.get(j) != Some(&b'[') {
                    return Err("malformed conditional section");
                }
                let close = ends
                    .end_of(i)
                    .filter(|&close|
                        // #[gamma::skip(arith.add_to_sub, tag = "equivalent", reason = "ConditionalEnds pairs complete delimiters within their containing section, so this bound is always satisfied. A close follows the opener and keyword, so subtracting three cannot underflow.")]
                        close + CONDITIONAL_CLOSE.len() <= text.len())
                    .ok_or("unterminated conditional section")?;
                let after = close + CONDITIONAL_CLOSE.len();
                if include {
                    resume.push((text.len(), after));
                    text = &original[..close];
                    i = j + 1;
                } else {
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "An ignored conditional section must move to its closing delimiter before scanning again.")]
                    i = after;
                }
            } else if text[i..].starts_with("<!") {
                // A markup declaration: copy it verbatim to its closing `>`, honoring quoted
                // literals so a `>` inside an entity value does not end it early.
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The copied declaration must be consumed rather than copied repeatedly.")]
                i =
                    // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "Replacing the declaration's next offset with zero repeats already copied markup.")]
                    copy_markup_declaration(&mut out, text, i);
            } else {
                let len =
                    // #[gamma::skip(call.replace_with_default, call_result.default, tag = "timeout", reason = "A zero character width copies no bytes and leaves the conditional scanner stationary.")]
                    first_char_len(&text[i..]);
                out.push_str(&text[i..i + len]);
                // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "The conditional scanner must consume each character after copying it.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "This call returns unit; default_after retains every side effect and replaces only ().")]
                advance(
                    &mut i,
                    // #[gamma::skip(expr.decrement, tag = "timeout", reason = "Decrementing a one-byte character width produces a zero stride.")]
                    len,
                );
            }
        }

        match resume.pop() {
            Some((end, at)) => {
                text = &original[..end];
                i = at;
            }
            None => return Ok(Cow::Owned(out)),
        }
    }
    // #[gamma::skip(fn_value.one, tag = "timeout", reason = "Returning a fixed offset repeats already copied conditional-section input.")]
    // #[gamma::skip(fn_value.zero, tag = "timeout", reason = "Returning zero repeats already copied conditional-section input.")]
    fn copy_through_terminator(
        out: &mut String,
        text: &str,
        start: usize,
        terminator: &str,
    ) -> usize {
        let remaining = &text[start..];
        let copied = if let Some((body, tail)) = remaining.split_once(terminator) {
            out.push_str(body);
            out.push_str(terminator);
            tail
        } else {
            out.push_str(remaining);
            ""
        };
        text.len().saturating_sub(copied.len())
    }

    fn skip_conditional_separators(bytes: &[u8], mut cursor: usize) -> usize {
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_whitespace() || bytes[cursor] == 1 || bytes[cursor] == 2)
        {
            // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "Conditional section separators must advance past whitespace and PE markers.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
            advance(
                &mut cursor,
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero conditional separator stride repeats the same marker.")]
                1,
            );
        }
        cursor
    }

    fn copy_markup_declaration(out: &mut String, text: &str, start: usize) -> usize {
        let bytes = text.as_bytes();
        let declaration = &bytes[start..];
        let mut scan =
            // #[gamma::skip(literal.str_to_empty, tag = "equivalent", reason = "Scanning the verified less-than and exclamation-mark opener again cannot find a quote or greater-than terminator.")]
            "<!".len();
        let mut quote: Option<u8> = None;
        let end = loop {
            match declaration.get(scan) {
                None =>
                // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "A zero declaration extent leaves the caller on the same unterminated declaration.")]
                {
                    break declaration.len();
                }
                Some(&byte) => {
                    match quote {
                        Some(delimiter) if byte == delimiter => {
                            quote =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Option::default is exactly None and clears the quote identically.")]
                            None;
                        }
                        None if byte == b'"' || byte == b'\'' => quote = Some(byte),
                        None if byte == b'>' =>
                        // #[gamma::skip(loop.break_value_default, tag = "timeout", reason = "A zero declaration extent leaves the caller on the same terminated declaration.")]
                        {
                            break scan.saturating_add(
                                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Leaving the terminator for the outer copying loop preserves it verbatim before scanning subsequent markup.")]
                                usize::from(
                                    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Leaving the terminator for the outer copying loop preserves it verbatim before scanning subsequent markup.")]
                                    true,
                                ),
                            );
                        }
                        _ => {}
                    }
                    // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "Copying markup must consume each byte before its unquoted terminator.")]
                    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
                    advance(
                        &mut scan,
                        // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero markup copy stride repeats the same byte.")]
                        1,
                    );
                }
            }
        };
        out.push_str(&text[start..start.saturating_add(end)]);
        start.saturating_add(end)
    }
}

#[cfg(test)]
#[expect(
    clippy::items_after_test_module,
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
mod tests {
    use alloc::format;

    #[test]
    fn dec10_nested_ignored_sections_preserve_unicode_boundaries_and_pe_nesting() {
        assert!(super::check_conditional_pe_nesting("<![IGNORE[<![é]]>]]>").is_ok());
        assert!(super::check_conditional_pe_nesting("<![IGNORE[<![\u{1}body]]>]]>\u{2}").is_err());
    }

    #[test]
    fn interrupted_campaign_quoted_markup_keeps_internal_delimiters_and_parameter_markers() {
        let declaration = "<!ENTITY e \"> <![IGNORE[\">";
        assert_eq!(super::check_conditional_pe_nesting(declaration), Ok(()));
        let copied_declaration = "<!ENTITY e \"> <![IGNORE[bad]]>\">";
        let conditional = format!("<![INCLUDE[{copied_declaration}]]>");
        assert_eq!(
            super::process_conditional_sections(&conditional)
                .unwrap()
                .as_ref(),
            copied_declaration
        );
        let mut cursor = 0;
        let mut counter = 0;
        let mut stack = Vec::new();
        super::skip_markup_declaration(declaration, &mut cursor, &mut counter, &mut stack);
        assert_eq!(cursor, declaration.len());
        super::apply_pe_markers("\u{1}\u{1}\u{2}", &mut counter, &mut stack);
        assert_eq!(counter, 2);
        assert_eq!(stack, [1]);
    }

    #[test]
    fn interrupted_campaign_optional_attribute_and_version_scans_reject_incomplete_values() {
        for body in [
            "version",
            "version ",
            "version=",
            "version='",
            "version='1.1",
        ] {
            assert_eq!(super::attr_value(body, "version"), None, "{body:?}");
        }
        for text in ["<?xml version '1.1'?>", "<?xml version='1.1?>"] {
            assert_eq!(super::text_declaration_is_11(text), None, "{text}");
        }
        for leading in ['\t', '\r', '\n'] {
            let declaration = format!("<?xml{leading}encoding='UTF-8'?>payload");
            assert_eq!(super::strip_text_declaration(&declaration), Ok("payload"));
            let trailing = format!("<?xml encoding='UTF-8'{leading}?>payload");
            assert_eq!(super::strip_text_declaration(&trailing), Ok("payload"));
        }
    }

    #[test]
    fn interrupted_campaign_space_normalization_detects_each_changed_edge() {
        for (text, expected) in [(" left", "left"), ("right ", "right"), (" both ", "both")] {
            assert_eq!(
                super::collapse_spaces_if_changed(text).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(super::collapse_spaces_if_changed("already normal"), None);
    }

    #[test]
    fn campaign_declaration_whitespace_bom_quotes_and_xml10_nel_are_exact() {
        for whitespace in [' ', '\t', '\r', '\n'] {
            let declaration = format!("<?xml{whitespace}version='1.1'?>");
            assert_eq!(super::text_declaration_is_11(&declaration), Some(true));
            assert_eq!(
                super::text_declaration_is_11(&format!("\u{feff}{declaration}")),
                Some(true)
            );
        }
        for quote in ['"', '\''] {
            let text = format!("{quote}a>b{quote}");
            assert_eq!(super::read_quoted_literal(&text, 0), Some(("a>b", 5)));
        }
        assert_eq!(super::read_quoted_literal("\0value\0", 0), None);
        assert_eq!(
            super::normalize_line_endings("a\r\u{85}b", false),
            "a\n\u{85}b"
        );
        assert_eq!(super::normalize_line_endings("a\r\u{85}b", true), "a\nb");
        for declaration in [
            "<!ENTITY e \"x>y\">",
            "<!ENTITY e \"<![IGNORE[x]]>\">",
            "<!ELEMENT r EMPTY>",
        ] {
            let text = format!("{declaration}<![INCLUDE[<!ELEMENT s EMPTY>]]>");
            assert_eq!(
                super::process_conditional_sections(&text).unwrap().as_ref(),
                format!("{declaration}<!ELEMENT s EMPTY>")
            );
        }
    }
    use super::*;

    #[test]
    fn campaign_adjacent_ignore_openers_are_balanced_individually() {
        let text = "<![IGNORE[<![<![]]>]]>]]>tail";
        assert_eq!(process_conditional_sections(text).unwrap().as_ref(), "tail");
        let declaration = "<!'xx><![IGNORE[quoted]]>'>";
        let text = format!("{declaration}<![IGNORE[hidden]]>tail");
        assert_eq!(
            process_conditional_sections(&text).unwrap().as_ref(),
            format!("{declaration}tail")
        );
    }

    #[test]
    fn campaign_pe_nesting_checks_only_declaration_and_outer_ignore_boundaries() {
        for text in [
            "'outside",
            "\"outside",
            "(\u{1})\u{2}",
            "<!ELEMENT r (>\u{1})\u{2}",
            "\u{1}>\u{2}",
        ] {
            assert_eq!(check_pe_nesting(text, true), Ok(()), "{text:?}");
        }
        assert_eq!(
            check_conditional_pe_nesting("<![IGNORE[<![nested[\u{1}]]>\u{2}]]>"),
            Ok(()),
        );
        assert_eq!(
            check_conditional_pe_nesting("<![IGNORE[\u{1}]]>\u{2}"),
            Err("conditional section spans a parameter-entity boundary"),
        );
    }

    #[test]
    fn advance_line_column_matches_byte_steps_across_word_boundaries() {
        let pieces: [&[u8]; 8] = [
            b"a",
            b"\r",
            b"\n",
            b"\r\n",
            "\u{e9}".as_bytes(),
            "\u{20ac}".as_bytes(),
            b"bcdefgh",
            b" ",
        ];
        let mut seed = 0x9e37_79b9_u32;
        for _ in 0..5_000 {
            let mut bytes = Vec::new();
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            for _ in 0..(seed >> 16) % 40 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                bytes.extend_from_slice(pieces[(seed >> 16) as usize % pieces.len()]);
            }
            for prev in *b"x\r" {
                let (line, column, _) = advance_line_column_bytes((3, 5, prev), &bytes);
                assert_eq!(
                    advance_line_column(3, 5, prev, &bytes),
                    (line, column),
                    "{bytes:?}"
                );
            }
        }
        assert_eq!(
            advance_line_column(1, u32::MAX - 3, 0, b"abcdefghij"),
            (1, u32::MAX)
        );
        assert_eq!(advance_line_column(1, 1, b'\r', b"\nabcdefgh\n"), (2, 1));
        assert_eq!(
            advance_line_column(1, 1, b'x', b"abcdefgh\nabcdefgh"),
            (2, 9)
        );
    }

    #[test]
    fn mutation_guard_primitives_preserve_boolean_and_width_contracts() {
        assert!(!both(true, false));
        assert!(!both(false, true));
        assert!(both(true, true));
        assert!(!not(true));
        assert!(not(false));
        assert_eq!(first_char_len(""), 0);
        assert_eq!(first_char_len("a"), 1);
        assert_eq!(first_char_len("é"), 2);
    }

    #[test]
    fn pe_nesting_distinguishes_innermost_parameter_entity_instances() {
        assert!(check_pe_nesting("\u{1}\u{1}<!ELEMENT e EMPTY>\u{2}\u{2}", true).is_ok());
        assert!(check_pe_nesting("\u{1}<!ELEMENT e \u{1}(a)\u{2}>\u{2}", true).is_ok());
        assert!(check_conditional_pe_nesting("\u{1}\u{1}<![INCLUDE[]]>\u{2}\u{2}").is_ok());
        assert!(check_conditional_pe_nesting("\u{1}\u{1}<![IGNORE[x]]>\u{2}\u{2}").is_ok());

        assert!(check_pe_nesting("\u{1}<!ELEMENT e (\u{1}a)\u{2}>\u{2}", true).is_err());
        assert!(check_conditional_pe_nesting("\u{1}\u{1}<![INCLUDE[]]>\u{2}\u{2}x").is_ok());
    }

    #[test]
    fn pe_and_conditional_scanners_preserve_delimiters_and_marker_state() {
        for (text, expected) in [
            (
                "<!ELEMENT e (\u{1}a)>",
                "a parenthesized group spans a parameter-entity boundary",
            ),
            (
                "<!ELEMENT e EMPTY\u{1}>",
                "a declaration spans a parameter-entity boundary",
            ),
        ] {
            assert_eq!(check_pe_nesting(text, true), Err(expected));
        }

        for (text, expected) in [
            (
                "\u{1}<![INCLUDE\u{2}[x]]>",
                "conditional section spans a parameter-entity boundary",
            ),
            (
                "\u{1}<![IGNORE[\u{2}x]]>",
                "conditional section spans a parameter-entity boundary",
            ),
            (
                "<![INCLUDE[<![INCLUDE[\u{1}x]]>\u{2}]]>",
                "conditional section spans a parameter-entity boundary",
            ),
        ] {
            assert_eq!(check_conditional_pe_nesting(text), Err(expected));
        }

        for text in [
            "<![IGNORE[<![IGNORE[x]]>]]>",
            "<!--\u{1}\u{2}--><?pi \u{1}\u{2}?><![INCLUDE[x]]>",
            "<!ENTITY e '\u{1}\u{2}<![IGNORE[]]>'><![INCLUDE[x]]>",
        ] {
            assert!(check_conditional_pe_nesting(text).is_ok(), "{text:?}");
        }

        assert!(check_pe_nesting("\u{1}<!ELEMENT a (>\u{2}\u{1}<!ELEMENT b )>\u{2}", true).is_ok());
        assert_eq!(
            check_pe_nesting("<!\u{1}ELEMENT e (a\u{2})>", true),
            Err("a parenthesized group spans a parameter-entity boundary")
        );
    }

    #[test]
    fn text_declaration_errors_and_offsets_are_exact() {
        for (text, expected) in [
            ("<?xml encoding='utf-8'", "unterminated text declaration"),
            ("<?xml encoding='utf-8' <x?>", "malformed text declaration"),
        ] {
            assert_eq!(strip_text_declaration(text), Err(expected));
        }

        for (body, expected) in [
            (
                "version='1.0' encoding='utf-8'",
                "text declaration missing whitespace before version",
            ),
            (
                " version encoding='utf-8'",
                "malformed version in text declaration",
            ),
            (" ", "text declaration requires an encoding"),
            (
                "encoding='utf-8'",
                "text declaration missing whitespace before encoding",
            ),
            (" encoding=", "malformed encoding in text declaration"),
            (
                " encoding='utf-8' standalone='no'",
                "unexpected content in text declaration",
            ),
        ] {
            assert_eq!(validate_text_decl_body(body), Err(expected));
        }

        assert_eq!(
            strip_text_declaration("\u{feff}<?xml encoding='utf-8'?>payload"),
            Ok("payload")
        );
        assert_eq!(
            strip_text_declaration("\u{feff}\u{feff}data"),
            Ok("\u{feff}data")
        );
        assert_eq!(
            strip_text_declaration("<?xml version='1.0' encoding='utf-8'?>x"),
            Ok("x")
        );
        assert_eq!(
            strip_text_declaration("<?xml encoding='utf-8'<?>"),
            Err("malformed text declaration")
        );
        assert_eq!(
            text_declaration_is_11("<?xml version='1.1' encoding='utf-8'?>"),
            Some(true)
        );
        assert_eq!(
            text_declaration_is_11("<?xml version='1.0' encoding='utf-8'?>"),
            Some(false)
        );
        assert_eq!(text_declaration_is_11("<?xml version='1.1'?>"), Some(true));
        assert_eq!(text_declaration_is_11("<?xmlversion='1.1'?>"), None);
        assert_eq!(read_quoted_literal("xx'abc'yy", 2), Some(("abc", 7)));
        assert_eq!(read_quoted_literal("xabcx", 0), None);
        assert_eq!(pseudo_attr_value_end("='x'"), Some(4));
        assert_eq!(pseudo_attr_value_end(" ='x'"), Some(5));
        assert_eq!(pseudo_attr_value_end("= 'x'"), Some(5));
        assert_eq!(pseudo_attr_value_end(" 'x'"), None);
        assert_eq!(pseudo_attr_value_end(" x'x'"), None);
    }

    #[test]
    fn declaration_parser_preserves_all_pseudo_attributes() {
        let declaration =
            parse_xml_decl(" version = '1.23' encoding = \"UTF-8\" standalone = 'yes' ").unwrap();
        assert_eq!(declaration.version.as_deref(), Some("1.23"));
        assert_eq!(declaration.encoding.as_deref(), Some("UTF-8"));
        assert_eq!(declaration.standalone, Some(true));

        let declaration = parse_xml_decl(" version='1.0' standalone='no'").unwrap();
        assert_eq!(declaration.version.as_deref(), Some("1.0"));
        assert_eq!(declaration.encoding, None);
        assert_eq!(declaration.standalone, Some(false));

        assert!(parse_xml_decl(" version='1.a2'").is_err());
        assert!(parse_xml_decl(" version='1.0' encoding='A!B'").is_err());
        assert!(parse_xml_decl(" versioX='1.0'").is_err());
        assert!(parse_xml_decl(" ='1.0'").is_err());

        let mut at_end = 0;
        assert_eq!(decl_eat_quoted("", b"", &mut at_end), Err(()));
    }

    #[test]
    fn parameter_entity_nesting_errors_are_exact() {
        for (text, validating, expected) in [
            (
                "\u{1}<!ELEMENT e EMPTY\u{2}>",
                false,
                "parameter entity in DeclSep must contain complete declarations",
            ),
            (
                "<!--\u{1}x-->",
                false,
                "comment spans a parameter-entity boundary",
            ),
            (
                "<?pi \u{1}?>",
                false,
                "PI spans a parameter-entity boundary",
            ),
            (
                "<!ELEMENT e (\u{1}a)\u{2}>",
                true,
                "a parenthesized group spans a parameter-entity boundary",
            ),
            (
                "\u{1}<!ELEMENT e EMPTY\u{2}>",
                true,
                "parameter entity in DeclSep must contain complete declarations",
            ),
            ("<!--", false, "unterminated comment in DTD"),
            ("<?pi", false, "unterminated PI in DTD"),
            (
                "<!ENTITY e 'unterminated",
                false,
                "unterminated literal in DTD",
            ),
        ] {
            assert_eq!(check_pe_nesting(text, validating), Err(expected));
        }
    }

    #[test]
    fn conditional_section_errors_and_results_are_exact() {
        for (text, expected) in [
            (
                "<![BOGUS[x]]>",
                "conditional section requires INCLUDE or IGNORE",
            ),
            ("<![INCLUDE x]]>", "malformed conditional section"),
            ("<![IGNORE[x", "unterminated conditional section"),
            (
                "\u{1}<![INCLUDE[\u{2}]]>",
                "conditional section spans a parameter-entity boundary",
            ),
            ("<!--", "unterminated comment in DTD"),
            ("<?pi", "unterminated PI in DTD"),
        ] {
            assert_eq!(check_conditional_pe_nesting(text), Err(expected));
        }

        assert_eq!(
            process_conditional_sections("a<![INCLUDE[b<![IGNORE[drop]]>c<![INCLUDE[d]]>e]]>f"),
            Ok(Cow::from("abcdef"))
        );
        assert_eq!(
            process_conditional_sections("a<!--x-->b<?pi?>c<!ENTITY e '>'>d<![IGNORE[z]]>"),
            Ok(Cow::from("a<!--x-->b<?pi?>c<!ENTITY e '>'>d"))
        );
        assert!(matches!(
            process_conditional_sections("<!ENTITY e 'x'>"),
            Ok(Cow::Borrowed("<!ENTITY e 'x'>"))
        ));
        for (text, expected) in [
            (
                "<![BOGUS[x]]>",
                "conditional section requires INCLUDE or IGNORE",
            ),
            ("<![INCLUDE x]]>", "malformed conditional section"),
            ("<![INCLUDE[x", "unterminated conditional section"),
        ] {
            assert_eq!(process_conditional_sections(text), Err(expected));
        }
    }

    #[test]
    fn conditional_copy_preserves_skipped_regions_and_include_continuations() {
        for text in [
            "A<!-- <! [ not markup ]> <![IGNORE[comment-drop]]> -->B",
            "A<?pi <![IGNORE[pi-drop]]> ?>B",
            "A<!ENTITY e 'x> <![IGNORE[declaration-drop]]>'>B",
            "A<!--unterminated <![",
            "A<?unterminated <![",
        ] {
            assert_eq!(process_conditional_sections(text), Ok(Cow::from(text)));
        }

        assert_eq!(
            process_conditional_sections("a<![\u{1}  INCLUDE \t\u{2}[b<![ \nINCLUDE  [c]]>d]]>e",),
            Ok(Cow::from("abcde"))
        );
        assert_eq!(
            process_conditional_sections(
                "a<![INCLUDE[<!--x--><?pi?><!ENTITY e '>'><!NOTATION n SYSTEM 'x>y'>b]]>c",
            ),
            Ok(Cow::from(
                "a<!--x--><?pi?><!ENTITY e '>'><!NOTATION n SYSTEM 'x>y'>bc",
            ))
        );
    }

    #[test]
    fn declaration_skip_primitives_preserve_marker_identity_and_quoted_boundaries() {
        for text in [
            "<!\u{1}ENTITY e 'x'\u{2}><![INCLUDE[x]]>",
            "<!ENTITY e '\u{1}x>y\u{2}'><![INCLUDE[x]]>",
            "\u{1}<!ENTITY e '\u{1}x>y\u{2}'>\u{2}<![INCLUDE[x]]>",
        ] {
            assert!(check_conditional_pe_nesting(text).is_ok(), "{text:?}");
        }

        assert_eq!(
            check_conditional_pe_nesting("<!ENTITY e '\u{1}x>y'> <![INCLUDE[\u{2}]]>"),
            Err("conditional section spans a parameter-entity boundary")
        );
    }

    #[test]
    fn private_helper_error_edges() {
        assert_eq!(
            strip_text_declaration("<?xml-stylesheet x?><r/>").unwrap(),
            "<?xml-stylesheet x?><r/>"
        );
        assert!(strip_text_declaration("<?xml encoding='utf-8'<r?>").is_err());
        assert_eq!(
            validate_text_decl_body(" version='1.0' encoding='utf-8'"),
            Ok(())
        );
        assert!(validate_text_decl_body("version='1.0' encoding='utf-8'").is_err());
        assert!(validate_text_decl_body(" version='1.0'encoding='utf-8'").is_err());
        assert!(validate_text_decl_body(" encoding='utf-8' standalone='no'").is_err());
        assert_eq!(text_declaration_is_11("<?xml-stylesheet?>"), None);
        assert_eq!(pseudo_attr_value_end(" \t= \n'x'"), Some(8));
        assert_eq!(pseudo_attr_value_end("   x"), None);
        assert_eq!(read_quoted_literal("x", 0), None);
        assert_eq!(read_quoted_literal("'x", 0), None);
        assert_eq!(split_qname("p:1"), None);
        assert!(check_pe_nesting("\u{1}<?pi\u{2}?>", false).is_err());
        assert_eq!(
            process_conditional_sections("<!BROKEN <![").unwrap(),
            "<!BROKEN <!["
        );
        assert_eq!(
            process_conditional_sections("<![IGNORE[\u{1}<not-markup/>\u{2}]]>").unwrap(),
            ""
        );
        assert!(check_conditional_pe_nesting("<![IGNORE[\u{1}<not-markup/>\u{2}]]>").is_ok());
        assert!(check_conditional_pe_nesting("\u{1}<![IGNORE[\u{2}]]>").is_err());
        assert!(check_conditional_pe_nesting("\u{1}<![INCLUDE[\u{2}]]>").is_err());
        assert!(check_conditional_pe_nesting("<![BOGUS[x]]>").is_err());
        assert!(check_conditional_pe_nesting("<![INCLUDE x]]>").is_err());
        assert!(check_conditional_pe_nesting("<![IGNORE[x").is_err());
        assert!(validate_text_decl_body(" ").is_err());
        assert_eq!(
            text_declaration_is_11("<?xml version = '1.1' encoding='utf-8'?>"),
            Some(true)
        );
        assert!(parse_xml_decl(" version='2.0'").is_err());
        assert!(parse_xml_decl(" version='1.0' encoding='1bad'").is_err());
        assert!(parse_xml_decl(" version='1.0' standalone='maybe'").is_err());
        assert!(parse_xml_decl(" version='1.0'standalone='yes'").is_err());
        assert!(parse_xml_decl(" version='1.0'x").is_err());
        let mut quoted_at = 0;
        assert!(decl_eat_quoted("'unterminated", b"'unterminated", &mut quoted_at).is_err());
        assert!(check_pe_nesting("<!ELEMENT e (\u{1}a)\u{2}>", true).is_err());
        assert!(process_conditional_sections("<![BOGUS[x]]>").is_err());
        assert!(process_conditional_sections("<![INCLUDE x]]>").is_err());
        assert!(process_conditional_sections("<![INCLUDE[x").is_err());
        assert!(process_conditional_sections("<![IGNORE[x").is_err());
    }

    #[test]
    fn pseudo_attribute_eq_scans_stop_at_input_end() {
        assert_eq!(pseudo_attr_value_end(" \t\r\n"), None);
        assert_eq!(pseudo_attr_value_end("= \t\r\n"), None);
    }

    #[test]
    fn line_normalization_predicates_are_precise() {
        assert!(!needs_line_normalization("plain", false));
        assert!(!needs_line_normalization("\u{85}", false));
        assert!(!needs_xml11_line_normalization("plain"));
        assert!(needs_line_normalization("\r", false));
        {
            assert!(needs_xml11_line_normalization("\u{85}"));
            assert!(needs_xml11_line_normalization("\u{2028}"));
            assert!(needs_line_normalization("\u{85}", true));
            assert!(is_xml11_line_ending('\u{85}'));
            assert!(is_xml11_line_ending('\u{2028}'));
            assert!(!is_xml11_line_ending('\n'));
        }
    }

    #[test]
    fn attribute_value_requires_and_accepts_matching_quotes() {
        assert_eq!(
            attr_value(" version = '1.1' encoding=\"utf-8\"", "version").as_deref(),
            Some("1.1")
        );
        assert_eq!(attr_value(" version = 1.1", "version"), None);
    }

    #[test]
    fn line_normalization_rewrites_only_line_endings() {
        assert_eq!(normalize_line_endings("\rX", true), "\nX");
        assert_eq!(normalize_line_endings("A", true), "A");
        assert_eq!(normalize_line_endings("\u{85}\u{2028}", true), "\n\n");
    }

    #[test]
    fn declaration_eq_requires_in_bounds_equals() {
        let mut i = 0;
        assert_eq!(decl_eat_eq(b"", &mut i), Err(()));
        assert_eq!(i, 0);

        let mut i = 0;
        assert_eq!(decl_eat_eq(b"x", &mut i), Err(()));
        assert_eq!(i, 0);
    }

    /// `VersionNum ::= '1.' [0-9]+` requires at least one digit after `1.`; a bare `"1."` must be
    /// rejected even though checking for at least one digit against an empty remainder would
    /// otherwise be vacuously true.
    #[test]
    fn xml_decl_version_requires_at_least_one_digit_after_1_dot() {
        assert!(parse_xml_decl(" version='1.'").is_err());
    }

    /// `decl_eat_quoted`'s opening-quote check `*i >= b.len() || (b[*i] != '"' && b[*i] != '\'')`
    /// must reject any in-bounds byte that is not `"` or `'`, so the function never starts reading
    /// a quoted literal delimited by a non-quote byte.
    #[test]
    fn decl_eat_quoted_rejects_non_quote_start_byte() {
        let mut i = 0;
        assert_eq!(decl_eat_quoted("xyx", b"xyx", &mut i), Err(()));
    }

    /// `check_pe_nesting`'s comment-skip advance `i += end + 3` must reflect the real "-->" length,
    /// scanning the comment body as one atomic unit even when it contains an embedded,
    /// unterminated `<?` look-alike.
    #[test]
    fn pe_nesting_comment_advance_reflects_its_own_length() {
        assert_eq!(
            check_pe_nesting("<!--<?Q--><!--UNTERMINATED", false),
            Err("unterminated comment in DTD")
        );
    }

    #[test]
    fn pe_nesting_skips_pi_before_later_declsep_error() {
        assert!(check_pe_nesting("xx<?pi?>\u{1}<!--x\u{2}-->", false).is_err());
    }

    #[test]
    fn pe_nesting_pi_advance_must_not_reprocess_inner_pe_close() {
        assert!(check_pe_nesting("\u{1}<?pi \u{1}x\u{2}?><!ELEMENT f EMPTY\u{2}>", false).is_err());
    }

    #[test]
    fn pe_nesting_pi_body_is_not_scanned_as_markup() {
        assert!(check_pe_nesting("<?pi <!-- not a comment ?>", false).is_ok());
    }

    #[test]
    fn pe_nesting_pi_advance_must_consume_nested_pi_like_text() {
        assert!(check_pe_nesting("<?pi <??>", false).is_ok());
    }

    #[test]
    fn pe_nesting_skips_literals_before_later_declsep_error() {
        assert!(check_pe_nesting("<!ENTITY ok '>'>\u{1}<!--x\u{2}-->", false).is_err());
    }

    #[test]
    fn pe_nesting_closing_paren_advances_to_later_boundary_error() {
        assert!(check_pe_nesting("<!ELEMENT e (a)>\u{1}<!--x\u{2}-->", true).is_err());
    }

    #[test]
    fn pe_nesting_decl_close_must_not_reprocess_inner_pe_close() {
        assert!(
            check_pe_nesting("\u{1}<!ENTITY e \u{1}x\u{2}><!ELEMENT f EMPTY\u{2}>", false,)
                .is_err()
        );
    }

    #[test]
    fn conditional_pi_marker_accounting_affects_later_section() {
        assert!(check_conditional_pe_nesting("<?pi \u{1}x\u{2}?> <![INCLUDE[\u{2}]]>").is_ok());
    }

    #[test]
    fn conditional_pi_body_is_not_scanned_as_section() {
        assert!(check_conditional_pe_nesting("<?pi <![BOGUS[ ?>").is_ok());
    }

    #[test]
    fn conditional_pi_advance_must_consume_nested_pi_like_text() {
        assert!(check_conditional_pe_nesting("<?pi <??>").is_ok());
    }

    #[test]
    fn conditional_pi_skip_reaches_later_pe_error() {
        assert!(check_conditional_pe_nesting("xx<?pi?>\u{1}<![INCLUDE[\u{2}]]>").is_err());
    }

    #[test]
    fn conditional_pi_advance_must_not_reprocess_inner_pe_close() {
        assert!(
            check_conditional_pe_nesting("\u{1}<?pi \u{1}x\u{2}?><![INCLUDE[\u{2}]]>").is_err()
        );
    }

    #[test]
    fn ignored_section_tracks_unclosed_inner_pe_marker() {
        assert!(check_conditional_pe_nesting("<![IGNORE[\u{1}]]>").is_err());
    }

    #[test]
    fn included_section_close_advances_to_later_error() {
        assert!(check_conditional_pe_nesting("<![INCLUDE[]]>\u{1}<![INCLUDE[\u{2}]]>").is_err());
    }

    #[test]
    fn conditional_open_bracket_must_not_reprocess_prior_pe_close() {
        assert!(check_conditional_pe_nesting("\u{1}<![INCLUDE \u{1} \u{2}[]]>\u{2}").is_ok());
    }

    #[test]
    fn conditional_decl_without_gt_is_skipped_to_end() {
        assert!(check_conditional_pe_nesting("x<!ENTITY e 'unterminated").is_ok());
    }

    #[test]
    fn conditional_decl_quotes_hide_section_markup() {
        assert!(check_conditional_pe_nesting("<!ENTITY e '><![BOGUS['>").is_ok());
    }

    #[test]
    fn conditional_decl_quotes_do_not_hide_later_section_error() {
        assert!(check_conditional_pe_nesting("<!ENTITY e '>'>\u{1}<![INCLUDE[\u{2}]]>").is_err());
    }

    #[test]
    fn skipped_decl_unclosed_pe_marker_affects_later_section() {
        assert!(check_conditional_pe_nesting("<!ENTITY e '\u{1}x'> <![INCLUDE[\u{2}]]>").is_err());
    }

    #[test]
    fn skipped_decl_balanced_pe_markers_leave_later_section_balanced() {
        assert!(
            check_conditional_pe_nesting("<!ENTITY e '\u{1}x\u{2}'> <![INCLUDE[\u{2}]]>").is_ok()
        );
    }

    /// `check_conditional_pe_nesting`'s comment-skip advance `advance(&mut i, end + 3)` must
    /// reflect the real "-->" length, mirroring [`pe_nesting_comment_advance_reflects_its_own_length`]
    /// above: an unterminated `<?` look-alike embedded in the comment causes an under- or
    /// over-advance to report a different error than treating the comment as one atomic unit.
    #[test]
    fn conditional_pe_nesting_comment_advance_reflects_its_own_length() {
        assert_eq!(
            check_conditional_pe_nesting("<!--<?Q--><!--UNTERMINATED"),
            Err("unterminated comment in DTD")
        );
    }

    /// `check_conditional_pe_nesting`'s comment handler feeds `apply_pe_markers` the same
    /// `end + 3` span used to advance the cursor. A PE-start marker (U+0001) inside the comment
    /// without its matching close must still be recorded on `pe_id_stack` (so a later conditional
    /// section that pops it can detect the PE-boundary crossing); an under/over-sized span would
    /// miss that marker and leave the later section wrongly balanced.
    #[test]
    fn conditional_pe_nesting_comment_records_unmatched_pe_marker() {
        assert_eq!(
            check_conditional_pe_nesting("<!--\u{1}X--><![INCLUDE[\u{2}]]>"),
            Err("conditional section spans a parameter-entity boundary")
        );
    }

    /// The ignored-section scan's loop guard `depth > 0` must stop the scan as soon as the
    /// section's own nesting returns to zero; a `>` -> `>=` mutation (always true for `usize`)
    /// would keep scanning as inert IGNORE content past the section's `]]>`, silently absorbing an
    /// unterminated comment that should instead be reported once conditional-section scanning
    /// resumes normal dispatch.
    #[test]
    fn ignored_section_scan_stops_as_soon_as_its_own_nesting_closes() {
        assert_eq!(
            check_conditional_pe_nesting("<![IGNORE[]]><!--UNTERMINATED"),
            Err("unterminated comment in DTD")
        );
    }

    /// The ignored-section scan's nested-`<![` arm (`depth += 1`) must track true nesting depth:
    /// weakening its guard to never match, or replacing `+=` with `-=`/`*=`, all leave `depth`
    /// stuck too low, so the *first* real `]]>` (instead of the matching one) ends the scan. The
    /// leftover `]]>`s then resume normal dispatch and hit an unterminated look-alike comment that
    /// a correctly nested scan would have skipped as inert IGNORE content.
    #[test]
    fn ignored_section_scan_tracks_nested_conditional_open_depth() {
        assert_eq!(
            check_conditional_pe_nesting("<![IGNORE[<![<![]]><!--Z]]>]]>"),
            Ok(())
        );
    }

    #[test]
    fn skip_ws_and_pe_markers_stops_at_end() {
        let mut counter = 0;
        let mut stack = Vec::new();
        assert_eq!(
            skip_ws_and_pe_markers(" \t\r\n", 0, &mut counter, &mut stack),
            4
        );
        assert_eq!(counter, 0);
        assert_eq!((stack).len(), 0);
    }

    #[test]
    fn near_u32_max_pe_id_does_not_alias_outside_pe() {
        let old_max = u32::MAX as PeInstanceId;
        let mut counter = old_max - 1;
        let mut stack = Vec::new();
        assert_eq!(
            skip_ws_and_pe_markers("\u{1}", 0, &mut counter, &mut stack),
            1
        );
        let first_pe = stack.last().copied().unwrap_or(0);
        assert_eq!(first_pe, old_max);
        assert_eq!(
            skip_ws_and_pe_markers("\u{2}\u{1}", 0, &mut counter, &mut stack),
            2
        );
        let current_pe = stack.last().copied().unwrap_or(0);
        assert_ne!(current_pe, first_pe);
        assert_ne!(current_pe, 0);
    }

    #[test]
    fn process_conditional_pi_skip_reaches_later_error() {
        assert!(process_conditional_sections("xx<?pi?>A<![BOGUS[").is_err());
    }

    #[test]
    fn process_conditional_comment_copy_must_consume_whole_comment() {
        let text = "<!--abc<![-->tail";
        assert_eq!(process_conditional_sections(text).unwrap(), text);
    }

    #[test]
    fn process_conditional_pi_body_is_not_scanned_as_section() {
        assert_eq!(
            process_conditional_sections("<?pi <![BOGUS[ ?>").unwrap(),
            "<?pi <![BOGUS[ ?>"
        );
    }

    #[test]
    fn process_conditional_pi_copy_must_consume_nested_pi_like_text() {
        let text = "<?pi <??>";
        assert_eq!(process_conditional_sections(text).unwrap(), text);
    }

    #[test]
    fn process_conditional_keyword_whitespace_must_end_safely() {
        assert!(process_conditional_sections("<![   ").is_err());
        assert!(process_conditional_sections("<![INCLUDE   ").is_err());
    }

    #[test]
    fn process_conditional_decl_without_gt_is_copied_to_end() {
        let text = "x<!ENTITY e 'unterminated";
        assert_eq!(process_conditional_sections(text).unwrap(), text);
    }

    #[test]
    fn process_conditional_decl_quotes_hide_section_markup() {
        let text = "<!ENTITY e '><![BOGUS['>";
        assert_eq!(process_conditional_sections(text).unwrap(), text);
    }

    #[test]
    fn process_conditional_decl_quotes_do_not_hide_later_section_error() {
        assert!(process_conditional_sections("<!ENTITY e '>'><![BOGUS[").is_err());
    }
}

/// The `]]>` matching each `<![` in a DTD text, by nesting depth alone.
///
/// One left-to-right pass pairs every delimiter, so finding the ends of all conditional sections
/// costs time linear in the text however deeply they nest. Neither delimiter can overlap itself
/// or the other, so the pass sees every occurrence, and the `]]>` paired with a `<![` is the one
/// a depth-counting scan started just after that `<![` would stop at.
struct ConditionalEnds {
    /// The offset of every `<![`, in increasing order.
    opens: Vec<usize>,
    /// The offset of the `]]>` closing the `<![` at the same index, if one does.
    closes: Vec<Option<usize>>,
}

impl ConditionalEnds {
    fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut opens = Vec::new();
        let mut closes = Vec::new();
        let mut unclosed = Vec::new();
        let mut k = 0;
        while lt(k, bytes.len()) {
            if bytes[k..].starts_with(CONDITIONAL_OPEN.as_bytes()) {
                unclosed.push(opens.len());
                opens.push(k);
                closes.push(None);
                // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "outofmem", reason = "Each opening marker must advance; otherwise opens and closes grow without bound on the same marker.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
                advance(
                    &mut k,
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The last opener byte is a bracket and cannot begin either conditional marker; scanning it again changes no marker positions.")]
                    CONDITIONAL_OPEN.len(),
                );
            } else if bytes[k..].starts_with(CONDITIONAL_CLOSE.as_bytes()) {
                if let Some(open) = unclosed.pop() {
                    closes[open] = Some(k);
                }
                // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "Each conditional close must advance past the current marker.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
                advance(
                    &mut k,
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The last closer byte is greater-than and cannot begin either conditional marker; scanning it again changes no marker positions.")]
                    CONDITIONAL_CLOSE.len(),
                );
            } else {
                // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag = "timeout", reason = "Conditional marker scanning must consume non-marker bytes.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "advance returns unit and default_after retains its cursor update.")]
                advance(
                    &mut k,
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero marker scanner stride repeats the same byte.")]
                    1,
                );
            }
        }
        Self { opens, closes }
    }

    /// The offset of the `]]>` closing the `<![` at offset `open`.
    fn end_of(&self, open: usize) -> Option<usize> {
        let index =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec10:8adb291d5dbd end_of is called only at a literal conditional opener in the unchanged original input; ConditionalEnds::new indexed every such opener. binary_search therefore cannot fail there.")]
        self.opens.binary_search(&open).ok()?;
        self.closes[index]
    }
}

/// Advance a 1-based `(line, column)` pair across `bytes`, given the byte that preceded them.
///
/// `prev` matters only when `bytes` begins with the `\n` of a `\r\n` whose `\r` fell in an
/// earlier span: the pair is one line terminator, not two (XML 1.0 §2.11), so that `\n` must not
/// be counted again. Continuation bytes of a multi-byte UTF-8 sequence do not advance the
/// column, so the column counts characters rather than bytes. Both saturate rather than wrap.
pub(super) fn advance_line_column(line: u32, column: u32, prev: u8, bytes: &[u8]) -> (u32, u32) {
    let mut line = line;
    let mut tail = None;
    for at in memchr::memchr2_iter(b'\r', b'\n', bytes) {
        let before = at.checked_sub(1).map_or(prev, |before| bytes[before]);
        if bytes[at] == b'\r' || before != b'\r' {
            line = line.saturating_add(1);
        }
        tail = Some(at + 1);
    }
    let (column, tail) = tail.map_or((column, bytes), |start| (1, &bytes[start..]));
    let characters = tail.iter().filter(|&&byte| byte & 0xC0 != 0x80).count();
    (
        line,
        column.saturating_add(u32::try_from(characters).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Parser columns are one-based; both u32::MAX and u32::MAX-1 saturate to u32::MAX when added to any reachable column.")]
            u32::MAX,
        )),
    )
}

/// The byte-at-a-time step of [`advance_line_column`], which also returns the last byte seen.
#[cfg(test)]
fn advance_line_column_bytes((line, column, prev): (u32, u32, u8), bytes: &[u8]) -> (u32, u32, u8) {
    let mut line = line;
    let mut column = column;
    let mut prev = prev;
    for &b in bytes {
        match b {
            // A lone `\r` (or the `\r` of a `\r\n`) ends a line.
            b'\r' => {
                line = line.saturating_add(1);
                column = 1;
            }
            b'\n' => {
                if prev != b'\r' {
                    line = line.saturating_add(1);
                }
                column = 1;
            }
            _ if b & 0xC0 != 0x80 => column = column.saturating_add(1),
            _ => {}
        }
        prev = b;
    }
    (line, column, prev)
}
