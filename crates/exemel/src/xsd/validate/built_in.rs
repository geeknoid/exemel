//! Built-in XSD simple types and their lexical validation.

use crate::chars;
use crate::chars::is_language;
use crate::local_name;
use alloc::format;
use alloc::string::String;
#[cfg(test)]
use alloc::string::ToString;

/// A supported built-in XSD simple type. Unknown built-ins fall back to [`BuiltIn::String`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) enum BuiltIn {
    String,
    NormalizedString,
    Token,
    Boolean,
    Decimal,
    Double,
    Float,
    Integer,
    Int,
    Long,
    Short,
    Byte,
    NonNegativeInteger,
    PositiveInteger,
    NonPositiveInteger,
    NegativeInteger,
    UnsignedLong,
    UnsignedInt,
    UnsignedShort,
    UnsignedByte,
    Date,
    Time,
    DateTime,
    DateTimeStamp,
    Duration,
    YearMonthDuration,
    DayTimeDuration,
    GYear,
    GMonth,
    GDay,
    GYearMonth,
    GMonthDay,
    Name,
    NcName,
    NmToken,
    NmTokens,
    QName,
    Notation,
    HexBinary,
    Base64Binary,
    AnyUri,
    Language,
    Error,
    Unsupported,
}

impl BuiltIn {
    /// Resolve an XSD type name (with or without an `xs:` prefix) to a built-in.
    pub(super) fn resolve(name: &str) -> Self {
        match local_name(name) {
            "string" | "anySimpleType" | "anyAtomicType" => Self::String,
            "normalizedString" => Self::NormalizedString,
            "token" => Self::Token,
            "boolean" => Self::Boolean,
            "decimal" => Self::Decimal,
            "double" => Self::Double,
            "float" => Self::Float,
            "integer" => Self::Integer,
            "int" => Self::Int,
            "long" => Self::Long,
            "short" => Self::Short,
            "byte" => Self::Byte,
            "nonNegativeInteger" => Self::NonNegativeInteger,
            "positiveInteger" => Self::PositiveInteger,
            "nonPositiveInteger" => Self::NonPositiveInteger,
            "negativeInteger" => Self::NegativeInteger,
            "unsignedLong" => Self::UnsignedLong,
            "unsignedInt" => Self::UnsignedInt,
            "unsignedShort" => Self::UnsignedShort,
            "unsignedByte" => Self::UnsignedByte,
            "date" => Self::Date,
            "time" => Self::Time,
            "dateTime" => Self::DateTime,
            "dateTimeStamp" => Self::DateTimeStamp,
            "duration" => Self::Duration,
            "yearMonthDuration" => Self::YearMonthDuration,
            "dayTimeDuration" => Self::DayTimeDuration,
            "gYear" => Self::GYear,
            "gMonth" => Self::GMonth,
            "gDay" => Self::GDay,
            "gYearMonth" => Self::GYearMonth,
            "gMonthDay" => Self::GMonthDay,
            "Name" => Self::Name,
            "NCName" | "ID" | "IDREF" | "ENTITY" => Self::NcName,
            "NMTOKEN" => Self::NmToken,
            "NMTOKENS" | "IDREFS" | "ENTITIES" => Self::NmTokens,
            "QName" => Self::QName,
            "anyURI" => Self::AnyUri,
            "language" => Self::Language,
            "error" => Self::Error,
            "NOTATION" => Self::Notation,
            "hexBinary" => Self::HexBinary,
            "base64Binary" => Self::Base64Binary,
            _ => Self::Unsupported,
        }
    }

    /// The canonical XSD local name of this built-in (e.g. `string`, `dateTime`).
    pub(super) fn xsd_name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::NormalizedString => "normalizedString",
            Self::Token => "token",
            Self::Boolean => "boolean",
            Self::Decimal => "decimal",
            Self::Double => "double",
            Self::Float => "float",
            Self::Integer => "integer",
            Self::Int => "int",
            Self::Long => "long",
            Self::Short => "short",
            Self::Byte => "byte",
            Self::NonNegativeInteger => "nonNegativeInteger",
            Self::PositiveInteger => "positiveInteger",
            Self::NonPositiveInteger => "nonPositiveInteger",
            Self::NegativeInteger => "negativeInteger",
            Self::UnsignedLong => "unsignedLong",
            Self::UnsignedInt => "unsignedInt",
            Self::UnsignedShort => "unsignedShort",
            Self::UnsignedByte => "unsignedByte",
            Self::Date => "date",
            Self::Time => "time",
            Self::DateTime => "dateTime",
            Self::DateTimeStamp => "dateTimeStamp",
            Self::Duration => "duration",
            Self::YearMonthDuration => "yearMonthDuration",
            Self::DayTimeDuration => "dayTimeDuration",
            Self::GYear => "gYear",
            Self::GMonth => "gMonth",
            Self::GDay => "gDay",
            Self::GYearMonth => "gYearMonth",
            Self::GMonthDay => "gMonthDay",
            Self::Name => "Name",
            Self::NcName => "NCName",
            Self::NmToken => "NMTOKEN",
            Self::NmTokens => "NMTOKENS",
            Self::QName => "QName",
            Self::Notation => "NOTATION",
            Self::HexBinary => "hexBinary",
            Self::Base64Binary => "base64Binary",
            Self::AnyUri => "anyURI",
            Self::Language => "language",
            Self::Error => "error",
            Self::Unsupported => "unsupported",
        }
    }

    /// The value space this built-in belongs to. Two atomic values compare equal for
    /// identity-constraint purposes only when their primitive value spaces match, so the
    /// entire decimal-derived integer family shares one space, whereas `float`, `double`
    /// and `boolean` each own theirs. Remaining primitives are their own value space.
    pub(super) fn value_space(self) -> &'static str {
        match self {
            Self::Decimal
            | Self::Integer
            | Self::Int
            | Self::Long
            | Self::Short
            | Self::Byte
            | Self::NonNegativeInteger
            | Self::PositiveInteger
            | Self::NonPositiveInteger
            | Self::NegativeInteger
            | Self::UnsignedLong
            | Self::UnsignedInt
            | Self::UnsignedShort
            | Self::UnsignedByte => "decimal",
            Self::String
            | Self::NormalizedString
            | Self::Token
            | Self::Name
            | Self::NcName
            | Self::NmToken
            | Self::NmTokens
            | Self::Language
            | Self::AnyUri => "string",
            Self::DateTime | Self::DateTimeStamp => "dateTime",
            Self::Duration | Self::YearMonthDuration | Self::DayTimeDuration => "duration",
            other => other.xsd_name(),
        }
    }

    /// Validate that `text` is a legal lexical form of this built-in type.
    pub(super) fn validate_lexical(self, text: &str) -> Result<(), String> {
        let t = xml_trim(text);
        let ok = match self {
            Self::String | Self::NormalizedString | Self::Token | Self::AnyUri => true,
            Self::Boolean => crate::xsd::convert::parse_bool_lexical(t).is_some(),
            Self::Decimal => is_decimal(t),
            Self::Double | Self::Float => is_xsd_double(t),
            Self::Integer => is_integer(t),
            Self::Int => in_range(t, i64::from(i32::MIN), i64::from(i32::MAX)),
            Self::Long => in_range(t, i64::MIN, i64::MAX),
            Self::Short => in_range(t, i64::from(i16::MIN), i64::from(i16::MAX)),
            Self::Byte => in_range(t, i64::from(i8::MIN), i64::from(i8::MAX)),
            Self::NonNegativeInteger => is_integer(t) && !is_negative(t),
            Self::UnsignedLong => in_unsigned_range(t, u128::from(u64::MAX)),
            Self::UnsignedInt => in_unsigned_range(t, u128::from(u32::MAX)),
            Self::UnsignedShort => in_unsigned_range(t, u128::from(u16::MAX)),
            Self::UnsignedByte => in_unsigned_range(t, u128::from(u8::MAX)),
            Self::PositiveInteger => is_integer(t) && !is_negative(t) && !is_zero_integer(t),
            Self::NonPositiveInteger => is_integer(t) && (is_negative(t) || is_zero_integer(t)),
            Self::NegativeInteger => {
                let negative_integer = is_integer(t) && is_negative(t);
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The unchanged integer-and-negative gate already rejects every zero integer, so its second pure zero check cannot change the result.")]
                negative_integer
                    && !
                    // #[gamma::skip(call.replace_with_default, tag = "equivalent", reason = "is_negative already rejects every zero integer, so this second zero check always returns false when evaluated.")]
                    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "is_negative already rejects every zero integer, so defaulting the repeated pure zero check preserves its false result.")]
                    is_zero_integer(t)
            }
            Self::Date => is_date(t),
            Self::Time => is_time(t),
            Self::DateTime => is_date_time(t),
            Self::DateTimeStamp => is_date_time(t) && has_timezone(t),
            Self::Duration => is_duration(t),
            Self::YearMonthDuration => is_year_month_duration(t),
            Self::DayTimeDuration => is_day_time_duration(t),
            Self::GYear => is_g_year(t),
            Self::GMonth => is_g_month(t),
            Self::GDay => is_g_day(t),
            Self::GYearMonth => is_g_year_month(t),
            Self::GMonthDay => is_g_month_day(t),
            Self::Name => is_name(t, true),
            Self::QName | Self::Notation => is_qname_lexical(t),
            Self::NcName => is_name(t, false),
            Self::NmToken => is_nmtoken(t),
            Self::NmTokens => {
                let mut any = false;
                let all_valid = t
                    .split(
                        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "split checks set membership over the delimiter array, so element order does not affect the result.")]
                        [' ', '\t', '\r', '\n'],
                    )
                    .filter(|tok| !tok.is_empty())
                    .all(|tok| {
                        any = true;
                        is_nmtoken(tok)
                    });
                any && all_valid
            }
            Self::HexBinary => is_hex_binary(t),
            Self::Base64Binary => base64_octet_len(t).is_some(),
            Self::Language => is_language(t),
            Self::Error | Self::Unsupported => false,
        };
        if ok {
            Ok(())
        } else {
            Err(format!("{t:?} is not a valid {self:?}"))
        }
    }
}

/// Trim leading/trailing **XML** whitespace (`#x20 #x9 #xD #xA`) — *not* Rust's `str::trim`, whose
/// notion of whitespace is Unicode's. `U+00A0` (and every other Unicode space) is an ordinary
/// character in XML: `<n>&#xA0;5</n>` is **not** the `xs:int` 5, and stripping it here would accept
/// a value that any consumer re-parsing the raw lexical form would reject.
fn xml_trim(s: &str) -> &str {
    let is_space = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The fallback trim returns the identical slice when neither endpoint needs trimming.")]
    s.as_bytes().first().is_some_and(|byte| !is_space(byte))
        && s.as_bytes().last().is_some_and(|byte| !is_space(byte))
    {
        return s;
    }
    s.trim_matches(chars::is_whitespace)
}

/// Parse a non-negative integer lexical form, ignoring a leading sign.
///
/// Callers reach this only after `is_negative` has ruled out a negative *value*, so a `-` here
/// can only be the `"-0"` form, which XSD admits for the unsigned types and which must keep
/// validating.
fn parse_nonnegative_u128(t: &str) -> Option<u128> {
    let negative = t.starts_with('-');
    let s = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character array is an unordered strip_prefix membership pattern.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    if
    // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Parsing the empty digit string as u128 still returns Err, propagated to None by ok()?.")]
    s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    }
    let value = s.parse::<u128>().ok()?;
    (!negative || value == 0).then_some(value)
}

/// Whether an integer lexical form is within `[min, max]` (inclusive).
///
/// `i128` rather than an arbitrary-precision parse: every type routed here is bounded by `i64` or
/// narrower, so `i128` holds any in-range value with room to spare, and a lexical form too large
/// for `i128` is out of range by construction — which is the same verdict the failed parse gives.
fn in_range(t: &str, min: i64, max: i64) -> bool {
    let negative = t.as_bytes().first() == Some(&b'-');
    let s = match t.as_bytes().first() {
        Some(b'+' | b'-') => t.get(1..).unwrap_or_default(),
        _ => t,
    };
    if s.is_empty() {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let mut magnitude: u64 = 0;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        }
        // A magnitude beyond `u64` is beyond every `i64` bound, so overflow is out of range.
        let Some(next) = magnitude
            .checked_mul(10)
            .and_then(|m| m.checked_add(u64::from(b - b'0')))
        else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
        };
        magnitude = next;
    }
    let n = if negative {
        -i128::from(magnitude)
    } else {
        i128::from(magnitude)
    };
    (i128::from(min)..=i128::from(max)).contains(&n)
}

fn unsigned_digits(t: &str) -> &str {
    t.strip_prefix(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character array is an unordered strip_prefix membership pattern.")]
        ['+', '-'],
    )
    .unwrap_or(t)
    .trim_start_matches('0')
}

fn is_negative(t: &str) -> bool {
    t.starts_with('-') && !is_zero_integer(t)
}

fn is_zero_integer(t: &str) -> bool {
    unsigned_digits(t).is_empty()
}

/// Whether a non-negative integer lexical form is at most the native bound `max`.
fn in_unsigned_range(t: &str, max: u128) -> bool {
    parse_nonnegative_u128(t).is_some_and(|n| n <= max)
}

fn is_integer(t: &str) -> bool {
    let s = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character array is an unordered strip_prefix membership pattern.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(in crate::xsd) fn is_xsd_double(t: &str) -> bool {
    // XSD 1.1 added "+INF" to the float/double lexical space (XSD 1.0 had only INF/-INF/NaN).
    // exemel applies the 1.1 lexical space uniformly (as it does for the year 0000), so "+INF" is
    // accepted (XSTS DataTypes_w3c/float018, double018 — valid in 1.1). The numeral case shares
    // the scientific-notation scanner in `convert`.
    matches!(t, "INF" | "+INF" | "-INF" | "NaN") || crate::xsd::convert::is_double_numeral(t)
}

/// A conservative `anyURI` lexical check for XSD 1.0 (RFC 2396/3986). XSD 1.1 relaxed `anyURI` to
/// accept essentially any string, so this is applied only under 1.0. It rejects the unambiguous
/// violations that cannot occur in any valid URI reference: an unescaped backslash, a malformed
/// percent-escape (`%` not followed by two hex digits), and a malformed scheme — a `:` appearing in
/// the first segment (before any `/`, `?` or `#`) whose preceding text is not a valid scheme
/// (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`). Everything else stays accepted to avoid false
/// negatives on the genuinely-ambiguous cases (XSTS `DataTypes_w3c/anyURI_a001` digit-scheme,
/// `anyURI_a003` empty-scheme, `anyURI_b004` lone `%`, `anyURI_b006` backslashes).
#[rustfmt::skip]
pub(super) fn is_any_uri(t: &str) -> bool {
    let bytes = t.as_bytes();
    let mut i = 0;
    let mut first_segment = true;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false,
            b'%' => {
                if i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit()
                {
                    return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting the percent-escape advance leaves the URI scanner at the same escape")]
                i +=
                    // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "A zero percent-escape advance leaves the URI scanner at the same escape")]
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The two escape suffix bytes were validated as ASCII hex digits; visiting one again only executes the inert ordinary-byte branch")]
                    // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "The two escape suffix bytes were validated as ASCII hex digits; visiting them again only executes the inert ordinary-byte branch")]
                    3;
                continue;
            }
            // A `:` in the first segment marks a scheme; the preceding text must be a valid scheme.
            b':' if first_segment => {
                if !scheme_is_valid(&bytes[..i]) {
                    return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
                    false;
                }
                first_segment =
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                    false;
            }
            // `/`, `?`, `#` end the first segment without a scheme — the rest is a path/query/frag.
            b'/' | b'?' | b'#' => first_segment =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The bool default is false, exactly the original value")]
                false,
            _ => {}
        }
        // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "Removing the byte advance leaves the URI scanner on the same byte")]
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Removing the byte advance leaves the URI scanner on the same byte")]
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "default_after still performs the scan advance and replaces only its unit return value with unit.")]
        advance_byte_scan(&mut i);
    }
    true
}

/// Advance the URI byte-scan cursor.
///
/// Kept out of mutation testing because a zero advance would make the scan loop forever.
// #[gamma::skip(fn_value.unit, tag = "timeout", reason = "Removing the byte advance repeats the same URI byte indefinitely.")]
fn advance_byte_scan(i: &mut usize) {
    // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Deleting the increment repeats the same URI byte indefinitely.")]
    *i +=
        // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Adding zero prevents URI byte-scan progress.")]
        1;
}

/// Whether `scheme` matches RFC 3986 `scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`.
fn scheme_is_valid(scheme: &[u8]) -> bool {
    let Some((&first, rest)) = scheme.split_first() else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false; // empty scheme (a leading `:`)
    };
    first.is_ascii_alphabetic()
        && rest
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn is_decimal(t: &str) -> bool {
    let s = t
        .strip_prefix(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The character array is an unordered strip_prefix membership pattern.")]
            ['+', '-'],
        )
        .unwrap_or(t);
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An empty body executes no loop iterations, leaving the final seen_digit false.")]
    s.is_empty() {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    }
    let mut seen_dot = false;
    let mut seen_digit = false;
    for b in s.bytes() {
        match b {
            b'0'..=b'9' => seen_digit = true,
            b'.' if !seen_dot => seen_dot = true,
            _ => {
                return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
            false;
            }
        }
    }
    seen_digit
}

fn is_name(t: &str, allow_colon: bool) -> bool {
    // xs:Name/xs:NCName use the exact XML NameStartChar/NameChar tables; NCName additionally
    // excludes the colon (XSTS XmlVersions, Name/NCName datatype tests).
    let start = |c: char| (allow_colon || c != ':') && chars::is_name_start(c);
    let rest = |c: char| (allow_colon || c != ':') && chars::is_name_char(c);
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    start(first) && chars.all(rest)
}

fn is_qname_lexical(t: &str) -> bool {
    match t.split_once(':') {
        // `is_name(_, false)` already rejects an empty part and any colon, so a lexical QName is
        // exactly a colon-free name on each side of the *first* colon: `a:b:c` fails because the
        // local part still holds one.
        Some((prefix, local)) => {
            is_name(
                prefix,
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "split_once guarantees the prefix has no colon, so allowing colons cannot change its validation.")]
                false,
            ) && is_name(local, false)
        }
        None => is_name(
            t,
            // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="split_once returned None, proving this string has no colon; allowing colons cannot change its lexical validation.")]
            false,
        ),
    }
}

fn is_nmtoken(t: &str) -> bool {
    // xs:NMTOKEN is one or more XML NameChars (which include the colon).
    !t.is_empty() && t.chars().all(chars::is_name_char)
}

/// Split a trailing timezone (`Z` or `±HH:MM`) off a date/time lexical value, returning the body
/// and the signed offset in minutes (`None` when no well-formed timezone suffix is present). The
/// minutes digits must be `00`-`59`; the ±14:00 *magnitude* is a separate check (see
/// [`tz_offset_in_range`]), so a shaped-but-out-of-range offset is still returned here.
pub(super) fn split_timezone(v: &str) -> (&str, Option<i64>) {
    if let Some(body) = v.strip_suffix('Z') {
        return (body, Some(0));
    }
    let bytes = v.as_bytes();
    if v.len() >= 6 {
        let i = v.len() - 6;
        let t = &bytes[i..];
        if matches!(t[0], b'+' | b'-')
            && t[3] == b':'
            && t[1].is_ascii_digit()
            && t[2].is_ascii_digit()
            && t[4].is_ascii_digit()
            && t[5].is_ascii_digit()
        {
            let hh = i64::from((t[1] - b'0') * 10 + (t[2] - b'0'));
            let mm = i64::from((t[4] - b'0') * 10 + (t[5] - b'0'));
            if mm <= 59 {
                let sign = if t[0] == b'-' { -1 } else { 1 };
                return (&v[..i], Some(sign * (hh * 60 + mm)));
            }
        }
    }
    (v, None)
}

/// Whether a timezone offset (in minutes) is within XSD's valid ±14:00 range.
fn tz_offset_in_range(minutes: i64) -> bool {
    minutes.abs() <= 14 * 60
}

fn strip_tz(s: &str) -> Option<&str> {
    match split_timezone(s) {
        (body, Some(minutes)) => tz_offset_in_range(minutes).then_some(body),
        (body, None) => Some(body),
    }
}

fn has_timezone(s: &str) -> bool {
    split_timezone(s).1.is_some()
}

fn is_date(t: &str) -> bool {
    // Strip the trailing timezone, then validate the `-?CCYY-MM-DD` body via the shared parser.
    // The optional leading `-` (BCE) is *not* stripped here: `parse_date` already handles it, and
    // stripping it a second time made `--2000-01-01` (two sign characters) a valid `xs:date`.
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_date(body).is_some()
}

fn is_time(t: &str) -> bool {
    // HH:MM:SS with optional fractional seconds and optional timezone, validated via the shared
    // parser.
    let Some(stripped) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_time(stripped).is_some()
}

fn is_date_time(t: &str) -> bool {
    match t.split_once('T') {
        // An `xs:dateTime` carries at most one timezone, at the very end. Validating the date part
        // with `is_date` (which tolerates one) accepted `2000-01-01+05:00T12:00:00`.
        Some((date, time)) => !has_timezone(date) && is_date(date) && is_time(time),
        None => false,
    }
}

fn is_g_year(t: &str) -> bool {
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    // Year 0000 is permitted (XSD 1.1; leniently accepted for 1.0 too); leading-zero strictness is
    // deferred to canonicalization (see `datetime::GYearMonth::canonical_year_ok`).
    super::datetime::parse_g_year_month(body, false).is_some()
}

fn is_g_month(t: &str) -> bool {
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_g_month(body).is_some()
}

fn is_g_day(t: &str) -> bool {
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_g_day(body).is_some()
}

fn is_g_year_month(t: &str) -> bool {
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_g_year_month(body, true).is_some()
}

fn is_g_month_day(t: &str) -> bool {
    let Some(body) = strip_tz(t) else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The bool default is exactly false.")]
        false;
    };
    super::datetime::parse_g_month_day(body).is_some()
}

fn is_duration(t: &str) -> bool {
    super::datetime::parse_duration(t).is_some()
}

fn is_year_month_duration(t: &str) -> bool {
    super::datetime::parse_duration(t).is_some_and(|d| !d.has_day_time)
}

fn is_day_time_duration(t: &str) -> bool {
    super::datetime::parse_duration(t).is_some_and(|d| !d.has_year_month)
}

fn is_hex_binary(t: &str) -> bool {
    t.len().is_multiple_of(2) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn base64_octet_len(t: &str) -> Option<usize> {
    let s: String = t.chars().filter(|c| !chars::is_whitespace(*c)).collect();
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general base64 path also returns Some(0) for empty input: no padding and no bytes.")]
    s.is_empty() {
        return Some(0);
    }
    if !s.len().is_multiple_of(4) {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    }
    let bytes = s.as_bytes();
    let mut padding = 0;
    if bytes.ends_with(b"==") {
        padding = 2;
    } else if bytes.ends_with(b"=") {
        padding = 1;
    }
    for (i, &b) in bytes.iter().enumerate() {
        let is_pad = b == b'=';
        if is_pad {
            if i < bytes.len() - padding {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
                None;
            }
        } else if !matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/') {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
            None;
        }
    }
    // XSD base64Binary lexical space: the character immediately before the padding must have its
    // unused low bits zero (the spec's Base64Binary regex restricts that character set) — e.g. a
    // single `=` must be preceded by a char whose 6-bit value is a multiple of 4 (XSTS
    // DataTypes_w3c/base64Binary_enumeration003). Only the low two/four bits of that 6-bit value
    // are ever asked about, and both `+` (62) and `/` (63) carry every bit either mask covers, so
    // the two need not be told apart here.
    let b64_val = |b: u8| -> u8 {
        match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' =>
            // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "Adding instead of subtracting ASCII zero changes the value by 96, divisible by both low-bit masks 4 and 16.")]
            {
                b -
                    // #[gamma::skip(literal.byte_to_nul, tag = "equivalent", reason = "Removing ASCII zero changes the value by 48, divisible by both low-bit masks 4 and 16.")]
                    b'0'
                    + 52
            }
            _ =>
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Both 63 and 62 have nonzero low two and low four bits; either rejects padding after plus or slash.")]
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Both 63 and 1 have nonzero low two and low four bits; either rejects padding after plus or slash.")]
            {
                63
            }
        }
    };
    if padding == 1 && b64_val(bytes[bytes.len() - 2]) & 0b11 != 0 {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    }
    if padding == 2 && b64_val(bytes[bytes.len() - 3]) & 0b1111 != 0 {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The Option default is exactly None.")]
        None;
    }
    Some((s.len() / 4) * 3 - padding)
}

#[cfg(test)]
#[expect(
    clippy::assertions_on_result_states,
    clippy::too_many_lines,
    reason = "test code"
)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_resolves_to_its_canonical_name_and_checks_lexical_space() {
        let cases = [
            (BuiltIn::String, "xs:string", "any text", "\u{0}"),
            (
                BuiltIn::NormalizedString,
                "normalizedString",
                "line one",
                "still accepted lexically",
            ),
            (BuiltIn::Token, "token", "many words", "still accepted"),
            (BuiltIn::Boolean, "boolean", "true", "yes"),
            (BuiltIn::Decimal, "decimal", "-12.30", "1.2.3"),
            (BuiltIn::Double, "double", "-1.2E+3", "nan"),
            (BuiltIn::Float, "float", "INF", "Infinity"),
            (BuiltIn::Integer, "integer", "+00042", "42.0"),
            (BuiltIn::Int, "int", "2147483647", "2147483648"),
            (
                BuiltIn::Long,
                "long",
                "-9223372036854775808",
                "9223372036854775808",
            ),
            (BuiltIn::Short, "short", "-32768", "-32769"),
            (BuiltIn::Byte, "byte", "127", "128"),
            (
                BuiltIn::NonNegativeInteger,
                "nonNegativeInteger",
                "+0",
                "-1",
            ),
            (BuiltIn::PositiveInteger, "positiveInteger", "1", "0"),
            (BuiltIn::NonPositiveInteger, "nonPositiveInteger", "-1", "1"),
            (BuiltIn::NegativeInteger, "negativeInteger", "-1", "-0"),
            (
                BuiltIn::UnsignedLong,
                "unsignedLong",
                "18446744073709551615",
                "18446744073709551616",
            ),
            (
                BuiltIn::UnsignedInt,
                "unsignedInt",
                "4294967295",
                "4294967296",
            ),
            (BuiltIn::UnsignedShort, "unsignedShort", "65535", "65536"),
            (BuiltIn::UnsignedByte, "unsignedByte", "255", "256"),
            (BuiltIn::Date, "date", "2000-02-29Z", "1900-02-29"),
            (BuiltIn::Time, "time", "24:00:00+14:00", "24:00:01"),
            (
                BuiltIn::DateTime,
                "dateTime",
                "2026-07-15T20:26:28-05:30",
                "2026-07-15 20:26:28",
            ),
            (
                BuiltIn::DateTimeStamp,
                "dateTimeStamp",
                "2026-07-15T20:26:28Z",
                "2026-07-15T20:26:28",
            ),
            (BuiltIn::Duration, "duration", "-P1Y2M3DT4H5M6.7S", "P"),
            (
                BuiltIn::YearMonthDuration,
                "yearMonthDuration",
                "P1Y2M",
                "P1DT2H",
            ),
            (BuiltIn::DayTimeDuration, "dayTimeDuration", "P1DT2H", "P1Y"),
            (BuiltIn::GYear, "gYear", "-2026Z", "202"),
            (BuiltIn::GMonth, "gMonth", "--12+00:00", "--13"),
            (BuiltIn::GDay, "gDay", "---31", "---32"),
            (BuiltIn::GYearMonth, "gYearMonth", "2026-07", "2026-00"),
            (BuiltIn::GMonthDay, "gMonthDay", "--02-29", "--02-30"),
            (BuiltIn::Name, "Name", "p:name", "1name"),
            (BuiltIn::NcName, "NCName", "name", "p:name"),
            (BuiltIn::NmToken, "NMTOKEN", "1:name", ""),
            (BuiltIn::NmTokens, "NMTOKENS", "a  1:name", "a/b"),
            (BuiltIn::QName, "QName", "p:name", "p:bad:again"),
            (BuiltIn::Notation, "NOTATION", "note", ":note"),
            (BuiltIn::HexBinary, "hexBinary", "0a0B", "abc"),
            (BuiltIn::Base64Binary, "base64Binary", "TWE=", "T=WE"),
            (BuiltIn::AnyUri, "anyURI", "urn:any", "\nallowed lexically"),
            (BuiltIn::Language, "language", "en-US-1996", "en-"),
            (BuiltIn::Error, "error", "", "anything"),
            (BuiltIn::Unsupported, "unsupported", "", "anything"),
        ];

        for (builtin, name, good, bad) in cases {
            assert_eq!(builtin.xsd_name(), name.rsplit(':').next().unwrap_or(name));
            assert_eq!(BuiltIn::resolve(name), builtin);
            if !matches!(builtin, BuiltIn::Error | BuiltIn::Unsupported) {
                assert!(
                    builtin.validate_lexical(good).is_ok(),
                    "{builtin:?} accepted {good:?}"
                );
            }
            if !matches!(
                builtin,
                BuiltIn::String | BuiltIn::NormalizedString | BuiltIn::Token | BuiltIn::AnyUri
            ) {
                assert!(
                    builtin.validate_lexical(bad).is_err(),
                    "{builtin:?} rejected {bad:?}"
                );
            }
        }

        assert_eq!(BuiltIn::resolve("xs:anySimpleType"), BuiltIn::String);
        assert_eq!(BuiltIn::resolve("IDREF"), BuiltIn::NcName);
        assert_eq!(BuiltIn::resolve("IDREFS"), BuiltIn::NmTokens);
        assert_eq!(BuiltIn::resolve("ENTITY"), BuiltIn::NcName);
        assert_eq!(BuiltIn::resolve("ENTITIES"), BuiltIn::NmTokens);
        assert_eq!(BuiltIn::resolve("not-a-real-builtin"), BuiltIn::Unsupported);
    }

    #[test]
    fn lexical_helpers_cover_edge_cases() {
        for good in ["0", "-0", "+000", "000001"] {
            assert!(BuiltIn::Integer.validate_lexical(good).is_ok());
        }
        for bad in ["", "+", "-", " 1 2 "] {
            assert!(BuiltIn::Integer.validate_lexical(bad).is_err());
        }

        for good in [".5", "5.", "+5.0", "-0.0"] {
            assert!(BuiltIn::Decimal.validate_lexical(good).is_ok());
        }
        for bad in ["", ".", "+.", "1e2"] {
            assert!(BuiltIn::Decimal.validate_lexical(bad).is_err());
        }

        for good in ["NaN", "-INF", "+1", "1.", ".1", "1E-2"] {
            assert!(BuiltIn::Double.validate_lexical(good).is_ok());
        }
        for bad in ["", ".", "E1", "1E", "1E+", "1.2.3"] {
            assert!(BuiltIn::Double.validate_lexical(bad).is_err());
        }

        for good in [
            "2004-02-29",
            "2000-01-01+14:00",
            "-0001-12-31Z",
            "0000-01-01",
        ] {
            assert!(BuiltIn::Date.validate_lexical(good).is_ok());
        }
        for bad in ["2026-13-01", "2026-01-32", "2026-01-01+14:01"] {
            assert!(BuiltIn::Date.validate_lexical(bad).is_err());
        }

        for good in ["00:00:00", "23:59:59.001Z", "24:00:00"] {
            assert!(BuiltIn::Time.validate_lexical(good).is_ok());
        }
        for bad in ["24:01:00", "23:60:00", "23:59:60", "12:00:00.", "12:00"] {
            assert!(BuiltIn::Time.validate_lexical(bad).is_err());
        }

        for good in ["P1Y", "P2M", "P3D", "PT4H", "PT5M", "PT6.7S"] {
            assert!(BuiltIn::Duration.validate_lexical(good).is_ok());
        }
        for bad in ["PT", "P1S", "P1Y2Y", "PT1.0H", "P1DT"] {
            assert!(BuiltIn::Duration.validate_lexical(bad).is_err());
        }

        assert_eq!(base64_octet_len(""), Some(0));
        assert_eq!(base64_octet_len("TWFu"), Some(3));
        assert_eq!(base64_octet_len("T W\nE="), Some(2));
        assert_eq!(base64_octet_len("TQ=="), Some(1));
        assert_eq!(base64_octet_len("TQ="), None);
        assert_eq!(base64_octet_len("T=Fu"), None);
        assert_eq!(base64_octet_len("TW@u"), None);
        // XSD padding-bit rule: the char before a single `=` must have its low 2 bits zero
        // (`M`=12 ok, `T`=19 not), and before `==` its low 4 bits zero (`Q`=16 ok, `W`=22 not).
        assert_eq!(base64_octet_len("MS0yLTM="), Some(5));
        assert_eq!(base64_octet_len("M0SyLMT="), None);
        assert_eq!(base64_octet_len("TQ=="), Some(1));
        assert_eq!(base64_octet_len("TW=="), None);
        assert_eq!(base64_octet_len("AAc="), Some(2));
        assert_eq!(base64_octet_len("AA0="), Some(2));
    }

    #[test]
    fn private_lexical_helpers_cover_unusual_failures() {
        assert_eq!(BuiltIn::DateTime.value_space(), "dateTime");
        assert_eq!(BuiltIn::DateTimeStamp.value_space(), "dateTime");
        assert_eq!(BuiltIn::Duration.value_space(), "duration");
        assert_eq!(BuiltIn::YearMonthDuration.value_space(), "duration");
        assert_eq!(BuiltIn::DayTimeDuration.value_space(), "duration");
        assert!(!is_any_uri("a%"));
        assert!(!is_any_uri("a%0x"));
        assert!(!in_range("+", i64::MIN, i64::MAX));
        assert!(!in_range("12x", i64::MIN, i64::MAX));
        assert!(!in_range(
            "170141183460469231731687303715884105728",
            i64::MIN,
            i64::MAX
        ));
        assert!(!in_range("not-int", -1, 1));
        assert!(!in_unsigned_range("not-int", 1));
        assert!(!in_unsigned_range(
            "340282366920938463463374607431768211456",
            u128::MAX
        ));
        assert!(parse_nonnegative_u128("+").is_none());
        assert!(parse_nonnegative_u128("12x").is_none());
        assert_eq!(parse_nonnegative_u128("-0"), Some(0));
        assert!(parse_nonnegative_u128("-1").is_none());
        assert!(!is_name("", true));
        assert!(!is_qname_lexical(""));
        assert!(!is_nmtoken(""));
        assert!(!is_language(""));
        assert!(!is_language("toolongprimary"));
        assert!(!is_language("en-"));
        assert!(!is_date("2026-01-01+99:99"));
        assert!(is_date("2023-04-30+01:00"));
        assert!(is_date("2023-02-28"));
        assert!(
            BuiltIn::DateTimeStamp
                .validate_lexical("2026-07-15T20:26:28+01:00")
                .is_ok()
        );
        assert!(!is_date("202-01-01"));
        assert!(!is_time("12:00:00+99:99"));
        assert!(!is_time("ab:cd:ef"));
        assert!(!is_date_time("2026-01-01"));
        assert!(!is_g_year("000"));
        assert!(!is_g_year("2026+15:00"));
        assert!(!is_g_month("--00"));
        assert!(!is_g_month("--12+15:00"));
        assert!(!is_g_day("---00"));
        assert!(!is_g_day("---31+15:00"));
        assert!(!is_g_year_month("2026"));
        assert!(!is_g_year_month("2026-01+0x:00"));
        assert!(!is_g_year_month("2026-01+15:00"));
        assert!(is_g_year_month("0000-01"));
        assert!(!is_g_year_month("2026-13"));
        assert!(!is_g_month_day("-01-01"));
        assert!(!is_g_month_day("--01-01+0x:00"));
        assert!(!is_g_month_day("--01-01+15:00"));
        assert!(!is_g_month_day("--13-01"));
        assert!(is_any_uri("a%20b"));
        assert!(!is_g_year("2026+0x:00"));
        assert!(!is_g_month("--12+0x:00"));
        assert!(!is_g_day("---31+0x:00"));
        assert!(!is_g_year_month("2026-01+0x:00"));
        assert!(!is_g_month_day("--01-01+0x:00"));
        assert_eq!(base64_octet_len("++=="), None);
        assert_eq!(base64_octet_len("//=="), None);
        assert!(!is_duration("1Y"));
        assert!(!is_duration("PT"));
        assert!(!is_duration("PTT"));
        assert!(!is_duration("PT1."));
        assert!(!is_duration("PT1"));
        assert!(!is_duration("P1Y1Y"));
        assert!(!is_duration("P1.5Y"));
        assert!(!is_duration("bad"));
        assert!(!is_duration("P1Q"));
    }

    #[test]
    fn nmtokens_rejects_empty_string() {
        assert!(BuiltIn::NmTokens.validate_lexical("").is_err());
        assert!(BuiltIn::NmTokens.validate_lexical("a b").is_ok());
    }

    #[test]
    fn in_range_validates_sign_digits_and_bounds() {
        assert!(in_range("0", 0, 0));
        assert!(in_range("+42", 42, 42));
        assert!(in_range("-42", -42, -42));
        assert!(in_range("-0", 0, 0));
        assert!(!in_range("43", 0, 42));
        assert!(!in_range("-43", -42, 0));
        assert!(!in_range("", i64::MIN, i64::MAX));
        assert!(!in_range("+", i64::MIN, i64::MAX));
        assert!(!in_range("-", i64::MIN, i64::MAX));
        assert!(!in_range("1a", i64::MIN, i64::MAX));
        assert!(in_range("-9223372036854775808", i64::MIN, i64::MAX));
        assert!(in_range("9223372036854775807", i64::MIN, i64::MAX));
        assert!(!in_range("9223372036854775808", i64::MIN, i64::MAX));
        assert!(!in_range("-9223372036854775809", i64::MIN, i64::MAX));
        assert!(!in_range("18446744073709551616", i64::MIN, i64::MAX));
        assert!(!in_range("18446744073709551616x", i64::MIN, i64::MAX));
    }

    #[test]
    fn any_uri_percent_escape_advances_cursor_past_three_bytes() {
        assert!(!is_any_uri("ab%20:"));
        assert!(is_any_uri("ab%20c"));
        assert!(is_any_uri("%20"));
    }

    #[test]
    fn any_uri_slash_question_hash_break_prevents_spurious_scheme_check() {
        assert!(is_any_uri("/path:info"));
        assert!(is_any_uri("?q=1:2"));
        assert!(is_any_uri("#frag:ment"));
    }

    #[test]
    fn qname_lexical_rejects_empty_prefix() {
        assert!(!is_qname_lexical(":local"));
        assert!(!is_qname_lexical("p:"));
        assert!(is_qname_lexical("p:local"));
    }

    #[test]
    fn language_primary_tag_of_exactly_eight_chars_is_valid() {
        assert!(is_language("abcdefgh"));
        assert!(!is_language("abcdefghi")); // 9 chars — invalid under correct code too
        assert!(is_language("en-US"));
    }

    #[test]
    fn split_timezone_offset_uses_multiplication_not_division() {
        assert_eq!(split_timezone("T12:00:00+01:30"), ("T12:00:00", Some(90)));
        assert_eq!(split_timezone("T12:00:00-02:15"), ("T12:00:00", Some(-135)));
        assert_eq!(split_timezone("T12:00:00Z"), ("T12:00:00", Some(0)));
    }

    #[test]
    fn base64_octet_len_subtracts_padding_not_adds() {
        assert_eq!(base64_octet_len("TWE="), Some(2)); // 1 group, 1 pad → 3-1=2
        assert_eq!(base64_octet_len("TQ=="), Some(1)); // 1 group, 2 pad → 3-2=1 (also in existing test)
        assert_eq!(base64_octet_len("TWFuTWE="), Some(5)); // 2 groups, 1 pad → 6-1=5
    }

    #[test]
    fn base64_octet_len_accepts_plus_as_valid_char() {
        assert_eq!(base64_octet_len("AA+/"), Some(3)); // '+' in body position, no padding
        assert_eq!(base64_octet_len("AA+="), None); // '+' before single `=`: b64_val('+')=62, 62&3=2≠0
    }

    #[test]
    fn base64_octet_len_checks_char_immediately_before_single_pad() {
        assert_eq!(base64_octet_len("AAAAE22="), None);
        assert_eq!(base64_octet_len("AAAAEk0="), Some(5)); // k=36,36&3=0 → valid single-pad char
    }

    /// The bounded integer types are checked with native `i128`/`u128` arithmetic rather than
    /// arbitrary-precision integers. These are the edges where that substitution could differ.
    #[test]
    fn bounded_integer_edges_survive_native_range_checking() {
        // A lexical form too large for the native width must read as "out of range", not as a
        // parse failure that accidentally rejects an in-range value. `xs:integer` is genuinely
        // unbounded and must still accept the same form.
        let huge = "9".repeat(64);
        assert!(BuiltIn::Int.validate_lexical(&huge).is_err());
        assert!(BuiltIn::Long.validate_lexical(&huge).is_err());
        assert!(BuiltIn::UnsignedLong.validate_lexical(&huge).is_err());
        assert!(BuiltIn::Integer.validate_lexical(&huge).is_ok());
        assert!(BuiltIn::NonNegativeInteger.validate_lexical(&huge).is_ok());

        // "-0" is negative in lexical form but zero in value, so the unsigned types admit it.
        // `is_negative` lets it through and the range check must not then reject it on the sign.
        for t in ["-0", "+0", "0", "-000", "+00255"] {
            assert!(
                BuiltIn::UnsignedByte.validate_lexical(t).is_ok(),
                "unsignedByte rejected {t:?}"
            );
        }
        assert!(BuiltIn::UnsignedByte.validate_lexical("-1").is_err());
        assert!(BuiltIn::UnsignedByte.validate_lexical("256").is_err());

        // Each unsigned bound is the type's maximum exactly, not one of its siblings'.
        for (ty, max) in [
            (BuiltIn::UnsignedByte, u128::from(u8::MAX)),
            (BuiltIn::UnsignedShort, u128::from(u16::MAX)),
            (BuiltIn::UnsignedInt, u128::from(u32::MAX)),
            (BuiltIn::UnsignedLong, u128::from(u64::MAX)),
        ] {
            assert!(
                ty.validate_lexical(&max.to_string()).is_ok(),
                "{ty:?} rejected its own maximum"
            );
            assert!(
                ty.validate_lexical(&(max + 1).to_string()).is_err(),
                "{ty:?} accepted one past its maximum"
            );
        }

        // Signed bounds, including both `i64` endpoints.
        for (ty, min, max) in [
            (BuiltIn::Byte, i128::from(i8::MIN), i128::from(i8::MAX)),
            (BuiltIn::Short, i128::from(i16::MIN), i128::from(i16::MAX)),
            (BuiltIn::Int, i128::from(i32::MIN), i128::from(i32::MAX)),
            (BuiltIn::Long, i128::from(i64::MIN), i128::from(i64::MAX)),
        ] {
            assert!(ty.validate_lexical(&min.to_string()).is_ok(), "{ty:?} min");
            assert!(ty.validate_lexical(&max.to_string()).is_ok(), "{ty:?} max");
            assert!(
                ty.validate_lexical(&(min - 1).to_string()).is_err(),
                "{ty:?} accepted one below its minimum"
            );
            assert!(
                ty.validate_lexical(&(max + 1).to_string()).is_err(),
                "{ty:?} accepted one past its maximum"
            );
        }
    }

    #[test]
    fn primitive_spaces_and_negative_integer_require_all_conditions() {
        for builtin in [
            BuiltIn::String,
            BuiltIn::NormalizedString,
            BuiltIn::Token,
            BuiltIn::Name,
            BuiltIn::NcName,
            BuiltIn::NmToken,
            BuiltIn::NmTokens,
            BuiltIn::Language,
            BuiltIn::AnyUri,
        ] {
            assert_eq!(builtin.value_space(), "string", "{builtin:?}");
        }
        for builtin in [
            BuiltIn::Decimal,
            BuiltIn::Integer,
            BuiltIn::Int,
            BuiltIn::Long,
            BuiltIn::Short,
            BuiltIn::Byte,
            BuiltIn::NonNegativeInteger,
            BuiltIn::PositiveInteger,
            BuiltIn::NonPositiveInteger,
            BuiltIn::NegativeInteger,
            BuiltIn::UnsignedLong,
            BuiltIn::UnsignedInt,
            BuiltIn::UnsignedShort,
            BuiltIn::UnsignedByte,
        ] {
            assert_eq!(builtin.value_space(), "decimal", "{builtin:?}");
        }
        for invalid in ["", "-", "1", "-0", "-x"] {
            assert!(BuiltIn::NegativeInteger.validate_lexical(invalid).is_err());
        }
    }

    #[test]
    fn lexical_boundaries_use_every_digit_and_exact_timezone_positions() {
        for invalid in ["%", "%A", "%G0", "%0G"] {
            assert!(!is_any_uri(invalid), "{invalid:?}");
        }
        assert!(is_language("en-12345678"));
        assert!(!is_language("en-123456789"));
        assert!(!is_language("en-1234567!"));
        assert!(!is_qname_lexical("1:local"));
        // Each side of the colon must be a colon-free XML name, so an empty part or a second
        // colon is rejected.
        assert!(is_qname_lexical("p:local"));
        assert!(is_qname_lexical("local"));
        assert!(!is_qname_lexical(":local"));
        assert!(!is_qname_lexical("p:"));
        assert!(!is_qname_lexical("a:b:c"));
        assert_eq!(split_timezone("+00:00"), ("", Some(0)));
        assert_eq!(split_timezone("x+12:59"), ("x", Some(779)));
        assert_eq!(split_timezone("x-12:59"), ("x", Some(-779)));
        assert_eq!(split_timezone("x+12:60"), ("x+12:60", None));
        // Every one of the four digit positions is checked at its own index: a non-digit in any
        // of them leaves the value without a timezone rather than misreading a neighbour.
        assert_eq!(split_timezone("x+Z0:00"), ("x+Z0:00", None));
        assert_eq!(split_timezone("x+0::00"), ("x+0::00", None));
        assert_eq!(split_timezone("x+00:Z0"), ("x+00:Z0", None));
        assert_eq!(split_timezone("x+00:0Y"), ("x+00:0Y", None));
        assert_eq!(split_timezone("x+00Z00"), ("x+00Z00", None));
        assert!(BuiltIn::HexBinary.validate_lexical("0G").is_err());
        assert_eq!(base64_octet_len("AAB="), None);
        assert_eq!(base64_octet_len("AB=="), None);
        assert_eq!(base64_octet_len("AAe="), None);
        assert_eq!(base64_octet_len("Aa=="), None);
        assert_eq!(base64_octet_len("A0=="), None);
        assert_eq!(base64_octet_len("aaA="), Some(2));
        assert_eq!(base64_octet_len("AAA0"), Some(3));
        assert!(BuiltIn::NmTokens.validate_lexical("a\tb\rc\nd").is_ok());
        assert!(BuiltIn::NmTokens.validate_lexical("x").is_ok());
        assert!(BuiltIn::NmTokens.validate_lexical("a\0b").is_err());
    }
}
#[test]
fn mutation_base64_length_counts_three_bytes_per_four_characters() {
    for (value, length) in [
        ("QUJDREVGR0hJ", 9),
        ("QUJDREVGR0g=", 8),
        ("QUJDREVGRw==", 7),
    ] {
        assert_eq!(base64_octet_len(value), Some(length));
    }
}

#[test]
fn campaign_lexical_shortcuts_preserve_each_boundary() {
    for (input, expected) in [
        ("abc", "abc"),
        (" abc", "abc"),
        ("abc ", "abc"),
        ("\t\rabc\n ", "abc"),
        ("\u{a0}abc\u{a0}", "\u{a0}abc\u{a0}"),
        ("", ""),
    ] {
        assert_eq!(xml_trim(input), expected);
    }
    for invalid in ["++1", "+1x", "1x", "-", ""] {
        assert_eq!(parse_nonnegative_u128(invalid), None, "{invalid:?}");
    }
    for (input, expected) in [("-0", 0), ("+12", 12), ("001", 1)] {
        assert_eq!(parse_nonnegative_u128(input), Some(expected));
    }
    assert!(is_name(":local", true));
    assert!(is_name("a:b", true));
    assert!(!is_name(":local", false));
    assert!(!is_qname_lexical("a::local"));
    assert!(!is_qname_lexical("::local"));
    assert!(scheme_is_valid(b"a+b-c.d9"));
    assert!(!scheme_is_valid(b"9abc"));
    assert!(!scheme_is_valid(b"a_b"));
    assert!(!is_negative("-000"));
    assert!(is_negative("-001"));
}
