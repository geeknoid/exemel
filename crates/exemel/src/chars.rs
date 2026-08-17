//! XML character and lexical predicates for XML 1.0 fifth edition and XML 1.1.

use core::mem;

#[cfg(any(feature = "xslt", feature = "xsd"))]
pub(crate) fn is_language(value: &str) -> bool {
    let mut parts = value.split('-');
    let primary = parts.next().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 75c3eaa6f91e: str::split always yields a first item, even for an empty language string; this fallback is unreachable.")]
        "",
    );
    if primary.is_empty() || primary.len() > 8 || !primary.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return false;
    }
    parts.all(|part| {
        !part.is_empty() && part.len() <= 8 && part.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

const fn is_version_agnostic_legal_ascii(b: u8) -> bool {
    b.wrapping_sub(0x20) < 0x5F || b == b'\t' || b == b'\n' || b == b'\r'
}

/// Count a prefix of ASCII characters legal in both XML versions.
pub(crate) fn version_agnostic_legal_ascii_run(bytes: &[u8]) -> usize {
    const WORD: usize = mem::size_of::<usize>();
    const LANES: usize = usize::MAX / 0xFF;
    const HIGH: usize = LANES << 7;
    let (blocks, tail) = bytes.as_chunks::<32>();
    let mut offset = 0;
    for block in blocks {
        // A non-short-circuiting reduction lets LLVM classify the whole block with SIMD.
        if !block.iter().fold(true, |legal, &byte| {
            legal & is_version_agnostic_legal_ascii(byte)
        }) {
            return offset
                + block
                    .iter()
                    .position(|&byte| !is_version_agnostic_legal_ascii(byte))
                    .expect("block contains a non-shared literal");
        }
        offset += block.len();
    }
    let (chunks, remainder) = tail.as_chunks::<WORD>();
    for chunk in chunks {
        let word = usize::from_ne_bytes(*chunk);
        let del = word ^ (LANES * 0x7F);
        let del_zero_lanes =
            // #[gamma::skip(bitwise.and_to_or, tag = "equivalent", reason = "OR retains every zero-DEL flag and only adds conservative flags before exact scalar validation.")]
            del.wrapping_sub(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Subtracting one extra low-byte unit cannot hide a zero DEL lane; it only adds conservative flags before the exact scalar predicate.")]
                LANES
            ) & !del;
        if
        // #[gamma::skip(bitwise.and_to_or, bitwise.and_to_xor, literal.int_increment, tag = "equivalent", reason = "These conservative word-mask changes only add scalar checks. Non-ASCII and controls remain flagged; DEL detection either remains flagged or gains other set bits. The scalar predicate still determines the exact first invalid byte.")]
        (word & HIGH != 0
            || ((word | HIGH).wrapping_sub(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Raising this low-byte ASCII threshold only flags additional printable bytes; controls remain flagged and scalar validation rejects exactly the original bytes.")]
                LANES * 0x20,
            ) & HIGH)
                != HIGH
            || (del_zero_lanes & HIGH) != 0)
            && let Some(i) = chunk
                .iter()
                .position(|&b| !is_version_agnostic_legal_ascii(b))
        {
            return offset + i;
        }
        offset += WORD;
    }
    offset
        + remainder
            .iter()
            .take_while(|&&b| is_version_agnostic_legal_ascii(b))
            .count()
}

/// Whether a byte of valid UTF-8 can be passed without decoding when checking literal
/// characters in either XML version.
///
/// The only multibyte characters that are illegal literals are U+FFFE and U+FFFF (lead byte
/// `0xEF`) and, under XML 1.1, the C1 `RestrictedChar`s (lead byte `0xC2`). Every other byte at
/// or above `0x80` belongs to a legal character.
#[expect(
    clippy::needless_bitwise_bool,
    reason = "short-circuiting operators become branches that stop a block of bytes from vectorizing"
)]
const fn is_version_agnostic_plain_literal_byte(b: u8) -> bool {
    let printable = b.wrapping_sub(0x20) < 0x5F;
    let space = (b == b'\t') | (b == b'\n') | (b == b'\r');
    let multibyte = (b >= 0x80) & (b != 0xC2) & (b != 0xEF);
    printable | space | multibyte
}

/// Count a prefix of valid UTF-8 whose characters are legal literals in both XML versions,
/// stopping at the first byte that needs a version table or a decoded range check.
///
/// The prefix always ends on a character boundary, because neither `0xC2` nor `0xEF` can be a
/// continuation byte.
pub(crate) fn version_agnostic_plain_literal_run(bytes: &[u8]) -> usize {
    let (blocks, tail) = bytes.as_chunks::<PLAIN_BLOCK>();
    let mut offset = 0;
    for block in blocks {
        if let Some(stop) = first_non_plain_literal(block) {
            return offset + stop;
        }
        offset += PLAIN_BLOCK;
    }
    if
    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.lt_to_gt, relational.lt_to_le, tag = "equivalent", reason = "Scalar, overlapping-block and padded-block paths return the same first non-plain byte; this threshold only selects the scan strategy.")]
    tail.len() < PADDED_TAIL_MIN {
        return offset
            + tail
                .iter()
                .take_while(|&&b| is_version_agnostic_plain_literal_byte(b))
                .count();
    }
    if let Some(last) = bytes.last_chunk::<PLAIN_BLOCK>() {
        // The last block of the input holds the tail, and every byte before the tail passed, so
        // the first stop in the last block is in the tail.
        return first_non_plain_literal(last)
            .map_or(bytes.len(), |stop| bytes.len() - PLAIN_BLOCK + stop);
    }
    // An input shorter than a block is all tail. Spaces pad it to a whole block, so a stop always
    // falls inside the input.
    let mut padded = [
        // #[gamma::skip(literal.byte_to_distinct, literal.byte_to_nul, tag = "equivalent", reason = "Printable padding adds no stop; NUL padding stops exactly at tail length when no earlier input byte stops.")]
        b' '; PLAIN_BLOCK];
    padded[..tail.len()].copy_from_slice(tail);
    first_non_plain_literal(&padded).unwrap_or(tail.len())
}

/// One 64-byte cache line per block lets the byte classifier vectorize. A larger block delays
/// the early exit on a non-plain byte; a smaller one adds loop overhead.
const PLAIN_BLOCK: usize = 64;

#[expect(
    clippy::inline_always,
    reason = "keep short scalar validation inline without pulling bulk scanning into callers"
)]
#[inline(always)]
pub(crate) fn is_xml_text_10(text: &str) -> bool {
    if
    // #[gamma::skip(cond.negate, cond.always_true, cond.always_false, relational.lt_to_le, relational.lt_to_gt, tag = "equivalent", reason = "Short scalar validation and is_long_xml_text_10 check the exact same XML 1.0 character predicate; this length threshold only selects the scan path.")]
    text.len()
        <
        // #[gamma::skip(literal.int_to_zero, literal.int_to_one, literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Short scalar validation and is_long_xml_text_10 check the exact same XML 1.0 character predicate; this length threshold only selects the scan path.")]
        64
    {
        return text.chars().all(is_xml_char_10);
    }
    is_long_xml_text_10(text)
}

#[inline(never)]
fn is_long_xml_text_10(text: &str) -> bool {
    let plain =
        // #[gamma::skip(call_result.default, call.replace_with_default, tag = "equivalent", reason = "Every byte skipped by version_agnostic_plain_literal_run satisfies is_xml_char_10; replacing plain with 0 checks the full string with identical results.")]
        version_agnostic_plain_literal_run(text.as_bytes());
    text[plain..].chars().all(is_xml_char_10)
}

/// Shorter tails are cheaper to classify byte by byte than as a block. The crossover was measured
/// with the `plain_literal_run` rows of the `simd` benchmark: each scalar byte costs about 16
/// instructions, and a padded tail of any length costs about 60, as much as 4 scalar bytes. The
/// in-place last block of a longer input costs about 15 to 30, so a separate threshold for it
/// would save at most 30 instructions on a tail of 2 or 3 bytes.
const PADDED_TAIL_MIN: usize = 4;

/// Whether a byte is printable ASCII or a line feed, the bulk of most markup.
#[expect(
    clippy::needless_bitwise_bool,
    reason = "short-circuiting operators become branches that stop a block of bytes from vectorizing"
)]
const fn is_printable_ascii_or_line_feed(b: u8) -> bool {
    // Adding 0x60 maps `0x20..=0x7E` onto `i8::MIN..=-34`, which is a single signed compare.
    ((b.wrapping_add(0x60).cast_signed()) < -33) | (b == b'\n')
}

/// Offset of the first byte in `block` that [`version_agnostic_plain_literal_run`] stops at.
#[expect(
    clippy::inline_always,
    reason = "block classifier on the hot literal-scan path"
)]
#[inline(always)]
fn first_non_plain_literal(block: &[u8; PLAIN_BLOCK]) -> Option<usize> {
    // Non-short-circuiting reductions let LLVM classify the whole block with SIMD. The cheaper
    // printable test clears most blocks before the full classification runs.
    if
    // #[gamma::skip(cond.always_false, logical.or_remove_left, logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "These folds only skip the exact per-byte stop flags for known-plain blocks; declining either shortcut returns the same first stop.")]
    block.iter().fold(
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "A false first-fold seed only disables this shortcut; the exact plain-byte flags still determine the result.")]
        true,
        |plain, &byte| {
            plain &
        // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "Both folds are sufficient all-plain shortcuts. Returning false from either classifier or seed only declines a shortcut; the unchanged per-byte stop map returns the same first non-plain byte. Campaign: 76aef5ca7324 bda46bc58f3e.")]
        is_printable_ascii_or_line_feed(byte)
        },
    ) || block.iter().fold(
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Both folds are sufficient all-plain shortcuts. Returning false from either classifier or seed only declines a shortcut; the unchanged per-byte stop map returns the same first non-plain byte. Campaign: aeb0ca17b460.")]
        true,
        |plain, &byte| {
            plain &
        // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "Both folds are sufficient all-plain shortcuts. Returning false from either classifier or seed only declines a shortcut; the unchanged per-byte stop map returns the same first non-plain byte. Campaign: c417df190119 5c827f0bc23f.")]
        is_version_agnostic_plain_literal_byte(byte)
        },
    ) {
        return None;
    }

    // A flag byte for each input byte vectorizes like the folds above. The lowest set byte of
    // the first nonzero little-endian word of flags is the first stop.
    let stops = block.map(|byte| u8::from(!is_version_agnostic_plain_literal_byte(byte)));
    let (words, _) = stops.as_chunks::<8>();
    words.iter().enumerate().find_map(|(index, word)| {
        let word = u64::from_le_bytes(*word);
        (word != 0).then(|| index * 8 + (word.trailing_zeros() / 8) as usize)
    })
}

/// Whether `c` is a legal XML 1.0 character (the 1.0 `Char` production).
///
/// This is independent of compile-time features: XML 1.0 rejects C0 controls even with XML 1.1.
#[must_use]
pub fn is_xml_char_10(c: char) -> bool {
    matches!(c,
        '\u{9}' | '\u{A}' | '\u{D}'
        | '\u{20}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// Whether `c` is a legal XML 1.1 character.
///
/// That is the 1.1 `Char` production, which admits the C0/C1 controls as `RestrictedChar`s that
/// must be escaped when written literally.
#[must_use]
pub fn is_xml_char_11(c: char) -> bool {
    matches!(c,
        '\u{1}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// Whether `c` is a legal `Char` for a document of the given version. Used to validate
/// numeric character references (which may denote a `RestrictedChar` in 1.1).
#[must_use]
pub fn is_char(c: char, doc_is_11: bool) -> bool {
    {
        if doc_is_11 {
            return is_xml_char_11(c);
        }
    }
    is_xml_char_10(c)
}

/// Decode the numeric part of a character reference to its character.
///
/// `body` is the text after `&#`, such as `"x41"` or `"65"`. Returns `None` for malformed digits,
/// an invalid scalar, or a code point forbidden by the selected XML version. The XML grammar
/// permits only a lowercase `x` prefix.
///
/// Digits are validated before `u32::from_str_radix`, which accepts a leading `+` forbidden by
/// `CharRef`; accepting `&#+60;` would create a parser differential.
#[must_use]
pub fn decode_numeric_char_ref(body: &str, doc_is_11: bool) -> Option<char> {
    let (digits, radix) = match body.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (body, 10),
    };
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Empty digits pass the vacuous digit predicate but from_str_radix still rejects the empty string.")]
    digits.is_empty() {
        return None;
    }
    let valid_digit = if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For radix 10, from_str_radix rejects the extra hexadecimal letters admitted by the broader precheck.")]
    radix == 16 {
        u8::is_ascii_hexdigit
    } else {
        u8::is_ascii_digit
    };
    if !digits.bytes().all(|b| valid_digit(&b)) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(code).filter(|&c| is_char(c, doc_is_11))
}

/// Whether `c` may start an XML name (`NameStartChar`).
#[must_use]
#[inline]
pub fn is_name_start(c: char) -> bool {
    if c.is_ascii() {
        return ascii_mask_contains(NAME_START_ASCII_MASK, c);
    }
    is_non_ascii_name_start(c)
}

/// Whether `c` may appear after the first character of an XML name (`NameChar`).
#[must_use]
#[inline]
pub fn is_name_char(c: char) -> bool {
    if c.is_ascii() {
        return ascii_mask_contains(NAME_CHAR_ASCII_MASK, c);
    }
    matches!(c, '\u{B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
        || is_non_ascii_name_start(c)
}

/// The non-ASCII `NameStartChar` ranges.
fn is_non_ascii_name_start(c: char) -> bool {
    matches!(c,
        '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
        | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

/// Test ASCII `c` against a bit-per-code-point mask, avoiding a range comparison chain.
#[inline]
const fn ascii_mask_contains(mask: u128, c: char) -> bool {
    mask & (1 << (c as u32)) != 0
}

/// One bit per ASCII code point that may start a name, or with `name_char`, continue one.
const fn ascii_mask(name_char: bool) -> u128 {
    let mut mask = 0;
    let mut i = 0u8;
    while i < 0x80 {
        let member = if name_char {
            is_ascii_name_char(i)
        } else {
            is_ascii_name_start(i)
        };
        if member {
            mask |= 1 << i;
        }
        i += 1;
    }
    mask
}

const NAME_START_ASCII_MASK: u128 = ascii_mask(false);
const NAME_CHAR_ASCII_MASK: u128 = ascii_mask(true);

/// Whether `c` may start an XML `NCName` — a `NameStartChar` other than `:` (Namespaces in XML
/// §3; also an `XPath` 1.0 `NCName` start character).
#[must_use]
pub fn is_ncname_start(c: char) -> bool {
    c != ':' && is_name_start(c)
}

/// Whether `c` may appear after the first character of an XML `NCName`.
///
/// That is, a `NameChar` other than `:` (Namespaces in XML §3; also an `XPath` 1.0
/// `NCNameChar`).
#[must_use]
pub fn is_ncname_char(c: char) -> bool {
    c != ':' && is_name_char(c)
}

/// Whether `s` is a well-formed `NCName` (Namespaces in XML §3).
///
/// That is: non-empty, starting with an `NCNameStartChar` and continuing with `NCNameChar`s. A
/// colon anywhere makes it `false`, which is what distinguishes an `NCName` from a `Name`.
#[inline]
#[must_use]
pub fn is_ncname(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if
    // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "The ASCII fast path agrees with is_ncname_unicode on all valid UTF-8, and 0x80 cannot lead a UTF-8 character.")]
    first
        <
        // #[gamma::skip(literal.int_increment, literal.int_decrement, literal.int_to_zero, literal.int_to_one, tag = "equivalent", reason = "Rerouted ASCII uses the identical Unicode predicate; DEL fails both predicates and 0x80/0x81 cannot lead valid UTF-8.")]
        0x80
    {
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return false;
        }
        for &byte in &bytes[
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The first byte already passed ASCII NCNameStartChar, which implies NCNAME_CHAR_ASCII[first] is true.")]
            1..
        ] {
            if !NCNAME_CHAR_ASCII[byte as usize] {
                return if
                // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "All earlier bytes are ASCII so byte starts a UTF-8 character (never 0x80), and is_ncname_unicode rejects every invalid ASCII byte identically.")]
                byte
                    <
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, literal.int_to_one, tag = "equivalent", reason = "All earlier bytes are ASCII so byte cannot be 0x80/0x81; DEL and rerouted ASCII are rejected identically by is_ncname_unicode.")]
                    0x80
                {
                    false
                } else {
                    is_ncname_unicode(s)
                };
            }
        }
        true
    } else {
        is_ncname_unicode(s)
    }
}

#[cold]
#[inline(never)]
fn is_ncname_unicode(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(is_ncname_start) && chars.all(is_ncname_char)
}

/// ASCII fast path for `NameStartChar`: whether the byte `b` (which must be `< 0x80`) may
/// start an XML name.
#[must_use]
pub const fn is_ascii_name_start(b: u8) -> bool {
    b == b':' || b == b'_' || b.is_ascii_alphabetic()
}

/// ASCII fast path for `NameChar`: whether the byte `b` (which must be `< 0x80`) may appear
/// after the first character of an XML name.
#[must_use]
pub const fn is_ascii_name_char(b: u8) -> bool {
    is_ascii_name_start(b) || b.is_ascii_digit() || b == b'-' || b == b'.'
}

/// A 256-entry lookup table for the ASCII `NameChar` test (bytes `>= 0x80` map to `false`,
/// so they fall through to the Unicode path).
///
/// Indexing by any `u8` is in bounds, avoiding an ASCII branch and bounds check in name scans.
pub static NAME_CHAR_ASCII: [bool; 256] = build_name_char_table();

/// A 256-entry lookup table for the ASCII `NCNameChar` test (same as [`NAME_CHAR_ASCII`] except
/// `:` maps to `false`).
pub(crate) static NCNAME_CHAR_ASCII: [bool; 256] = build_ncname_char_table();

const fn build_ncname_char_table() -> [bool; 256] {
    let mut table = build_name_char_table();
    table[b':' as usize] = false;
    table
}

const fn build_name_char_table() -> [bool; 256] {
    let mut table = [false; 256];
    let mut i = 0u8;
    loop {
        table[i as usize] = i < 0x80 && is_ascii_name_char(i);
        if i == 255 {
            break;
        }
        i += 1;
    }
    table
}

/// Whether `c` is XML whitespace (`S`). The `S` production is identical in XML 1.0 and
/// 1.1 (NEL/LS are handled by line-ending normalization, not `S`).
#[must_use]
pub const fn is_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Whether `c` is an XML 1.1 `RestrictedChar` (XML 1.1 §2.2, production `[2a]`).
///
/// These are legal `Char`s but must be written as character references; a literal
/// occurrence in the document is not well-formed. (In XML 1.0 these code points are
/// not `Char`s at all, so this only applies to XML 1.1 documents.)
#[must_use]
pub const fn is_restricted_char(c: char) -> bool {
    matches!(c,
        '\u{1}'..='\u{8}' | '\u{B}'..='\u{C}' | '\u{E}'..='\u{1F}'
        | '\u{7F}'..='\u{84}' | '\u{86}'..='\u{9F}')
}

/// Whether `c` may appear as a *literal* character in a document of the given version
/// (i.e. directly, not via a character reference).
///
/// This is the version's `Char` production minus XML 1.1 `RestrictedChar`s.
#[must_use]
pub fn is_legal_literal_char(c: char, doc_is_11: bool) -> bool {
    if doc_is_11 {
        return is_xml_char_11(c) && !is_restricted_char(c);
    }
    is_xml_char_10(c)
}

/// Per-byte legality table for ASCII literal characters in an XML 1.0 document: `0x09`,
/// `0x0A`, `0x0D`, and `0x20..=0x7F` are legal.
///
/// Bytes `>= 0x80` map to `false`, letting scans classify ASCII with one indexed load before
/// decoding and range-checking multibyte characters.
pub static LEGAL_LITERAL_ASCII_10: [bool; 256] = build_legal_literal_ascii(false);

/// As [`LEGAL_LITERAL_ASCII_10`] but for XML 1.1, where `0x7F` is a `RestrictedChar` and so
/// illegal as a literal.
pub static LEGAL_LITERAL_ASCII_11: [bool; 256] = build_legal_literal_ascii(true);

const fn build_legal_literal_ascii(is_11: bool) -> [bool; 256] {
    let mut table = [false; 256];
    let mut i = 0u8;
    loop {
        let base = matches!(i, 0x09 | 0x0A | 0x0D) || (i >= 0x20 && i <= 0x7F);
        table[i as usize] = base && !(is_11 && i == 0x7F);
        if i == 255 {
            break;
        }
        i += 1;
    }
    table
}

/// Validate that `name` is a legal XML `Name`.
///
/// Colons are allowed. This does not validate namespace prefixes or bindings.
#[must_use]
pub fn is_valid_name(name: impl AsRef<str>) -> bool {
    let name = name.as_ref();
    let bytes = name.as_bytes();
    match bytes.first() {
        Some(&first) if
            // #[gamma::skip(match_guard.always_false, relational.lt_to_le, tag = "equivalent", reason = "The ASCII and scalar Unicode name predicates agree on ASCII; 0x80 cannot lead valid UTF-8.")]
            first <
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Rerouted ASCII uses the identical Unicode predicate; DEL fails both predicates and 0x80 or 0x81 cannot lead valid UTF-8.")]
                0x80 => {
            if !is_ascii_name_start(first) {
                return false;
            }
        }
        Some(_) => return is_valid_unicode_name(name),
        None => return false,
    }
    for (index, &byte) in bytes.iter().enumerate().skip(
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The first byte already passed NameStartChar, hence NameChar. The suffix Unicode predicate rejects DEL and other invalid ASCII; 0x80/0x81 cannot start a valid UTF-8 character. Campaign: c3e1a30108aa.")]
        1,
    ) {
        if !NAME_CHAR_ASCII[usize::from(byte)] {
            // Every earlier byte is ASCII, so a non-ASCII byte starts a character.
            return
            // #[gamma::skip(logical.and_remove_left, relational.ge_to_gt, tag = "equivalent", reason = "The first byte already passed NameStartChar, hence NameChar. The suffix Unicode predicate rejects DEL and other invalid ASCII; 0x80/0x81 cannot start a valid UTF-8 character. Campaign: aa418ec038ee c2f426cc6948.")]
            byte >=
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The first byte already passed NameStartChar, hence NameChar. The suffix Unicode predicate rejects DEL and other invalid ASCII; 0x80/0x81 cannot start a valid UTF-8 character. Campaign: 202f035700aa 6c9783415a78 e2c11883f389 eee234273479.")]
            0x80 && name[index..].chars().all(is_name_char);
        }
    }
    true
}

fn is_valid_unicode_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(is_name_start) && chars.all(is_name_char)
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::vec;
    use core::hint;
    use core::iter;

    #[test]
    fn scalar_text_scan_preserves_xml_10_characters_across_block_boundaries() {
        for length in [0, 15, 16, 63, 64, 65, 127] {
            for (character, legal) in [
                ('\t', true),
                ('\r', true),
                ('\u{7f}', true),
                ('\u{85}', true),
                ('\u{9f}', true),
                ('é', true),
                ('\u{fffd}', true),
                ('😀', true),
                ('\0', false),
                ('\u{1f}', false),
                ('\u{fffe}', false),
                ('\u{ffff}', false),
            ] {
                let text = format!("{}{character}{}", "a".repeat(length), "b".repeat(80));
                assert_eq!(
                    super::is_xml_text_10(&text),
                    legal,
                    "{length}: {character:?}"
                );
            }
        }
    }

    #[test]
    fn interrupted_campaign_names_reject_late_invalid_unicode_and_ascii_characters() {
        for name in ["aé", "éλ", "a\u{80}", "a\u{7f}", "aé!", "éλ!", "aé\u{0}"] {
            let valid = matches!(name, "aé" | "éλ");
            assert_eq!(super::is_valid_name(name), valid, "{name:?}");
            assert_eq!(super::is_valid_unicode_name(name), valid, "{name:?}");
        }
    }
    use alloc::vec::Vec;

    use super::*;

    #[cfg(any(feature = "xslt", feature = "xsd"))]
    #[test]
    fn campaign_language_primary_requires_every_byte_to_be_alphabetic() {
        for invalid in ["a1", "1a", "a_", "éa", "en1-US", "123"] {
            assert!(!is_language(invalid), "{invalid}");
        }
        for valid in ["a", "abcdefgh", "en-US", "en-123"] {
            assert!(is_language(valid), "{valid}");
        }
    }

    #[test]
    fn shared_ascii_scan_stops_at_nonliteral_bytes_in_every_word_and_block_tail() {
        for length in [1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65] {
            let mut input = vec![b'a'; length];
            assert_eq!(version_agnostic_legal_ascii_run(&input), length);
            for position in 0..length {
                for byte in [0, 8, 0x1F, 0x7F, 0x80, 0xFF] {
                    input[position] = byte;
                    assert_eq!(
                        version_agnostic_legal_ascii_run(&input),
                        position,
                        "length {length}, position {position}, byte {byte}"
                    );
                }
                input[position] = b'a';
            }
        }
    }

    #[test]
    fn shared_ascii_scan_classifies_whole_nonliteral_words() {
        for byte in u8::MIN..=u8::MAX {
            let legal = matches!(byte, b'\t' | b'\n' | b'\r' | b' '..=b'~');
            for prefix in [0, 32, 64] {
                for tail in [8, 16, 24] {
                    let mut bytes = vec![b'a'; prefix];
                    bytes.extend(iter::repeat_n(byte, tail));
                    let expected = if legal { bytes.len() } else { prefix };
                    assert_eq!(
                        version_agnostic_legal_ascii_run(&bytes),
                        expected,
                        "byte {byte}, prefix {prefix}, tail {tail}"
                    );
                }
            }
        }
    }

    #[test]
    fn names() {
        assert!(is_valid_name("foo"));
        assert!(is_valid_name("ns:local"));
        assert!(is_valid_name("_x2"));
        assert!(!is_valid_name("2foo"));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name("a b"));
        assert!(is_valid_name("\u{C0}x"));
        assert!(is_valid_name("a\u{300}b"));
        assert!(!is_valid_name("\u{300}a"));
        assert!(!is_valid_name("a\u{FFFF}"));
        assert!(!is_valid_name("ab\u{D7}"));
    }

    #[test]
    fn name_classes_match_the_productions() {
        fn name_start(c: char) -> bool {
            matches!(c,
                ':' | '_' | 'A'..='Z' | 'a'..='z'
                | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
                | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
                | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
                | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
                | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
                | '\u{10000}'..='\u{EFFFF}')
        }
        fn name_char(c: char) -> bool {
            name_start(c)
                || matches!(c,
                    '-' | '.' | '0'..='9'
                    | '\u{B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
        }
        let start_mask = ascii_mask(hint::black_box(false));
        let character_mask = ascii_mask(hint::black_box(true));
        for c in (0..=0x0011_0000).filter_map(char::from_u32) {
            assert_eq!(is_name_start(c), name_start(c), "{c:?}");
            assert_eq!(is_name_char(c), name_char(c), "{c:?}");
            if c.is_ascii() {
                assert_eq!(ascii_mask_contains(start_mask, c), name_start(c), "{c:?}");
                assert_eq!(
                    ascii_mask_contains(character_mask, c),
                    name_char(c),
                    "{c:?}"
                );
            }
        }
    }

    #[test]
    fn ncnames() {
        assert!(is_ncname("foo"));
        assert!(is_ncname("_x2"));
        assert!(is_ncname("a-b.c"));
        assert!(is_ncname("\u{C0}\u{0300}"));

        assert!(is_valid_name("ns:local"));
        assert!(!is_ncname("ns:local"));
        assert!(!is_ncname(":leading"));
        assert!(!is_ncname("trailing:"));
        assert!(!is_ncname(""));
        assert!(!is_ncname("2foo"));
        assert!(!is_ncname("a b"));
        assert!(!is_ncname("a\u{FFFF}"));
    }

    #[test]
    fn chars() {
        assert!(is_xml_char_10('a'));
        assert!(is_xml_char_10('\n'));
        assert!(!is_xml_char_10('\u{0}'));
        assert!(!is_xml_char_10('\u{8}'));
        assert!(!is_legal_literal_char('\u{8}', false));
        assert!(!is_char('\u{1}', false));
        {
            assert!(is_xml_char_11('\u{8}'));
            assert!(is_char('\u{1}', true));
            assert!(!is_legal_literal_char('\u{8}', true));
        }
    }

    #[test]
    fn unicode_ranges_are_exercised() {
        assert!(!is_name_start('\u{10FFFF}'));
        assert!(!is_name_char('\u{10FFFF}'));
        assert!(!is_xml_char_10('\u{FFFF}'));
        assert!(is_name_start('\u{C0}'));
        assert!(is_name_start('\u{3001}'));
        assert!(is_name_start('\u{10000}'));
        assert!(is_name_char('\u{0300}'));
        assert!(is_name_char('\u{00B7}'));
        assert!(is_name_char('7'));
        assert!(is_xml_char_10('\u{E000}'));
        assert!(is_xml_char_10('\u{10000}'));
        assert!(is_whitespace('\t'));
        assert!(!is_whitespace('x'));
    }

    #[test]
    fn numeric_char_refs_reject_a_leading_plus_sign() {
        // `u32::from_str_radix` / `str::parse` both accept a leading `+`, which the `CharRef`
        // production does not: `CharRef ::= '&#' [0-9]+ ';' | '&#x' [0-9a-fA-F]+ ';'`.
        assert_eq!(decode_numeric_char_ref("+65", false), None);
        assert_eq!(decode_numeric_char_ref("x+41", false), None);
        // Legitimate forms still decode.
        assert_eq!(decode_numeric_char_ref("65", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("x41", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("x4a", false), Some('J'));
        assert_eq!(decode_numeric_char_ref("x4A", false), Some('J'));
        // Empty / non-digit bodies stay rejected.
        assert_eq!(decode_numeric_char_ref("", false), None);
        assert_eq!(decode_numeric_char_ref("x", false), None);
        assert_eq!(decode_numeric_char_ref("6 5", false), None);
    }

    #[test]
    fn name_predicate_minimal_boundaries_are_observable() {
        assert!(is_name_char('-'));
        assert!(!is_name_char(' '));
        assert!(is_ncname_char('-'));
        assert!(!is_ncname_char(':'));
        let table = super::build_ncname_char_table();
        assert_eq!(table, super::NCNAME_CHAR_ASCII);
        assert!(!table[b':' as usize]);
        assert!(table[b'-' as usize]);
    }

    #[test]
    fn chars_predicates_cover_boundaries() {
        assert!(is_xml_char_10('\u{9}'));
        assert!(is_xml_char_10('\u{20}'));
        assert!(is_xml_char_10('\u{D7FF}'));
        assert!(is_xml_char_10('\u{E000}'));
        assert!(is_xml_char_10('\u{FFFD}'));
        assert!(is_xml_char_10('\u{10000}'));
        assert!(!is_xml_char_10('\u{0}'));
        assert!(!is_xml_char_10('\u{FFFF}'));

        assert!(!is_char('\u{1}', false));
        let () = {
            assert!(is_char('\u{1}', true));
            assert!(is_legal_literal_char('\u{85}', true));
            assert!(!is_legal_literal_char('\u{7F}', true));
        };
        assert!(is_legal_literal_char('\u{7F}', false));

        assert!(is_name_start(':'));
        assert!(is_name_start('_'));
        assert!(is_name_start('A'));
        assert!(is_name_start('\u{D8}'));
        assert!(is_name_start('\u{370}'));
        assert!(is_name_start('\u{200C}'));
        assert!(is_name_start('\u{2C00}'));
        assert!(is_name_start('\u{F900}'));
        assert!(is_name_start('\u{FDF0}'));
        assert!(is_name_start('\u{EFFFF}'));
        assert!(!is_name_start('-'));
        assert!(is_name_char('-'));
        assert!(is_name_char('.'));
        assert!(is_name_char('0'));
        assert!(is_name_char('\u{B7}'));
        assert!(is_name_char('\u{036F}'));
        assert!(is_name_char('\u{2040}'));
        assert!(!is_name_char(' '));

        assert!(is_ascii_name_start(b'A'));
        assert!(is_ascii_name_start(b'_'));
        assert!(!is_ascii_name_start(b'0'));
        assert!(is_ascii_name_char(b'0'));
        assert!(is_ascii_name_char(b'-'));
        assert!(!is_ascii_name_char(b' '));
        assert!(is_whitespace(' '));
        assert!(is_whitespace('\r'));
        assert!(!is_whitespace('\u{85}'));
        assert!(is_valid_name("p:local"));
        assert!(!is_valid_name("bad name"));
    }

    #[test]
    fn chars_ascii_tables_cover_boundaries() {
        assert!(NAME_CHAR_ASCII[b'a' as usize]);
        assert!(NAME_CHAR_ASCII[b'_' as usize]);
        assert!(NAME_CHAR_ASCII[b'9' as usize]);
        assert!(NAME_CHAR_ASCII[b'.' as usize]);
        assert!(!NAME_CHAR_ASCII[b' ' as usize]);
        assert!(!NAME_CHAR_ASCII[0x80]);
        assert!(!NAME_CHAR_ASCII[0xFF]);

        assert!(!LEGAL_LITERAL_ASCII_10[0]);
        assert!(LEGAL_LITERAL_ASCII_10[0x09]);
        assert!(LEGAL_LITERAL_ASCII_10[0x0A]);
        assert!(LEGAL_LITERAL_ASCII_10[0x0D]);
        assert!(!LEGAL_LITERAL_ASCII_10[0x1F]);
        assert!(LEGAL_LITERAL_ASCII_10[0x20]);
        assert!(LEGAL_LITERAL_ASCII_10[0x7F]);
        assert!(!LEGAL_LITERAL_ASCII_10[0x80]);
    }

    #[test]
    fn chars_xml11_predicates_cover_boundaries() {
        assert!(is_xml_char_11('\u{1}'));
        assert!(is_xml_char_11('\u{D7FF}'));
        assert!(is_xml_char_11('\u{E000}'));
        assert!(is_xml_char_11('\u{10000}'));
        assert!(!is_xml_char_11('\u{0}'));
        assert!(!is_xml_char_11('\u{FFFF}'));

        assert!(is_restricted_char('\u{1}'));
        assert!(is_restricted_char('\u{7F}'));
        assert!(is_restricted_char('\u{9F}'));
        assert!(!is_restricted_char('\u{85}'));
    }

    #[test]
    fn chars_xml11_ascii_table_covers_boundaries() {
        assert!(LEGAL_LITERAL_ASCII_11[0x09]);
        assert!(LEGAL_LITERAL_ASCII_11[0x20]);
        assert!(!LEGAL_LITERAL_ASCII_11[0x7F]);
        assert!(!LEGAL_LITERAL_ASCII_11[0x80]);
    }

    // The character-class predicates are pure total functions over a small, fully enumerable input
    // space, so they are checked against the productions rather than sampled. The range tables below
    // are transcribed from the W3C grammar, not from `chars.rs`, and every Unicode scalar value is
    // compared against them: an off-by-one at any range edge is a disagreement at exactly one
    // codepoint, which sampling can miss and enumeration cannot.

    /// `Char`, XML 1.0 fifth edition, production [2].
    const CHAR_10: &[(u32, u32)] = &[
        (0x9, 0x9),
        (0xA, 0xA),
        (0xD, 0xD),
        (0x20, 0xD7FF),
        (0xE000, 0xFFFD),
        (0x1_0000, 0x10_FFFF),
    ];

    /// `Char`, XML 1.1, production [2].
    const CHAR_11: &[(u32, u32)] = &[(0x1, 0xD7FF), (0xE000, 0xFFFD), (0x1_0000, 0x10_FFFF)];

    /// `RestrictedChar`, XML 1.1, production [2a].
    const RESTRICTED_CHAR: &[(u32, u32)] = &[
        (0x1, 0x8),
        (0xB, 0xC),
        (0xE, 0x1F),
        (0x7F, 0x84),
        (0x86, 0x9F),
    ];

    /// `NameStartChar`, XML 1.0 fifth edition, production [4].
    const NAME_START_CHAR: &[(u32, u32)] = &[
        (0x3A, 0x3A),
        (0x41, 0x5A),
        (0x5F, 0x5F),
        (0x61, 0x7A),
        (0xC0, 0xD6),
        (0xD8, 0xF6),
        (0xF8, 0x2FF),
        (0x370, 0x37D),
        (0x37F, 0x1FFF),
        (0x200C, 0x200D),
        (0x2070, 0x218F),
        (0x2C00, 0x2FEF),
        (0x3001, 0xD7FF),
        (0xF900, 0xFDCF),
        (0xFDF0, 0xFFFD),
        (0x1_0000, 0xE_FFFF),
    ];

    /// `NameChar`, XML 1.0 fifth edition, production [4a] — `NameStartChar` plus these.
    const NAME_CHAR_EXTRA: &[(u32, u32)] = &[
        (0x2D, 0x2E),
        (0x30, 0x39),
        (0xB7, 0xB7),
        (0x300, 0x36F),
        (0x203F, 0x2040),
    ];

    fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
        let cp = c as u32;
        ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&cp))
    }

    /// Compare `predicate` against `expected` at every Unicode scalar value, reporting the first
    /// disagreement by codepoint so an off-by-one names the edge it moved.
    fn assert_agrees_everywhere(
        name: &str,
        predicate: impl Fn(char) -> bool,
        expected: &[(u32, u32)],
    ) {
        for cp in 0..=0x10_FFFF_u32 {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            assert_eq!(
                predicate(c),
                in_ranges(c, expected),
                "{name} disagrees with the production at U+{cp:04X}"
            );
        }
    }

    #[test]
    fn xml_10_char_predicate_matches_the_production_at_every_codepoint() {
        assert_agrees_everywhere("is_xml_char_10", is_xml_char_10, CHAR_10);
    }

    #[test]
    fn name_predicates_match_the_productions_at_every_codepoint() {
        assert_agrees_everywhere("is_name_start", is_name_start, NAME_START_CHAR);

        let name_char: Vec<(u32, u32)> = NAME_START_CHAR
            .iter()
            .chain(NAME_CHAR_EXTRA)
            .copied()
            .collect();
        assert_agrees_everywhere("is_name_char", is_name_char, &name_char);

        // The NCName variants are the Name ones minus the single colon, so they are pinned against the
        // same tables rather than against a second transcription.
        assert_agrees_everywhere(
            "is_ncname_start",
            |c| is_ncname_start(c) || c == ':',
            NAME_START_CHAR,
        );
        assert_agrees_everywhere(
            "is_ncname_char",
            |c| is_ncname_char(c) || c == ':',
            &name_char,
        );
    }

    #[test]
    fn xml_11_char_predicates_match_the_productions_at_every_codepoint() {
        assert_agrees_everywhere("is_xml_char_11", is_xml_char_11, CHAR_11);
        assert_agrees_everywhere("is_restricted_char", is_restricted_char, RESTRICTED_CHAR);

        // A legal literal is a Char that is not restricted, which is the one relation between the two
        // productions the parser actually depends on.
        for cp in 0..=0x10_FFFF_u32 {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            assert_eq!(
                is_legal_literal_char(c, true),
                is_xml_char_11(c) && !is_restricted_char(c),
                "1.1 literal legality disagrees at U+{cp:04X}"
            );
            assert_eq!(
                is_legal_literal_char(c, false),
                is_xml_char_10(c),
                "1.0 literal legality disagrees at U+{cp:04X}"
            );
        }
    }

    #[test]
    fn chars_numeric_refs_and_ncname_helpers_cover_edges() {
        assert_eq!(decode_numeric_char_ref("65", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("x41", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("", false), None);
        assert_eq!(decode_numeric_char_ref("x", false), None);
        assert_eq!(decode_numeric_char_ref("x110000", false), None);
        assert_eq!(decode_numeric_char_ref("x1", false), None);
        assert_eq!(decode_numeric_char_ref("x1", true), Some('\u{1}'));

        assert!(is_ncname_start('A'));
        assert!(!is_ncname_start(':'));
        assert!(is_ncname_char('-'));
        assert!(!is_ncname_char(':'));
    }

    #[test]
    fn decode_numeric_char_ref_rejects_signs_and_empty_digits() {
        // The XML grammar admits digits only, but `u32::from_str_radix` accepts a leading `+`.
        for bad in [
            "+65", "+41", "x+41", "X+41", "-65", "x-41", "", "x", "X", "+", "x+",
        ] {
            assert!(
                decode_numeric_char_ref(bad, false).is_none(),
                "&#{bad}; must be rejected"
            );
            assert!(
                decode_numeric_char_ref(bad, true).is_none(),
                "&#{bad}; must be rejected in XML 1.1"
            );
        }

        // The `CharRef` production spells the hex form with a lowercase `x`, so `X41` is rejected.
        assert_eq!(decode_numeric_char_ref("65", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("x41", false), Some('A'));
        assert_eq!(decode_numeric_char_ref("x4e2d", false), Some('\u{4e2d}'));
        assert_eq!(decode_numeric_char_ref("x4E2D", false), Some('\u{4e2d}'));
    }

    #[test]
    fn private_table_builders_match_public_predicates() {
        let name = build_name_char_table();
        assert_eq!(name[b'a' as usize], is_ascii_name_char(b'a'));
        assert_eq!(name[b'0' as usize], is_ascii_name_char(b'0'));
        assert_eq!(name[b'-' as usize], is_ascii_name_char(b'-'));
        assert!(!name[0x80]);
        assert!(!name[0xFF]);

        let literal_10 = build_legal_literal_ascii(false);
        assert!(!literal_10[0]);
        assert!(literal_10[0x09]);
        assert!(literal_10[0x0A]);
        assert!(literal_10[0x0D]);
        assert!(!literal_10[0x1F]);
        assert!(literal_10[0x20]);
        assert!(literal_10[0x7F]);
        assert!(!literal_10[0x80]);
        assert!(!literal_10[0xFF]);

        {
            let literal_11 = build_legal_literal_ascii(true);
            assert!(literal_11[0x09]);
            assert!(literal_11[0x20]);
            assert!(!literal_11[0x7F]);
            assert!(!literal_11[0x80]);
            assert!(!literal_11[0xFF]);
        }
    }
}
