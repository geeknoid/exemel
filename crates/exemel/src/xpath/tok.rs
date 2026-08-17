//! `XPath` tokenizer with the standard operator-context disambiguation.

use crate::chars::{NAME_CHAR_ASCII, is_ncname_char, is_ncname_start, is_whitespace};
use crate::{Error, Position, Result};
use alloc::string::String;
use alloc::vec::Vec;

/// A lexical token. Names and literals borrow from the expression text: each is one contiguous
/// span of it (a `prefix:local` or `prefix:*` name included), and literals have no escapes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tok<'a> {
    Slash,
    SlashSlash,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    DotDot,
    At,
    Comma,
    ColonColon,
    Pipe,
    Plus,
    Minus,
    /// `XPath` 2.0 occurrence indicator `?` in a sequence type.
    Question,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Mul,
    Div,
    Mod,
    And,
    Or,
    /// `XPath` 2.0 range operator `to`.
    To,
    /// `XPath` 2.0 value comparison operators `eq`/`ne`/`lt`/`le`/`gt`/`ge` compare single, typed items.
    /// General comparisons `=`/`!=`/`<`/… instead test whether a matching pair exists across sequences.
    ValueEq,
    ValueNe,
    ValueLt,
    ValueLe,
    ValueGt,
    ValueGe,
    Dollar,
    /// A name, wildcard `*`, `p:*`, `p:l`, or `l`.
    Name(&'a str),
    Literal(&'a str),
    Number(f64),
}

impl Tok<'_> {
    fn ends_value(&self) -> bool {
        matches!(
            self,
            Self::Name(_)
                | Self::Number(_)
                | Self::Literal(_)
                | Self::RParen
                | Self::RBracket
                | Self::Dot
                | Self::DotDot
        )
    }
}

/// An `XPath` syntax error carrying `msg` as its context. Shared with [`crate::xpath::parser`], which
/// reports the same class of error and so must produce the same kind and position.
pub(super) fn err(msg: &str) -> Error {
    Error::malformed_tag(Position::START).with_context(msg)
}

/// Whether `c` can start a name (`QName`/`NCName`).
// #[gamma::skip(fn_value.bool_true, tag="outofmem", reason="Recorded gamma OOM: admitting invalid name starts can repeatedly emit a zero-width name.")]
fn is_name_start(c: char) -> bool {
    is_ncname_start(c)
}

// #[gamma::skip(fn_value.bool_false, tag="outofmem", reason="Recorded gamma OOM: rejecting every name continuation prevents the scanner from consuming a name.")]
fn is_name_char(c: char) -> bool {
    // #[gamma::skip(bool_expr.negate, tag="outofmem", reason="Recorded gamma OOM: reversing name classification permits zero-width repeated tokens.")]
    is_ncname_char(c)
}

fn is_xpath_space(c: char) -> bool {
    is_whitespace(c)
}

/// The character at byte offset `i` of `input`, which must be a character boundary before the end.
fn char_at(input: &str, i: usize) -> char {
    input[i..].chars().next().unwrap_or_default()
}

/// The end of the `NCName` characters starting at byte offset `i`. ASCII bytes take a table lookup
/// rather than a full character decode and classification.
fn scan_name(input: &str, mut i: usize) -> Result<usize> {
    let start = i;
    let bytes = input.as_bytes();
    while bytes
        .get(
            // #[gamma::skip(expr.increment, tag = "outofmem", reason = "Skipping the first scan position can leave the tokenizer cursor unchanged.")]
            i,
        )
        .is_some()
    {
        let b = bytes[
            // #[gamma::skip(expr.increment, tag = "outofmem", reason = "Inspecting the next byte can stop a name scan before consuming its first character.")]
            i];
        let width = if
        // #[gamma::skip(cond.always_true, cond.negate, tag = "outofmem", reason = "Misclassifying a non-ASCII name byte can produce a zero-width first scan and repeated tokens.")]
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The non-ASCII branch decodes the same ASCII scalar and tests is_ncname_char. Its result/width agrees with the ASCII table-and-not-colon branch for all ASCII input bytes, so removing that shortcut leaves exactly the same end cursor.")]
        b.is_ascii() {
            usize::from(
                NAME_CHAR_ASCII[
                // #[gamma::skip(expr.decrement, tag = "outofmem", reason = "The shifted classification index can reject a valid first name byte without consuming it.")]
                usize::from(b)] &&
                // #[gamma::skip(relational.ne_to_eq, tag = "outofmem", reason = "Accepting only colons leaves ordinary names unconsumed and repeatedly tokenized.")]
                b != b':',
            )
        } else {
            let c = char_at(
                input,
                // #[gamma::skip(expr.decrement, tag = "outofmem", reason = "Reclassifying the preceding character can leave the current name unconsumed.")]
                i,
            );
            if
                // #[gamma::skip(call.replace_with_default, call_result.default, cond.always_false, cond.negate, tag = "outofmem", reason = "Rejecting a valid first non-ASCII name character returns the tokenizer's unchanged cursor.")]
                is_name_char(c) { c.len_utf8() } else { 0 }
        };
        if
        // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Changing the zero-width stop either leaves tokenization unadvanced or makes this scan loop forever.")]
        width ==
            // #[gamma::skip(literal.int_increment, tag = "outofmem", reason = "Stopping at width one rejects an ASCII name before consuming it.")]
            0
        {
            // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A zero-width scan must terminate rather than repeat its current character.")]
            break;
        }
        // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "timeout", reason = "Every accepted name character must advance the scan cursor.")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The cursor advance still executes and its unit return value cannot change.")]
        advance(&mut i, width);
    }
    // #[gamma::skip(expr.decrement, tag = "outofmem", reason = "Returning the preceding position can leave a one-character token unconsumed and repeatedly appended.")]
    if i > start {
        Ok(i)
    } else {
        Err(Error::malformed_tag(Position::START).with_context("XPath name scan made no progress"))
    }
}

// Isolate cursor arithmetic so operator mutations cannot stall the scanner until timeout.

/// Advance a cursor by `n` in place.
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "The scanner cannot progress when cursor advancement becomes a no-op.")]
// #[gamma::skip(parameter.default_shadow, tag="timeout", reason="Recorded gamma timeout: shadowing the only eligible parameter n with zero stalls scanner loops.")]
fn advance(i: &mut usize, n: usize) {
    // #[gamma::skip(stmt.delete_assign, assign.add_to_mul, tag="timeout", reason="Recorded gamma timeout: scanner cursor no longer advances.")]
    *i += n;
}

/// Tokenize an `XPath` expression.
///
/// # Errors
/// Returns an error for illegal characters or malformed literals/numbers.
#[expect(
    clippy::too_many_lines,
    reason = "the lexer is a single flat match over token starts"
)]
pub(super) fn tokenize(input: &str) -> Result<Vec<Tok<'_>>> {
    let bytes = input.as_bytes();
    // Every token spans at least one byte and most span two or more, so this rarely regrows.
    // #[gamma::skip(arith.div_to_mul, arith.div_to_rem, arith.add_to_mul, literal.int_decrement, tag = "equivalent", reason = "This is only the initial token-vector reservation; pushes grow the vector without changing tokens or lexical errors.")]
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The selected literal belongs only to the initial token Vec reservation input.len()/2 + 1. Mutating the divisor/addend only changes initial spare capacity; every token is still appended, with no capacity-dependent parser budget charge.")]
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The selected literal belongs only to the initial token Vec reservation input.len()/2 + 1. Mutating the divisor/addend only changes initial spare capacity; every token is still appended, with no capacity-dependent parser budget charge.")]
    let mut out: Vec<Tok<'_>> = Vec::with_capacity(input.len() / 2 + 1);
    let mut i = 0;
    while i < bytes.len() {
        let c = char_at(input, i);
        if is_xpath_space(c) {
            // #[gamma::skip(call.replace_with_default, stmt.delete_call, literal.int_decrement, tag = "timeout", reason = "Whitespace must consume one byte before the loop retries.")]
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call advance(&mut i, 1) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
            advance(&mut i, 1);
            continue;
        }
        match c {
            '/' => {
                if bytes.get(i + 1) == Some(&b'/') {
                    out.push(Tok::SlashSlash);
                    // #[gamma::skip(stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "A slash token must advance the cursor.")]
                    i += 2;
                } else {
                    out.push(Tok::Slash);
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A slash token must advance the cursor.")]
                    i += 1;
                }
            }
            '(' => {
                out.push(Tok::LParen);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A parenthesis token must advance the cursor.")]
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A parenthesis token must advance the cursor.")]
                i += 1;
            }
            '[' => {
                out.push(Tok::LBracket);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A bracket token must advance the cursor.")]
                i += 1;
            }
            ']' => {
                out.push(Tok::RBracket);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A bracket token must advance the cursor.")]
                i += 1;
            }
            '@' => {
                out.push(Tok::At);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "An attribute token must advance the cursor.")]
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A comma token must advance the cursor.")]
                i += 1;
            }
            '|' => {
                out.push(Tok::Pipe);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A union token must advance the cursor.")]
                i += 1;
            }
            '+' => {
                out.push(Tok::Plus);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A plus token must advance the cursor.")]
                i += 1;
            }
            '?' => {
                out.push(Tok::Question);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A question token must advance the cursor.")]
                i += 1;
            }
            '-' => {
                out.push(Tok::Minus);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A minus token must advance the cursor.")]
                i += 1;
            }
            '=' => {
                out.push(Tok::Eq);
                // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "An equality token must advance the cursor.")]
                i += 1;
            }
            '!' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    out.push(Tok::Ne);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "An inequality token must advance the cursor.")]
                    i += 2;
                } else {
                    return Err(err("expected '=' after '!'"));
                }
            }
            '<' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    out.push(Tok::Le);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "A comparison token must advance the cursor.")]
                    i += 2;
                } else {
                    out.push(Tok::Lt);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A comparison token must advance the cursor.")]
                    i += 1;
                }
            }
            '>' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    out.push(Tok::Ge);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "A comparison token must advance the cursor.")]
                    i += 2;
                } else {
                    out.push(Tok::Gt);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A comparison token must advance the cursor.")]
                    i += 1;
                }
            }
            ':' => {
                if bytes.get(i + 1) == Some(&b':') {
                    out.push(Tok::ColonColon);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "An axis token must advance the cursor.")]
                    i += 2;
                } else {
                    return Err(err("unexpected ':'"));
                }
            }
            '$' => {
                out.push(Tok::Dollar);
                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A variable token must advance the cursor.")]
                i += 1;
            }
            '"' | '\'' => {
                i += 1;
                let start = i;
                let Some(length) = input[start..].find(c) else {
                    return Err(err("unterminated string literal"));
                };
                i += length;
                out.push(Tok::Literal(&input[start..i]));
                i += 1;
            }
            '*' => {
                let op_context = out.last().is_some_and(Tok::ends_value);
                if op_context {
                    out.push(Tok::Mul);
                } else {
                    out.push(Tok::Name("*"));
                }
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A wildcard token must advance the cursor.")]
                i += 1;
            }
            '.' => {
                if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    // #[gamma::skip(call.replace_with_default, call_result.default, tag = "outofmem", reason = "A numeric token with zero consumed bytes repeats indefinitely.")]
                    let (num, adv) = read_number(&input[i..]);
                    out.push(Tok::Number(num));
                    // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "A numeric token must advance the cursor.")]
                    i += adv;
                } else if bytes.get(i + 1) == Some(&b'.') {
                    out.push(Tok::DotDot);
                    // #[gamma::skip(assign.add_to_sub, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "A parent token must advance the cursor.")]
                    i += 2;
                } else {
                    out.push(Tok::Dot);
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "A context token must advance the cursor.")]
                    i += 1;
                }
            }
            d if
                // #[gamma::skip(match_guard.always_true, tag = "outofmem", reason = "Accepting a non-digit can return zero numeric consumption indefinitely.")]
                d.is_ascii_digit() => {
                // #[gamma::skip(call.replace_with_default, call_result.default, tag = "outofmem", reason = "A numeric token with zero consumed bytes repeats indefinitely.")]
                let (num, adv) = read_number(&input[i..]);
                out.push(Tok::Number(num));
                // #[gamma::skip(call.replace_with_default, stmt.delete_call, expr.decrement, tag = "outofmem", reason = "The numeric cursor must consume the entire nonempty token.")]
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call advance(&mut i, adv) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
                advance(&mut i, adv);
            }
            c if
                // #[gamma::skip(match_guard.always_true, tag = "outofmem", reason = "Accepting a non-name character permits a zero-width name scan.")]
                is_name_start(c) => {
                let start = i;
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The name token must advance the outer cursor.")]
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="This match arm requires is_name_start(c); scan_name accepts that first NCName character and therefore returns Ok with positive progress.")]
                i = scan_name(input, i)?;
                let name = &input[start..i];
                let op_context = out.last().is_some_and(Tok::ends_value);
                if op_context {
                    match name {
                        "and" => {
                            out.push(Tok::And);
                            continue;
                        }
                        "or" => {
                            out.push(Tok::Or);
                            continue;
                        }
                        "div" => {
                            out.push(Tok::Div);
                            continue;
                        }
                        "mod" => {
                            out.push(Tok::Mod);
                            continue;
                        }
                        // XPath 2.0 value-comparison operators. For the single-atomic-value operands
                        // typical of XSD 1.1 assertions they coincide with the general comparisons.
                        "eq" => {
                            out.push(Tok::ValueEq);
                            continue;
                        }
                        "ne" => {
                            out.push(Tok::ValueNe);
                            continue;
                        }
                        "lt" => {
                            out.push(Tok::ValueLt);
                            continue;
                        }
                        "le" => {
                            out.push(Tok::ValueLe);
                            continue;
                        }
                        "gt" => {
                            out.push(Tok::ValueGt);
                            continue;
                        }
                        "ge" => {
                            out.push(Tok::ValueGe);
                            continue;
                        }
                        // XPath 2.0 range operator.
                        "to" => {
                            out.push(Tok::To);
                            continue;
                        }
                        _ => {}
                    }
                }
                // QName / prefix wildcard: `prefix:local` or `prefix:*`. A `::` here is an axis
                // separator, not a QName colon, so it falls through to the plain-name branch.
                let after = input.get(i + 1..).and_then(|rest| rest.chars().next());
                let axis_separator = after ==
                    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "The only additionally entered QName branch has a double colon. The second colon is neither * nor an NCName start, so that branch pushes the same plain name without advancing; the next iteration still consumes :: as the axis token. Single-colon QNames and error cases are unchanged.")]
                    Some(
                    // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "The only additionally entered QName branch has a double colon. The second colon is neither * nor an NCName start, so that branch pushes the same plain name without advancing; the next iteration still consumes :: as the axis token. Single-colon QNames and error cases are unchanged.")]
                    ':');
                if
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The only additionally entered QName branch has a double colon. The second colon is neither * nor an NCName start, so that branch pushes the same plain name without advancing; the next iteration still consumes :: as the axis token. Single-colon QNames and error cases are unchanged.")]
                    bytes.get(i) == Some(&b':') && !axis_separator {
                    if after == Some('*') {
                        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call advance(&mut i, 2) returns unit and is still evaluated exactly once by gamma_rt::default_after. The helper replaces only that unit result with Default::default() for (), also (). All in-place AST/cursor changes and any panic remain unchanged.")]
                        advance(&mut i, 2);
                        out.push(Tok::Name(&input[start..i]));
                    } else if after.is_some_and(is_name_start) {
                        i += 1;
                        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The enclosing after.is_some_and(is_name_start) proves the first local-name character exists and is accepted by scan_name, so it cannot return its no-progress error.")]
                        i = scan_name(input, i)?;
                        out.push(Tok::Name(&input[start..i]));
                    } else {
                        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "This push is in the single-colon QName branch where the following character is neither * nor an NCName start (double-colon axes bypass the branch). The cursor remains on that colon, so the very next tokenizer iteration returns an unexpected-colon error. The temporary token Vec is discarded with or without the push.")]
                        out.push(Tok::Name(name));
                    }
                } else {
                    out.push(Tok::Name(name));
                }
            }
            other => return Err(err_char(other)),
        }
    }
    Ok(out)
}

fn err_char(c: char) -> Error {
    let mut s = String::from("unexpected character '");
    s.push(c);
    s.push('\'');
    Error::malformed_tag(Position::START).with_context(s)
}

// #[gamma::skip(fn_value.tuple, tag = "outofmem", reason = "A constant tuple with a zero consumed length repeatedly appends numeric tokens without advancing the outer scanner.")]
fn read_number(text: &str) -> (f64, usize) {
    let chars = text.as_bytes();
    let mut i =
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "read_number is called only on an ASCII digit or a dot followed by a digit. Starting at index 1 either skips the already-known first digit or starts scanning digits immediately after the known dot; the original scan consumes that same first character before scanning the same suffix and parsing the same full prefix.")]
        0;
    while
    // #[gamma::skip(cond.negate, tag="outofmem", reason="Recorded gamma OOM: digit scan may return an empty numeric token without consuming input.")]
    (
        // #[gamma::skip(relational.lt_to_gt, tag="outofmem", reason="Recorded gamma OOM: the reversed bound prevents the first digit being consumed.")]
        i < chars.len()
    ) && chars[i].is_ascii_digit()
    {
        // #[gamma::skip(call_result.default, tag="equivalent", reason="advance still executes once; its only possible return value is unit.")]
        // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag="timeout", reason="Recorded gamma timeout: the digit loop cannot advance.")]
        advance(
            &mut i,
            // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Recorded gamma timeout: a zero digit increment stalls the scanner.")]
            1,
        );
    }
    if
    // #[gamma::skip(cond.always_false, tag="outofmem", reason="Recorded gamma OOM: an initial decimal point is not consumed and yields repeated empty tokens.")]
    (
        // #[gamma::skip(relational.lt_to_gt, tag="outofmem", reason="Recorded gamma OOM: refusing the decimal point can emit a zero-width number.")]
        i < chars.len()
    ) && chars[i] ==
        // #[gamma::skip(literal.byte_to_nul, literal.byte_to_distinct, tag="outofmem", reason="Recorded gamma OOM: refusing the initial decimal point emits zero-width numbers.")]
        b'.'
    {
        // #[gamma::skip(stmt.delete_assign, tag="outofmem", reason="Recorded gamma OOM: failing to consume an initial decimal point produces empty tokens.")]
        i +=
            // #[gamma::skip(literal.int_decrement, tag="outofmem", reason="Recorded gamma OOM: the decimal-point cursor increment becomes zero.")]
            1;
        while i < chars.len() && chars[i].is_ascii_digit() {
            // #[gamma::skip(call_result.default, tag="equivalent", reason="advance still executes once; its only possible return value is unit.")]
            // #[gamma::skip(stmt.delete_call, call.replace_with_default, tag="timeout", reason="Recorded gamma timeout: the fractional digit loop cannot advance.")]
            advance(
                &mut i,
                // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Recorded gamma timeout: zero fractional-digit increment stalls the scanner.")]
                1,
            );
        }
    }
    // The scanned text is `Digit+ ('.' Digit*)?` or `'.' Digit+`, which `f64::from_str` always
    // accepts; a value too large for `f64` parses as infinity.
    (text[..i].parse::<f64>().unwrap_or(f64::NAN), i)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use super::{Tok, tokenize};
    use alloc::vec;

    #[test]
    fn name_scanning_requires_real_cursor_progress() {
        assert_eq!(super::scan_name("prefix:名", 7).unwrap(), 10);
        assert_eq!(super::scan_name("simple", 0).unwrap(), 6);
        assert_eq!(
            super::scan_name(":axis", 0).unwrap_err().context(),
            Some("XPath name scan made no progress")
        );
        assert_eq!(
            tokenize("prefix:名/simple").unwrap(),
            vec![Tok::Name("prefix:名"), Tok::Slash, Tok::Name("simple")]
        );
    }

    fn assert_error(input: &str, context: &str) {
        let error = tokenize(input).unwrap_err();
        assert!(error.is_malformed_tag());
        assert_eq!(error.context(), Some(context));
    }

    #[test]
    fn ascii_name_scans_leave_axis_colons_for_the_tokenizer() {
        assert_eq!(
            tokenize("child::item").unwrap(),
            vec![Tok::Name("child"), Tok::ColonColon, Tok::Name("item")]
        );
        tokenize("p:a:b").expect_err("malformed QName");
    }

    #[test]
    fn qname_and_wildcard() {
        assert_eq!(tokenize("a:b").unwrap(), vec![Tok::Name("a:b")]);
        assert_eq!(tokenize("pre:*").unwrap(), vec![Tok::Name("pre:*")]);
        // `p:*` mid-expression: the advance past `:*` must be exact, not doubled.
        assert_eq!(
            tokenize("a:*|b").unwrap(),
            vec![Tok::Name("a:*"), Tok::Pipe, Tok::Name("b"),]
        );
        assert_eq!(tokenize("*").unwrap(), vec![Tok::Name("*")]);
    }

    #[test]
    fn axis_separator_is_colon_colon() {
        assert_eq!(
            tokenize("child::a").unwrap(),
            vec![Tok::Name("child"), Tok::ColonColon, Tok::Name("a"),]
        );
    }

    #[test]
    fn lone_colon_is_an_error() {
        tokenize(":").unwrap_err();
        tokenize("1:2").unwrap_err();
    }

    #[test]
    fn operators_numbers_and_literals() {
        assert_eq!(
            tokenize("1 + 2").unwrap(),
            vec![Tok::Number(1.0), Tok::Plus, Tok::Number(2.0)]
        );
        assert_eq!(tokenize("'hi'").unwrap(), vec![Tok::Literal("hi")]);
        assert_eq!(
            tokenize("//a").unwrap(),
            vec![Tok::SlashSlash, Tok::Name("a")]
        );
    }

    #[test]
    fn every_symbolic_token_is_distinguished() {
        assert_eq!(
            tokenize("/()[]@,|+?-=$").unwrap(),
            vec![
                Tok::Slash,
                Tok::LParen,
                Tok::RParen,
                Tok::LBracket,
                Tok::RBracket,
                Tok::At,
                Tok::Comma,
                Tok::Pipe,
                Tok::Plus,
                Tok::Question,
                Tok::Minus,
                Tok::Eq,
                Tok::Dollar,
            ]
        );
        assert_eq!(
            tokenize("// != <= >= ::").unwrap(),
            vec![Tok::SlashSlash, Tok::Ne, Tok::Le, Tok::Ge, Tok::ColonColon,]
        );
        assert_eq!(
            tokenize("a!=b a<=b a>=b <a >a $a").unwrap(),
            vec![
                Tok::Name("a"),
                Tok::Ne,
                Tok::Name("b"),
                Tok::Name("a"),
                Tok::Le,
                Tok::Name("b"),
                Tok::Name("a"),
                Tok::Ge,
                Tok::Name("b"),
                Tok::Lt,
                Tok::Name("a"),
                Tok::Gt,
                Tok::Name("a"),
                Tok::Dollar,
                Tok::Name("a"),
            ]
        );
    }

    #[test]
    fn names_and_operator_words_respect_context() {
        assert_eq!(
            tokenize("* a * b and c or d div 2 mod 1").unwrap(),
            vec![
                Tok::Name("*"),
                Tok::Name("a"),
                Tok::Mul,
                Tok::Name("b"),
                Tok::And,
                Tok::Name("c"),
                Tok::Or,
                Tok::Name("d"),
                Tok::Div,
                Tok::Number(2.0),
                Tok::Mod,
                Tok::Number(1.0),
            ]
        );
        assert_eq!(
            tokenize("a eq b ne c lt d le e gt f ge g to 9").unwrap(),
            vec![
                Tok::Name("a"),
                Tok::ValueEq,
                Tok::Name("b"),
                Tok::ValueNe,
                Tok::Name("c"),
                Tok::ValueLt,
                Tok::Name("d"),
                Tok::ValueLe,
                Tok::Name("e"),
                Tok::ValueGt,
                Tok::Name("f"),
                Tok::ValueGe,
                Tok::Name("g"),
                Tok::To,
                Tok::Number(9.0),
            ]
        );
        assert_eq!(tokenize("α:β").unwrap(), vec![Tok::Name("α:β")]);
        assert_eq!(
            tokenize("é·x='ü'").unwrap(),
            vec![Tok::Name("é·x"), Tok::Eq, Tok::Literal("ü")]
        );
        assert_error("ab×", "unexpected character '×'");
        assert_eq!(
            tokenize("and / a * b").unwrap(),
            vec![
                Tok::Name("and"),
                Tok::Slash,
                Tok::Name("a"),
                Tok::Mul,
                Tok::Name("b"),
            ]
        );
        assert_eq!(
            tokenize("/ a * b / a and b").unwrap(),
            vec![
                Tok::Slash,
                Tok::Name("a"),
                Tok::Mul,
                Tok::Name("b"),
                Tok::Slash,
                Tok::Name("a"),
                Tok::And,
                Tok::Name("b"),
            ]
        );
    }

    #[test]
    fn numeric_forms_and_both_quote_styles_are_preserved() {
        assert_eq!(
            tokenize(".5 1. 12.25 'single' \"double\"").unwrap(),
            vec![
                Tok::Number(0.5),
                Tok::Number(1.0),
                Tok::Number(12.25),
                Tok::Literal("single"),
                Tok::Literal("double"),
            ]
        );
        assert_eq!(
            tokenize(". ..a .5").unwrap(),
            vec![Tok::Dot, Tok::DotDot, Tok::Name("a"), Tok::Number(0.5),]
        );
    }

    #[test]
    fn malformed_tokens_report_the_specific_lexical_failure() {
        assert_error("!", "expected '=' after '!'");
        assert_error(":", "unexpected ':'");
        assert_error("a:1", "unexpected ':'");
        assert_error("'unterminated", "unterminated string literal");
        assert_error("#", "unexpected character '#'");
    }

    #[test]
    fn ge_advances_exactly_two_past_leading_operand() {
        // The cursor after `>=` must land exactly on the following digit: a doubled advance would
        // re-consume the `=` as a spurious `Eq` token.
        assert_eq!(
            tokenize("1>=2").unwrap(),
            vec![Tok::Number(1.0), Tok::Ge, Tok::Number(2.0)]
        );
    }
}
