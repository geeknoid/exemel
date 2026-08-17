//! Convert between XSD lexical values and Rust types.
//!
//! Parse an XSD string into a Rust value (`to_bool`, `to_i64`, `to_f64`, …),
//! format a value for XML (`from_bool`, `from_f64`, …), or encode an arbitrary
//! string as an XML name. Parsing follows XSD rules.
//! For example, `xs:double` accepts `INF`/`-INF`/`NaN` but not Rust's `inf`/`infinity`.
//! Before parsing a value, XSD `collapse` whitespace processing trims its ends and replaces internal whitespace runs with single spaces.
//!
//! Choose an integer conversion whose Rust range fits the schema type. Whitespace is
//! collapsed before parsing, but values outside the selected range are rejected.

use alloc::format;
use alloc::string::{String, ToString};
use core::error::Error;
use core::fmt::{self, Write as _};
#[cfg(feature = "std")]
use std::{backtrace::Backtrace, sync::Arc};

use crate::chars::{is_name_char, is_name_start};
use crate::collapse_xml_whitespace;
use crate::model::is_valid_name;

/// An error from a failed lexical conversion.
#[derive(Debug, Clone)]
pub(crate) struct ConvertError {
    message: String,
    xsd_type: &'static str,
    kind: ConvertErrorKind,
    #[cfg(feature = "std")]
    backtrace: Arc<Backtrace>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvertErrorKind {
    Boolean,
    Integer,
    Float,
}

impl ConvertError {
    fn invalid(xsd_type: &'static str, text: &str) -> Self {
        let kind = match xsd_type {
            "boolean" => ConvertErrorKind::Boolean,
            "float" | "double" => ConvertErrorKind::Float,
            _ => ConvertErrorKind::Integer,
        };
        Self {
            message: format!("{text:?} is not a valid xs:{xsd_type}"),
            xsd_type,
            kind,
            #[cfg(feature = "std")]
            backtrace: Arc::new(Backtrace::capture()),
        }
    }

    /// Whether the lexical value was invalid for `xs:boolean`.
    #[must_use]
    const fn is_invalid_boolean(&self) -> bool {
        matches!(self.kind, ConvertErrorKind::Boolean)
    }

    /// Whether the lexical value was invalid or out of range for an XSD integer type.
    #[must_use]
    pub(crate) const fn is_invalid_integer(&self) -> bool {
        matches!(self.kind, ConvertErrorKind::Integer)
    }

    /// Whether the lexical value was invalid for `xs:float` or `xs:double`.
    #[must_use]
    pub(crate) const fn is_invalid_float(&self) -> bool {
        matches!(self.kind, ConvertErrorKind::Float)
    }

    /// The XSD built-in type whose lexical conversion failed.
    #[must_use]
    pub(super) const fn xsd_type(&self) -> &str {
        self.xsd_type
    }

    /// The human-readable diagnostic.
    #[must_use]
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// The captured root-construction backtrace.
    #[cfg(feature = "std")]
    pub(crate) fn backtrace(&self) -> &Backtrace {
        &self.backtrace
    }
}

impl PartialEq for ConvertError {
    fn eq(&self, other: &Self) -> bool {
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The sole constructor embeds the fixed XSD type in every diagnostic and derives kind from that type. Equal messages therefore imply equal types and kinds.")]
        self.message == other.message && self.xsd_type == other.xsd_type && self.kind == other.kind
    }
}

impl Eq for ConvertError {}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for ConvertError {}

fn invalid(kind: &'static str, text: &str) -> ConvertError {
    ConvertError::invalid(kind, text)
}

/// Apply XSD `collapse` whitespace processing: trim leading/trailing XML whitespace and replace
/// every internal run of whitespace with a single space.
///
/// Unlike trimming alone, this also normalizes whitespace between tokens.
#[must_use]
pub(super) fn collapse_whitespace(text: impl AsRef<str>) -> String {
    let text = text.as_ref();
    collapse_xml_whitespace(text)
}

// ---- boolean --------------------------------------------------------------

/// Parse an `xs:boolean` lexical form (`true`/`false`/`1`/`0`), returning `None` for anything else.
/// The caller must apply any whitespace processing (trim or collapse).
#[must_use]
pub(super) fn parse_bool_lexical(s: &str) -> Option<bool> {
    match s {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Parse an `xs:boolean` lexical form (`true`/`false`/`1`/`0`).
///
/// XML Schema accepts `1` as true after whitespace collapse, but not `yes`.
///
/// # Errors
/// Returns a [`ConvertError`] if the collapsed text is not one of the four legal forms.
fn to_bool(text: impl AsRef<str>) -> Result<bool, ConvertError> {
    let text = text.as_ref();
    parse_bool_lexical(collapse_whitespace(text).as_str()).ok_or_else(|| invalid("boolean", text))
}

/// Format a `bool` as its canonical `xs:boolean` lexical form (`true`/`false`).
#[must_use]
fn from_bool(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

// ---- integers -------------------------------------------------------------

/// Whether `t` is a legal `xs:integer` lexical form (`[+-]?[0-9]+`).
fn is_integer_lexical(t: &str) -> bool {
    let body = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character array is an unordered strip_prefix membership pattern.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
}

macro_rules! to_int {
    ($name:ident, $t:ty, $xsd:literal) => {
        /// Parse an XSD integer lexical form (`[+-]?[0-9]+`) and enforce the target integer type's range.
        ///
        /// Collapses whitespace and rejects values outside the target type's range.
        ///
        /// # Errors
        /// Returns a [`ConvertError`] if the form is not a legal integer or is out of range.
        pub(crate) fn $name(text: impl AsRef<str>) -> Result<$t, ConvertError> {
            let text = text.as_ref();
            let t = collapse_whitespace(text);
            if !is_integer_lexical(&t) {
                return Err(invalid($xsd, text));
            }
            // `<$t>::from_str` accepts a leading `+` and range-checks, matching XSD.
            t.parse::<$t>().map_err(|_e| invalid($xsd, text))
        }
    };
}

to_int!(to_i8, i8, "byte");
to_int!(to_i16, i16, "short");
to_int!(to_i32, i32, "int");
to_int!(to_i64, i64, "long");
to_int!(to_i128, i128, "integer");
to_int!(to_u8, u8, "unsignedByte");
to_int!(to_u16, u16, "unsignedShort");
to_int!(to_u32, u32, "unsignedInt");
to_int!(to_u64, u64, "unsignedLong");
to_int!(to_u128, u128, "nonNegativeInteger");

/// Format an integer as its canonical XSD lexical form.
///
/// Use [`to_i64`] to parse a signed value.
#[must_use]
fn from_i64(value: i64) -> String {
    value.to_string()
}

/// Format an unsigned integer as its canonical XSD lexical form.
///
/// Use [`to_u64`] to parse a range-checked unsigned value.
#[must_use]
fn from_u64(value: u64) -> String {
    value.to_string()
}

// ---- floating point -------------------------------------------------------

/// Whether `t` is a legal XSD `double`/`float` numeral: a decimal or scientific-notation number.
///
/// Its form is `[+-]? digits ('.' digits?)? ([eE] [+-]? digits)?`, with at least one mantissa digit.
/// This excludes special tokens (`INF`/`NaN`) and Rust-only spellings such as `inf`/`infinity`.
pub(super) fn is_double_numeral(t: &str) -> bool {
    let body = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "strip_prefix treats the array as an unordered character membership pattern")]
            ['+', '-'],
        )
        .unwrap_or(t);
    let (mantissa, exponent) = match body.split_once(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "split_once finds the first member of the same unordered character set")]
        ['e', 'E'],
    ) {
        Some((m, e)) => (m, Some(e)),
        None => (body, None),
    };
    // Mantissa: digits with an optional single '.' and at least one digit overall.
    let mut seen_dot = false;
    let mut seen_digit = false;
    for b in mantissa.bytes() {
        match b {
            b'0'..=b'9' => seen_digit = true,
            b'.' if !seen_dot => seen_dot = true,
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This single return-only arm returns false, exactly the bool default")]
            _ => return false,
        }
    }
    if !seen_digit {
        return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    if let Some(e) = exponent {
        let e_body = e
            .strip_prefix(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "strip_prefix treats the array as an unordered character membership pattern")]
                ['+', '-'],
            )
            .unwrap_or(e);
        if e_body.is_empty() || !e_body.bytes().all(|b| b.is_ascii_digit()) {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false;
        }
    }
    true
}

/// Parse an `xs:double` lexical form (numeral, or `INF`/`+INF`/`-INF`/`NaN`).
///
/// Preserves XSD's special values through parsing and formatting without accepting Rust's `inf` spelling.
/// # Errors
/// Returns a [`ConvertError`] on a form XSD does not accept (including Rust's `inf`/`infinity`).
fn to_f64(text: impl AsRef<str>) -> Result<f64, ConvertError> {
    let text = text.as_ref();
    let t = collapse_whitespace(text);
    match t.as_str() {
        "INF" | "+INF" => return Ok(f64::INFINITY),
        "-INF" => return Ok(f64::NEG_INFINITY),
        "NaN" => return Ok(f64::NAN),
        _ => {}
    }
    let value = t.parse::<f64>().map_err(|_e| invalid("double", text))?;
    if !is_double_numeral(&t) {
        return Err(invalid("double", text));
    }
    Ok(value)
}

/// Parse an `xs:float` lexical form (as [`to_f64`], narrowed to `f32`).
/// Accepts the same special values as [`to_f64`].
///
/// # Errors
/// As [`to_f64`].
fn to_f32(text: impl AsRef<str>) -> Result<f32, ConvertError> {
    let text = text.as_ref();
    let t = collapse_whitespace(text);
    match t.as_str() {
        "INF" | "+INF" => return Ok(f32::INFINITY),
        "-INF" => return Ok(f32::NEG_INFINITY),
        "NaN" => return Ok(f32::NAN),
        _ => {}
    }
    let value = t.parse::<f32>().map_err(|_e| invalid("float", text))?;
    if !is_double_numeral(&t) {
        return Err(invalid("float", text));
    }
    Ok(value)
}

/// Format an `f64` as an `xs:double` lexical form, using the XSD special tokens
/// `INF`/`-INF`/`NaN` for non-finite values.
/// Other values use a numeral that parses back to the same value.
///
/// Formats parsed infinite values as `INF` or `-INF`.
#[must_use]
fn from_f64(value: f64) -> String {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Every NaN is unequal to both infinities and Display formats every NaN as the same NaN token; both paths return one newly allocated constant-size String.")]
    value.is_nan() {
        "NaN".to_string()
    } else if value == f64::INFINITY {
        "INF".to_string()
    } else if value == f64::NEG_INFINITY {
        "-INF".to_string()
    } else {
        value.to_string()
    }
}

/// Format an `f32` as an `xs:float` lexical form (see [`from_f64`]).
///
/// Formats an `f32` NaN as `NaN`.
#[must_use]
fn from_f32(value: f32) -> String {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Every NaN is unequal to both infinities and Display formats every NaN as the same NaN token; both paths return one newly allocated constant-size String.")]
    value.is_nan() {
        "NaN".to_string()
    } else if value == f32::INFINITY {
        "INF".to_string()
    } else if value == f32::NEG_INFINITY {
        "-INF".to_string()
    } else {
        value.to_string()
    }
}

// ---- name encoding --------------------------------------------------------

/// Whether `s[byte_off..]` begins with a `_xHHHH_` escape sequence.
fn is_escape_at(s: &str, byte_off: usize) -> bool {
    let rest = &s[byte_off..];
    let Some(after) = rest.strip_prefix("_x") else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    match after.find('_') {
        Some(0) | None => false,
        Some(end) => after[..end].bytes().all(|b| b.is_ascii_hexdigit()),
    }
}

fn push_escape(out: &mut String, c: char) {
    let _ = write!(out, "_x{:04X}_", c as u32);
}

/// Encode an arbitrary string into a legal XML `Name`.
///
/// Escape each character that is invalid at its position as `_xHHHH_` (the .NET `XmlConvert.EncodeName` scheme).
/// Also escape a literal `_` that decoding can mistake for the start of an escape.
/// This makes [`decode_name`] an exact inverse.
/// To also escape `:` and produce an `NCName`, set `ncname`.
fn encode(input: &str, ncname: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut byte_off = 0;
    let mut first = true;
    for c in input.chars() {
        let is_colon_to_escape = ncname && c == ':';
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "is_escape_at requires the current suffix to start with _x, which already implies c is underscore")]
        c == '_' && is_escape_at(input, byte_off) {
            // Disambiguate a literal underscore that begins an escape-looking run.
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "push_escape returns unit; default_after preserves its write and returns the same unit value")]
            push_escape(&mut out, '_');
        } else if is_colon_to_escape {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "push_escape returns unit; default_after preserves its write and returns the same unit value")]
            push_escape(&mut out, ':');
        } else if (
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Every NameStartChar is also a NameChar, so when not first the other disjunct already admits it")]
            first && is_name_start(c)
        ) || (!first && is_name_char(c))
        {
            out.push(c);
        } else {
            // #[gamma::skip(call_result.default, tag = "equivalent", reason = "push_escape returns unit; default_after preserves its write and returns the same unit value")]
            push_escape(&mut out, c);
        }
        byte_off += c.len_utf8();
        first =
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
            false;
    }
    out
}

/// Encode an arbitrary string into a legal XML `Name` (`XmlConvert.EncodeName`).
///
/// Use `NCName` encoding for unprefixed element names, reserving a colon for
/// qualified names.
#[must_use]
fn encode_name(input: impl AsRef<str>) -> String {
    let input = input.as_ref();
    encode(input, false)
}

/// Encode an arbitrary string into a legal XML `NCName` (`XmlConvert.EncodeLocalName`).
/// Like [`encode_name`], but also escapes `:`.
///
/// Escapes a colon in a local name.
#[must_use]
fn encode_ncname(input: impl AsRef<str>) -> String {
    let input = input.as_ref();
    encode(input, true)
}

/// Decode a name produced by [`encode_name`]/[`encode_ncname`] (`XmlConvert.DecodeName`).
/// Replace each `_xHHHH_` escape with its character. Return text with no escapes unchanged.
///
/// Recovers the original local name from its encoded form.
#[must_use]
fn decode_name(input: impl AsRef<str>) -> String {
    let input = input.as_ref();
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < input.len() {
        if is_escape_at(input, i) {
            // `_x` .. `_`: parse the hex run between them (guaranteed present by `is_escape_at`).
            let after = &input[i + 2..];
            if let Some(end) = after.find('_')
                && let Some(c) = u32::from_str_radix(&after[..end], 16)
                    .ok()
                    .and_then(char::from_u32)
            {
                out.push(c);
                // #[gamma::skip(assign.add_to_mul, tag = "outofmem", reason = "Multiplying the escape cursor at zero repeatedly appends decoded characters until OutOfMemory")]
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Deleting the escape cursor advance repeatedly appends decoded characters until OutOfMemory")]
                i +=
                    // #[gamma::skip(call.replace_with_default, tag = "outofmem", reason = "A default escape advance repeatedly appends decoded characters until OutOfMemory")]
                    // #[gamma::skip(call_result.default, tag = "outofmem", reason = "A default escape advance repeatedly appends decoded characters until OutOfMemory")]
                    advance_after_escape(end);
                continue;
            }
        }
        // Advance one whole UTF-8 character.
        let step =
            // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "A default UTF-8 step leaves the decoder cursor unchanged")]
            // #[gamma::skip(call_result.default, tag = "timeout", reason = "A default UTF-8 step leaves the decoder cursor unchanged")]
            utf8_len(bytes[i]);
        out.push_str(&input[i..i + step]);
        // #[gamma::skip(assign.add_to_mul, tag = "timeout", reason = "Multiplying a zero UTF-8 cursor prevents decoder progress")]
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting the UTF-8 cursor advance prevents decoder progress")]
        i += step;
    }
    out
}

/// Compute the cursor advance past a `_xHHHH_` escape: the `_x`, the hex run, and the closing `_`.
///
/// Kept out of mutation testing because a non-positive advance would make the scan loop forever.
// #[gamma::skip(fn_value.zero, tag = "timeout", reason = "The observed mutant leaves the escape scanner at the same byte.")]
fn advance_after_escape(end: usize) -> usize {
    2 + end + 1
}

/// Return the UTF-8 character width from its first byte.
///
/// Kept out of mutation testing because a non-positive width would make the scan loop forever.
// #[gamma::skip(fn_value.zero, tag = "timeout", reason = "A zero UTF-8 width prevents the scanner from advancing.")]
fn utf8_len(first_byte: u8) -> usize {
    // #[gamma::skip(expr.decrement, tag = "timeout", reason = "Decrementing the ASCII width to zero prevents scanner progress.")]
    match first_byte {
        0x00..=0x7F => {
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "Zero width prevents scanner progress.")]
            1
        }
        0xC0..=0xDF => {
            // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Zero width prevents scanner progress.")]
            2
        }
        0xE0..=0xEF => {
            // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Zero width prevents scanner progress.")]
            3
        }
        _ => {
            // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "Zero width prevents scanner progress.")]
            4
        }
    }
}

/// Whether `name` is a legal XML `Name` (`XmlConvert.VerifyName`).
///
/// Check an encoded name with this function.
#[must_use]
pub(super) fn is_name(name: impl AsRef<str>) -> bool {
    let name = name.as_ref();
    is_valid_name(name)
}

/// Whether `name` is a legal XML `NCName` (a `Name` with no `:`).
///
/// Unlike [`is_name`], rejects names containing a colon.
#[must_use]
pub(crate) fn is_ncname(name: impl AsRef<str>) -> bool {
    let name = name.as_ref();
    !name.contains(':') && is_valid_name(name)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test inputs must fail conversion")]
    use super::*;
    #[cfg(feature = "std")]
    use core::ptr;

    #[test]
    fn campaign_ncname_requires_a_complete_xml_name_not_just_an_absent_colon() {
        for invalid in ["", " ", "1name", "a/b", "a b", "a:b"] {
            assert!(!is_ncname(invalid), "{invalid:?}");
        }
        for valid in ["_name", "a-b.2", "élève"] {
            assert!(is_ncname(valid), "{valid:?}");
        }
    }

    #[test]
    fn conversion_errors_compare_by_diagnostic_and_kind_not_backtrace() {
        let invalid_boolean = to_bool("yes").unwrap_err();
        let same_error = to_bool("yes").unwrap_err();
        assert_eq!(invalid_boolean, same_error);
        assert_ne!(invalid_boolean, to_bool("no").unwrap_err());
        assert_ne!(invalid_boolean, to_i64("yes").unwrap_err());
        assert_ne!(
            to_f64("invalid").unwrap_err(),
            to_f32("invalid").unwrap_err()
        );
        #[cfg(feature = "std")]
        assert!(ptr::eq(
            invalid_boolean.backtrace(),
            invalid_boolean.clone().backtrace()
        ));
    }

    // ---- is_integer_lexical -----------------------------------------------

    #[test]
    fn is_integer_lexical_empty_is_false() {
        assert!(!is_integer_lexical(""));
    }

    #[test]
    fn is_integer_lexical_non_digit_body_is_false() {
        assert!(!is_integer_lexical("12a"));
        assert!(!is_integer_lexical("abc"));
    }

    #[test]
    fn is_integer_lexical_valid_forms() {
        assert!(is_integer_lexical("0"));
        assert!(is_integer_lexical("123"));
        assert!(is_integer_lexical("+123"));
        assert!(is_integer_lexical("-5"));
    }

    #[test]
    fn non_finite_float_formatting_uses_xsd_tokens() {
        assert_eq!(from_f64(f64::NAN), "NaN");
        assert_eq!(from_f64(f64::INFINITY), "INF");
        assert_eq!(from_f64(f64::NEG_INFINITY), "-INF");
        assert_eq!(from_f32(f32::NAN), "NaN");
        assert_eq!(from_f32(f32::INFINITY), "INF");
        assert_eq!(from_f32(f32::NEG_INFINITY), "-INF");
    }

    #[test]
    fn name_decoder_advances_over_escapes_and_utf8() {
        assert_eq!(decode_name("_x003A_name"), ":name");
        assert_eq!(decode_name("_x1F600_é"), "😀é");
    }
}

#[cfg(test)]
mod conversion_tests {
    #![expect(
        clippy::unwrap_used,
        clippy::bool_assert_comparison,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]
    //! Tests for the `XmlConvert`-style lexical conversions.

    use super as convert;
    use alloc::{
        boxed::Box,
        string::{String, ToString as _},
    };

    #[test]
    fn conversion_reports_exact_float_errors_and_preserves_escape_lookalikes() {
        assert_eq!(
            convert::to_f64("1e1x").unwrap_err().to_string(),
            "\"1e1x\" is not a valid xs:double"
        );
        assert_eq!(
            convert::to_f32("inf").unwrap_err().to_string(),
            "\"inf\" is not a valid xs:float"
        );
        assert_eq!(convert::from_f64(f64::NAN), "NaN");
        assert_eq!(convert::from_f32(f32::NAN), "NaN");
        assert_eq!(convert::encode_name("_x1G_"), "_x1G_");
        assert_eq!(convert::encode_name("_x1234"), "_x1234");
        assert_eq!(convert::decode_name("_x1F642_"), "\u{1f642}");
    }

    #[test]
    fn former_doctest_examples() {
        assert_eq!(convert::to_i64(" \t+42\n"), Ok(42));
        assert_eq!(convert::from_i64(-42), "-42");
        assert_eq!(convert::from_u64(42), "42");
        assert!(convert::to_u8("256").is_err());
        let error = convert::to_bool("yes").unwrap_err();
        assert!(error.is_invalid_boolean());
        assert_eq!(error.xsd_type(), "boolean");
        assert_eq!(
            convert::collapse_whitespace(" \t first \n second \r "),
            "first second"
        );
        assert_eq!(convert::to_bool(" \t1\n"), Ok(true));
        assert_eq!(convert::from_bool(convert::to_bool("1").unwrap()), "true");
        assert_eq!(convert::from_f64(convert::to_f64(" INF ").unwrap()), "INF");
        assert_eq!(convert::to_f32("-INF").unwrap(), f32::NEG_INFINITY);
        assert_eq!(convert::from_f32(f32::NAN), "NaN");
        let local = "invoice:item name";
        let encoded = convert::encode_ncname(local);
        assert!(convert::is_ncname(&encoded));
        assert_eq!(convert::decode_name(&encoded), local);
        assert!(convert::is_name("invoice:item"));
        assert!(!convert::is_ncname("invoice:item"));
        assert!(convert::is_name(convert::encode_name("1 bad")));
    }

    #[test]
    fn canonical_forms_are_idempotent() {
        for (lexical, canonical) in [(" 1 ", "true"), ("0", "false"), (" true ", "true")] {
            assert_eq!(
                convert::from_bool(convert::to_bool(lexical).unwrap()),
                canonical
            );
            assert_eq!(
                convert::from_bool(convert::to_bool(canonical).unwrap()),
                canonical
            );
        }
        for (lexical, canonical) in [(" +00042 ", "42"), ("-0007", "-7"), ("0", "0")] {
            assert_eq!(
                convert::from_i64(convert::to_i64(lexical).unwrap()),
                canonical
            );
            assert_eq!(
                convert::from_i64(convert::to_i64(canonical).unwrap()),
                canonical
            );
        }
        for (lexical, canonical) in [("0007", "7"), ("255", "255")] {
            assert_eq!(
                convert::from_u64(convert::to_u64(lexical).unwrap()),
                canonical
            );
            assert_eq!(
                convert::from_u64(convert::to_u64(canonical).unwrap()),
                canonical
            );
        }
        for (lexical, canonical) in [
            (" +INF ", "INF"),
            ("-INF", "-INF"),
            ("NaN", "NaN"),
            ("1.5E3", "1500"),
        ] {
            assert_eq!(
                convert::from_f64(convert::to_f64(lexical).unwrap()),
                canonical
            );
            assert_eq!(
                convert::from_f64(convert::to_f64(canonical).unwrap()),
                canonical
            );
        }
        for (lexical, canonical) in [("+INF", "INF"), ("1.25e2", "125")] {
            assert_eq!(
                convert::from_f32(convert::to_f32(lexical).unwrap()),
                canonical
            );
            assert_eq!(
                convert::from_f32(convert::to_f32(canonical).unwrap()),
                canonical
            );
        }
    }

    #[test]
    fn conversion_edges_cover_all_converters() {
        let err = convert::to_bool("maybe").unwrap_err();
        assert_eq!(err.to_string(), "\"maybe\" is not a valid xs:boolean");
        assert_eq!(convert::to_i8(" +127 ").unwrap(), 127);
        assert_eq!(convert::to_i16("-32768").unwrap(), -32768);
        assert_eq!(convert::to_i32("2147483647").unwrap(), 2_147_483_647);
        assert_eq!(convert::to_i64("-9223372036854775808").unwrap(), i64::MIN);
        assert_eq!(
            convert::to_i128("+170141183460469231731687303715884105727").unwrap(),
            i128::MAX
        );
        assert_eq!(convert::to_u8("255").unwrap(), 255);
        assert_eq!(convert::to_u16("65535").unwrap(), 65_535);
        assert_eq!(convert::to_u32("4294967295").unwrap(), u32::MAX);
        assert_eq!(convert::to_u64("18446744073709551615").unwrap(), u64::MAX);
        assert_eq!(
            convert::to_u128("340282366920938463463374607431768211455").unwrap(),
            u128::MAX
        );
        assert!(convert::to_i16("32768").is_err());
        assert!(convert::to_u32("-1").is_err());
        assert!(convert::to_f32("+INF").unwrap().is_infinite());
        assert!(convert::to_f32("-INF").unwrap().is_sign_negative());
        assert!(convert::to_f32("NaN").unwrap().is_nan());
        assert_eq!(convert::to_f32("1.25e2").unwrap(), 125.0);
        assert!(convert::to_f32("1e").is_err());
        assert!(convert::to_f64("1e+").is_err());
        assert_eq!(convert::from_f32(f32::INFINITY), "INF");
        assert_eq!(convert::from_f32(f32::NEG_INFINITY), "-INF");
        assert_eq!(convert::from_f32(1.5), "1.5");
        assert_eq!(convert::from_f64(1.5), "1.5");
        assert_eq!(convert::from_i64(-7), "-7");
        assert_eq!(convert::from_u64(7), "7");
        assert_eq!(convert::encode_name("_x41_"), "_x005F_x41_");
        assert_eq!(convert::decode_name("_x110000_"), "_x110000_");
        assert_eq!(convert::decode_name("_x41"), "_x41");
        assert!(convert::is_name("p:name"));
        assert!(!convert::is_name("1name"));
        assert!(convert::is_ncname("name"));
        assert!(!convert::is_ncname("p:name"));
    }

    #[test]
    fn owned_strings_work_in_public_conversions() {
        assert_eq!(convert::collapse_whitespace(String::from(" a  b ")), "a b");
        assert_eq!(convert::to_bool(String::from("true")), Ok(true));
        assert_eq!(convert::to_i32(String::from("42")), Ok(42));
        assert_eq!(convert::to_f64(String::from("1.5")), Ok(1.5));
        assert_eq!(
            convert::decode_name(convert::encode_name(String::from("a b"))),
            "a b"
        );
        assert!(convert::is_ncname(Box::<str>::from("item")));
    }

    #[test]
    fn boolean_round_trip_and_forms() {
        assert_eq!(convert::to_bool("true").unwrap(), true);
        assert_eq!(convert::to_bool(" 1 ").unwrap(), true);
        assert_eq!(convert::to_bool("false").unwrap(), false);
        assert_eq!(convert::to_bool("0").unwrap(), false);
        assert!(convert::to_bool("True").is_err());
        assert!(convert::to_bool("yes").is_err());
        assert_eq!(convert::from_bool(true), "true");
        assert_eq!(convert::from_bool(false), "false");
    }

    #[test]
    fn errors_expose_conversion_classification() {
        let boolean = convert::to_bool("yes").unwrap_err();
        assert!(boolean.is_invalid_boolean());
        assert!(!boolean.is_invalid_integer());
        assert_eq!(boolean.xsd_type(), "boolean");
        assert_eq!(boolean.message(), "\"yes\" is not a valid xs:boolean");

        let integer = convert::to_u8("256").unwrap_err();
        assert!(integer.is_invalid_integer());
        assert_eq!(integer.xsd_type(), "unsignedByte");
        let float = convert::to_f64("inf").unwrap_err();
        assert!(float.is_invalid_float());
        assert_eq!(float.xsd_type(), "double");
        let f32_err = convert::to_f32("1e").unwrap_err();
        assert!(f32_err.is_invalid_float());
        assert_eq!(f32_err.xsd_type(), "float");
    }

    #[test]
    fn integers_parse_range_and_sign() {
        assert_eq!(convert::to_i32("  +42 ").unwrap(), 42);
        assert_eq!(convert::to_i64("-9000000000").unwrap(), -9_000_000_000);
        assert_eq!(convert::to_u8("255").unwrap(), 255);
        assert!(convert::to_u8("256").is_err()); // out of range
        assert!(convert::to_i32("4.0").is_err()); // not an integer
        assert!(convert::to_u32("-1").is_err()); // negative unsigned
        assert!(convert::to_i32("").is_err());
    }

    #[test]
    fn to_i32_rejects_empty_and_non_digit() {
        assert!(convert::to_i32("").is_err());
        assert!(convert::to_i32("12a").is_err());
        assert!(convert::to_i32("abc").is_err());
    }

    #[test]
    fn to_i32_accepts_valid_integers() {
        assert_eq!(convert::to_i32("42").unwrap(), 42);
        assert_eq!(convert::to_i32("+7").unwrap(), 7);
        assert_eq!(convert::to_i32("-5").unwrap(), -5);
    }

    #[test]
    fn to_u64_rejects_empty_and_non_digit() {
        assert!(convert::to_u64("").is_err());
        assert!(convert::to_u64("12a").is_err());
    }

    #[test]
    fn doubles_accept_xsd_specials_but_reject_rust_spellings() {
        assert!(convert::to_f64("INF").unwrap().is_infinite());
        assert!(convert::to_f64("-INF").unwrap() < 0.0);
        assert!(convert::to_f64("NaN").unwrap().is_nan());
        assert_eq!(convert::to_f64("1.5e3").unwrap(), 1500.0);
        assert_eq!(convert::to_f64(" -0.25 ").unwrap(), -0.25);
        // Rust accepts these, XSD does not:
        assert!(convert::to_f64("inf").is_err());
        assert!(convert::to_f64("infinity").is_err());
        assert!(convert::to_f64("nan").is_err());
        assert!(convert::to_f64(".").is_err());
        assert_eq!(convert::from_f64(f64::INFINITY), "INF");
        assert_eq!(convert::from_f64(f64::NEG_INFINITY), "-INF");
        assert_eq!(convert::from_f64(f64::NAN), "NaN");
        assert_eq!(convert::from_f32(f32::NAN), "NaN");
        assert_eq!(convert::from_f64(1.5), "1.5");
    }

    #[test]
    fn collapse_whitespace_trims_and_collapses() {
        assert_eq!(convert::collapse_whitespace("  a \t b\n c  "), "a b c");
        assert_eq!(convert::collapse_whitespace(""), "");
        assert_eq!(convert::collapse_whitespace("   "), "");
    }

    #[test]
    fn name_encode_decode_round_trips() {
        let cases = [
            "hello",         // already valid
            "order id",      // space
            "3abc",          // leading digit
            "a:b",           // colon (valid in Name)
            "café",          // non-ASCII (valid NameChar)
            "a-b_c.d",       // punctuation mix
            "weird<>&chars", // illegal chars
            "_x0041_",       // looks like an escape for 'A' — must be escaped so decode is exact
        ];
        for s in cases {
            let enc = convert::encode_name(s);
            assert!(
                convert::is_name(&enc),
                "encoded {s:?} -> {enc:?} is not a valid Name"
            );
            assert_eq!(
                convert::decode_name(&enc),
                s,
                "round-trip failed for {s:?} (enc {enc:?})"
            );
        }
    }

    #[test]
    fn ncname_encoding_escapes_colon() {
        let enc = convert::encode_ncname("a:b");
        assert!(convert::is_ncname(&enc));
        assert!(!enc.contains(':'));
        assert_eq!(convert::decode_name(&enc), "a:b");
        // A plain Name keeps the colon.
        assert!(convert::encode_name("a:b").contains(':'));
    }

    #[test]
    fn known_encoded_forms() {
        // Space is U+0020, leading digit '3' is U+0033.
        assert_eq!(convert::encode_name("a b"), "a_x0020_b");
        assert_eq!(convert::encode_name("3d"), "_x0033_d");
        assert_eq!(convert::decode_name("a_x0020_b"), "a b");
        assert_eq!(convert::decode_name("é€😀"), "é€😀");
    }
}
