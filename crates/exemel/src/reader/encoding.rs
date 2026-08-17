//! Internal XML byte-to-UTF-8 transcoding.
//!
//! Detects byte-order marks and XML declarations for the byte reader.
//! Applications can feed encoded input to [`crate::stream::ByteReader`].

use crate::chars::{is_legal_literal_char, version_agnostic_plain_literal_run};
use crate::reader::helpers::add;
use crate::{Error, Position};
#[cfg(any(test, feature = "internal-bench"))]
use alloc::borrow::Cow;
use alloc::string::String;
use core::str;
use encoding_rs::{Encoding as RsEncoding, WINDOWS_1252};
use memchr::memmem;

const XML_PREFIX: &str = "<?xml";
const ENCODING_PSEUDO_ATTR: &str = "encoding";

pub(crate) fn borrow_complete_utf8(bytes: &[u8], declaration_limit: usize) -> Option<&str> {
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    declaration_complete(body, &mut 0, declaration_limit).ok()?;
    let Some(InitialEncoding::Utf8 {
        strip_bom,
        check_bom_declaration: check_declaration,
    }) = initial_encoding(bytes, true).ok()?
    else {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option<T>::default() is None, exactly the replaced return value; no side effects are removed. Campaign: ef6f97e83623.")]
        None;
    };
    let text = str::from_utf8(&bytes[strip_bom..]).ok()?;
    if check_declaration && !check_bom_declaration(Encoding::Utf8, text).ok()? {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec10:92a89bd216e4 The original return is None, exactly Option::default(); no expression side effect is removed.")]
        None;
    }
    // Whole-input preflight must not replace an earlier mapping or resource error.
    if text.contains("<!DOCTYPE") {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec10:ebec17b8baae The original return is None, exactly Option::default(); no expression side effect is removed.")]
        None;
    }
    let mut remaining = text;
    loop {
        let plain = version_agnostic_plain_literal_run(remaining.as_bytes());
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:7a67c636e380 Without the plain-run skip, the loop validates and consumes the same characters one at a time.")]
        remaining = &remaining[plain..];
        let Some(character) = remaining.chars().next() else {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The completed preflight must exit instead of repeatedly polling the exhausted input.")]
            break;
        };
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Dec10:32ec676a0b78 Every XML 1.1 legal literal character is also an XML 1.0 legal literal character; checking XML 1.1 alone is exactly the original intersection of both legal-literal sets.")]
        !is_legal_literal_char(
            character,
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:988a68798798 Every XML 1.1 legal literal character is also an XML 1.0 legal literal character; checking XML 1.1 alone is exactly the original intersection of both legal-literal sets.")]
            false,
        ) || !is_legal_literal_char(character, true)
        {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Dec10:bcba8b891b83 The original return is None, exactly Option::default(); no expression side effect is removed.")]
            None;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Preflight must consume the validated character before its next iteration.")]
        remaining = &remaining[character.len_utf8()..];
    }
    Some(text)
}

/// The encodings the decoder understands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Encoding {
    Utf8,
    Ascii,
    Utf16Le,
    Utf16Be,
    Latin1,
    /// Any other WHATWG-labelled legacy encoding, decoded via [`encoding_rs`].
    Other(&'static RsEncoding),
}

/// Detect the encoding of `bytes` and decode to UTF-8.
///
/// Returns borrowed UTF-8 when the input is already UTF-8 (BOM stripped), otherwise
/// an owned decoded `String`.
///
/// The reader's streaming variant uses the same encoding detection for `io::Read` inputs.
///
/// # Errors
/// Returns [`Error::invalid_encoding`] if the bytes are not valid in the detected
/// encoding.
#[cfg(any(test, feature = "internal-bench"))]
pub(crate) fn decode(bytes: &[u8]) -> Result<Cow<'_, str>, Error> {
    let (enc, start) = detect(bytes)?;
    let had_bom =
    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 4fb864c2df3d.")]
    start >
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 8a9ea455df43.")]
    0 || is_bomless_utf16_le(bytes) || is_bomless_utf16_be(bytes);
    let body = &bytes[start..];
    let decoded = decode_body(enc, body)?;
    // XML §4.3.3: when a byte-order mark (or a BOM-less UTF-16 signature) fixes the
    // encoding family, any `encoding=` declaration must be consistent with it.
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 10425759c56b.")]
    had_bom {
        check_bom_declaration_consistency(enc, &decoded)?;
    }
    Ok(decoded)
}

#[cfg(any(test, feature = "internal-bench"))]
fn decode_body(enc: Encoding, body: &[u8]) -> Result<Cow<'_, str>, Error> {
    match enc {
        Encoding::Utf8 => match str::from_utf8(body) {
            Ok(s) => Ok(Cow::Borrowed(s)),
            Err(_) => Err(Error::invalid_encoding(Position::START)),
        },
        Encoding::Ascii => {
            // A declared us-ascii/ascii document may only contain bytes < 0x80.
            match body.iter().position(|&b| b >= 0x80) {
                Some(_) => Err(Error::invalid_encoding(Position::START)),
                None => Ok(String::from_utf8_lossy(body)),
            }
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let le = enc == Encoding::Utf16Le;
            if !body.len().is_multiple_of(2) {
                return Err(Error::invalid_encoding(Position::START));
            }
            let units = body.as_chunks::<2>().0.iter().map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            });
            let mut s = String::with_capacity(
                // #[gamma::skip(arith.div_to_mul, arith.div_to_rem, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: a90fdc4c947d 12cd5f8898ac.")]
                body.len() /
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 3d2ee31fd3ce 333d2a43d8af.")]
            2,
            );
            for ch in char::decode_utf16(units) {
                match ch {
                    Ok(c) => s.push(c),
                    Err(_) => return Err(Error::invalid_encoding(Position::START)),
                }
            }
            Ok(Cow::Owned(s))
        }
        Encoding::Latin1 => {
            let s: String = body.iter().map(|&b| b as char).collect();
            Ok(Cow::Owned(s))
        }
        Encoding::Other(enc) => {
            // Strict decoding: reject any malformed sequence as a fatal encoding error rather
            // than substituting U+FFFD (an XML processor must not silently repair bytes).
            enc.decode_without_bom_handling_and_without_replacement(body)
                .ok_or_else(|| Error::invalid_encoding(Position::START))
        }
    }
}

/// Reject a document whose BOM-implied encoding family contradicts its `encoding=`
/// declaration (XML §4.3.3).
fn check_bom_declaration_consistency(enc: Encoding, text: &str) -> Result<(), Error> {
    let Some(name) = declared_encoding_str(text) else {
        return Ok(());
    };
    let lower = name.to_ascii_lowercase();
    let compatible = match enc {
        Encoding::Utf8 => matches!(lower.as_str(), "utf-8" | "utf8"),
        Encoding::Utf16Le => matches!(lower.as_str(), "utf-16" | "utf-16le"),
        Encoding::Utf16Be => matches!(lower.as_str(), "utf-16" | "utf-16be"),
        // A BOM never selects a single-byte or legacy encoding, so those never reach here.
        Encoding::Latin1 | Encoding::Ascii | Encoding::Other(_) => true,
    };
    if compatible {
        Ok(())
    } else {
        Err(Error::invalid_encoding(Position::START))
    }
}
/// Extract the value of the `encoding` pseudo-attribute from an XML declaration string
/// (`<?xml ... ?>` with the `?>` already stripped). The `encoding` token is only accepted at a
/// pseudo-attribute boundary — preceded by XML whitespace and followed (after optional whitespace)
/// by `=` — so a substring like `myencoding="..."` does **not** falsely match.
fn encoding_pseudo_attr(decl: &str) -> Option<String> {
    if !decl.starts_with(XML_PREFIX) {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
        return None;
    }
    if !decl[XML_PREFIX.len()..].starts_with(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The pattern matches any whitespace member independently of array order.")]
        [' ', '\t', '\r', '\n'],
    ) {
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
        return None;
    }
    let bytes = decl.as_bytes();
    let mut from = XML_PREFIX.len();
    while let Some(rel) = decl[from..].find(ENCODING_PSEUDO_ATTR) {
        let idx = from + rel;
        let preceded_by_ws = has_preceding_ascii_whitespace(bytes, idx);
        let after = decl[idx + ENCODING_PSEUDO_ATTR.len()..].trim_start();
        if preceded_by_ws && let Some(rest) = after.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next()?;
            if quote != '"' && quote != '\'' {
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option::default is exactly the original None.")]
                return None;
            }

            let inner = &rest[1..];
            let close = inner.find(quote)?;
            return Some(inner[..close].into());
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The encoding attribute search must advance past this rejected occurrence.")]
        from = add(idx, ENCODING_PSEUDO_ATTR.len());
    }
    None
}

fn has_preceding_ascii_whitespace(bytes: &[u8], idx: usize) -> bool {
    idx > 0 && bytes[idx - 1].is_ascii_whitespace()
}

// #[gamma::skip(fn_value.none, tag = "equivalent", reason = "Dec10:c3d9af34a703 Both windows aliases are recognized identically by the subsequent encoding_rs label fallback.")]
fn windows_encoding(label: &str) -> Option<Encoding> {
    matches!(label, "windows-1252" | "cp1252").then_some(Encoding::Other(WINDOWS_1252))
}

/// Initial encoding decision for incremental readers.
///
/// Also used by caller-fed byte consumers without `std`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum InitialEncoding {
    /// The input can be streamed as UTF-8; strip this many leading BOM bytes first.
    Utf8 {
        /// The leading BOM bytes already consumed by encoding detection.
        strip_bom: usize,
        /// A UTF-8 BOM requires a consistent XML declaration.
        check_bom_declaration: bool,
    },
    /// The input requires a stateful non-UTF-8 decoder.
    Incremental {
        /// The source encoding selected by its BOM, byte signature, or XML declaration.
        encoding: Encoding,
        /// The leading BOM bytes already consumed by encoding detection.
        strip_bom: usize,
        /// A BOM or UTF-16 byte signature requires a consistent XML declaration.
        check_bom_declaration: bool,
    },
}

pub(super) fn declaration_complete(
    bytes: &[u8],
    scanned_to: &mut usize,
    max_text_len: usize,
) -> Result<bool, Error> {
    if bytes.len() <= XML_PREFIX.len() {
        return Ok(!XML_PREFIX.as_bytes().starts_with(bytes));
    }
    if !bytes.starts_with(XML_PREFIX.as_bytes())
        || !matches!(bytes[XML_PREFIX.len()], b' ' | b'\t' | b'\r' | b'\n' | b'?')
    {
        return Ok(true);
    }
    let from =
        // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "The pending declaration had no terminator in earlier prefixes, so searching earlier repeats only nonmatching bytes.")]
        (*scanned_to).saturating_sub(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Searching one byte earlier cannot find an old terminator in a pending declaration.")]
            1).max(XML_PREFIX.len());
    let end = memmem::find(&bytes[from..], b"?>").map(|offset| from + offset);
    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The cursor only avoids rescanning prefixes with no terminator; disabling it leaves declaration completion unchanged.")]
    *scanned_to =
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "A zero search cursor only rescans the same unterminated prefix before the next completion check.")]
        bytes.len();
    // A trailing `?` without a following `>` yet may be the first byte of a split `?>` terminator;
    // exclude it from the body length so chunk boundaries inside `?>` never trip the limit early.
    let body_end = end.unwrap_or_else(|| bytes.len() - usize::from(bytes.ends_with(b"?")));
    let body_len = body_end.saturating_sub(XML_PREFIX.len());
    if body_len > max_text_len {
        return Err(Error::resource_limit(Position::START)
            .with_context("XML declaration length limit exceeded"));
    }
    Ok(end.is_some())
}

/// Decide whether an incrementally-read byte stream can be parsed as UTF-8 or needs a stateful
/// decoder. Returns `Ok(None)` while a leading XML declaration is still split.
pub(super) fn initial_encoding(
    bytes: &[u8],
    complete: bool,
) -> Result<Option<InitialEncoding>, Error> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Incomplete empty input is also a prefix of every guarded encoding signature and returns None; complete empty input reaches the identical zero-BOM UTF-8 fallback.")]
    bytes.is_empty() {
        return Ok(complete.then_some(InitialEncoding::Utf8 {
            strip_bom: 0,
            check_bom_declaration: false,
        }));
    }
    if !complete
        && ([
            b"\xEF\xBB\xBF".as_slice(),
            b"\xFF\xFE".as_slice(),
            b"\xFE\xFF".as_slice(),
        ]
        .iter()
        .any(|signature| signature.starts_with(bytes))
            || is_incomplete_bomless_utf16_prefix(bytes))
    {
        return Ok(None);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok(Some(InitialEncoding::Utf8 {
            strip_bom: 3,
            check_bom_declaration: true,
        }));
    }
    if bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF])
        || is_bomless_utf16_le(bytes)
        || is_bomless_utf16_be(bytes)
    {
        let (encoding, strip_bom) =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Each signature in the enclosing guard returns Ok from detect before its fallible encoding-label branch.")]
            detect(bytes)?;
        return Ok(Some(InitialEncoding::Incremental {
            encoding,
            strip_bom,
            check_bom_declaration: true,
        }));
    }

    let probe = if bytes.starts_with(XML_PREFIX.as_bytes()) {
        bytes
    } else if !complete && XML_PREFIX.as_bytes().starts_with(bytes) {
        return Ok(None);
    } else {
        return Ok(Some(InitialEncoding::Utf8 {
            strip_bom: 0,
            check_bom_declaration: false,
        }));
    };

    match probe.get(XML_PREFIX.len()).copied() {
        Some(b' ' | b'\t' | b'\r' | b'\n') => {}
        None if !complete => return Ok(None),
        _ => {
            return Ok(Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false,
            }));
        }
    }
    let Some(decl_end) = find_subslice(probe, b"?>") else {
        return Ok(complete.then_some(InitialEncoding::Utf8 {
            strip_bom: 0,
            check_bom_declaration: false,
        }));
    };
    let decl_bytes = &probe[
        // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Including the first terminator byte adds only '?'; encoding_pseudo_attr reads a closed quoted value and cannot use this suffix.")]
        ..
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "The extra byte is the '?' of '?>', outside any successfully extracted quoted encoding value.")]
            decl_end];
    let decl = str::from_utf8(decl_bytes)?;
    let Some(name) = encoding_pseudo_attr(decl) else {
        return Ok(Some(InitialEncoding::Utf8 {
            strip_bom: 0,
            check_bom_declaration: false,
        }));
    };
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), "utf-8" | "utf8") {
        return Ok(Some(InitialEncoding::Utf8 {
            strip_bom: 0,
            check_bom_declaration: false,
        }));
    }
    let encoding = encoding_from_label(&name)?;
    Ok(Some(InitialEncoding::Incremental {
        encoding,
        strip_bom: 0,
        check_bom_declaration: false,
    }))
}

/// Check a BOM-selected encoding declaration once enough decoded text has arrived.
///
/// `false` means the declaration remains incomplete. `true` means it was either absent or has
/// been checked successfully, so a caller need not inspect it again.
pub(super) fn check_bom_declaration(encoding: Encoding, text: &str) -> Result<bool, Error> {
    if text.len() <= XML_PREFIX.len() {
        return Ok(false);
    }
    if !text.starts_with(XML_PREFIX) {
        return Ok(true);
    }
    if !text[XML_PREFIX.len()..].starts_with(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Whitespace membership is independent of array order.")]
        [' ', '\t', '\r', '\n'],
    ) {
        return Ok(true);
    }
    if !text.contains("?>") {
        return Ok(false);
    }
    check_bom_declaration_consistency(encoding, text)?;
    Ok(true)
}

/// Extract the `encoding="..."` value from a leading XML declaration in decoded text.
fn declared_encoding_str(text: &str) -> Option<String> {
    let end = text.find("?>")?;
    encoding_pseudo_attr(
        &text[
    // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: d6fa97c4ebcc.")]
    ..end],
    )
}

/// Valid first ASCII code unit of an XML document: `<` or XML whitespace `S`.
const fn is_xml_start_ascii(byte: u8) -> bool {
    matches!(byte, b'<' | b' ' | b'\t' | b'\n' | b'\r')
}

/// BOM-less UTF-16LE begins with `<` or XML whitespace `S` encoded as `[ascii, 0x00]`.
fn is_bomless_utf16_le(bytes: &[u8]) -> bool {
    matches!(bytes, [first, 0x00, ..] if is_xml_start_ascii(*first))
}

/// BOM-less UTF-16BE begins with `<` or XML whitespace `S` encoded as `[0x00, ascii]`.
fn is_bomless_utf16_be(bytes: &[u8]) -> bool {
    matches!(bytes, [0x00, second, ..] if is_xml_start_ascii(*second))
}

fn is_incomplete_bomless_utf16_prefix(bytes: &[u8]) -> bool {
    matches!(bytes, [first] if *first == 0x00 || is_xml_start_ascii(*first))
}

fn detect(bytes: &[u8]) -> Result<(Encoding, usize), Error> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok((Encoding::Utf8, 3));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Ok((Encoding::Utf16Le, 2));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Ok((Encoding::Utf16Be, 2));
    }
    if is_bomless_utf16_le(bytes) {
        return Ok((Encoding::Utf16Le, 0));
    }
    if is_bomless_utf16_be(bytes) {
        return Ok((Encoding::Utf16Be, 0));
    }
    if let Some(name) = declared_encoding(bytes) {
        return Ok((encoding_from_label(&name)?, 0));
    }
    Ok((Encoding::Utf8, 0))
}

fn encoding_from_label(name: &str) -> Result<Encoding, Error> {
    let lower = name.to_ascii_lowercase();
    if let Some(enc) =
        // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: b08489b8ed82 01c43daead81.")]
        windows_encoding(&lower)
    {
        return Ok(enc);
    }
    let enc = match lower.as_str() {
        "utf-8" | "utf8" => Encoding::Utf8,
        // Every IANA alias of US-ASCII and ISO-8859-1 (XML 1.0 §4.3.3) is matched here: the
        // WHATWG catalog below reads most of them as windows-1252.
        "us-ascii" | "ascii" | "ansi_x3.4-1968" | "ansi_x3.4-1986" | "iso-ir-6"
        | "iso_646.irv:1991" | "iso646-us" | "us" | "ibm367" | "cp367" | "csascii" => {
            Encoding::Ascii
        }
        "utf-16" | "utf-16le" => Encoding::Utf16Le,
        "utf-16be" => Encoding::Utf16Be,
        "iso-8859-1" | "latin1" | "latin-1" | "iso_8859-1:1987" | "iso_8859-1" | "iso-ir-100"
        | "l1" | "ibm819" | "cp819" | "csisolatin1" => Encoding::Latin1,
        // Any other label: resolve it through the WHATWG/`encoding_rs` catalog (Shift-JIS,
        // GBK, Big5, EUC-*, ISO-8859-2..16, KOI8, windows-125x, …). An unknown label is a
        // fatal error, not a silent fallback to UTF-8.
        _ => match RsEncoding::for_label(lower.as_bytes()) {
            Some(enc) => Encoding::Other(enc),
            None => return Err(Error::invalid_encoding(Position::START)),
        },
    };
    Ok(enc)
}

/// Extract the `encoding="..."` value from a leading XML declaration, if present.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let decl_end = find_subslice(bytes, b"?>")?;
    let decl_bytes = &bytes[
    // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 275e07e255aa.")]
    ..
    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 2eabf5f10fd2.")]
    decl_end];
    let decl = str::from_utf8(decl_bytes).ok()?;
    encoding_pseudo_attr(decl)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Decoder capacity arithmetic changes only reservation. BOM consistency is already forced for UTF-16 signatures and otherwise agrees with detected labels; legacy consistency always succeeds. The windows aliases resolve identically through encoding_rs. A trailing question mark cannot complete an encoding attribute or quote, and oversized windows yield no matches. Campaign: 756d45c69ab4.")]
    needle.is_empty() || needle.len() > haystack.len() {
        return
        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "Option<T>::default() is None, exactly the replaced return value; no side effects are removed. Campaign: d89f4c81a893.")]
        None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]

    #[test]
    fn interrupted_campaign_complete_utf8_declines_invalid_or_non_utf8_input() {
        for bytes in [
            &b"\xff\xfe"[..],
            &b"\xff"[..],
            &b"\0\0\xfe\xff"[..],
            &b"<?xml version='1.0' encoding='unsupported'?><r/>"[..],
            &b"<?xml version='1.0' encoding='windows-1252'?><r/>"[..],
            &b"\xef\xbb\xbf<?xml version='1.0' encoding='UTF-16'?><r/>"[..],
        ] {
            assert_eq!(super::borrow_complete_utf8(bytes, usize::MAX), None);
        }
        assert_eq!(super::borrow_complete_utf8(b"<", usize::MAX), Some("<"));
        for character in ['\u{7f}', '\u{80}', '\u{9f}'] {
            let input = format!("<r>{character}</r>");
            assert_eq!(
                super::borrow_complete_utf8(input.as_bytes(), usize::MAX),
                None
            );
        }
        assert!(!super::has_preceding_ascii_whitespace(b"encoding", 0));
        assert!(super::has_preceding_ascii_whitespace(b" encoding", 1));
        assert_eq!(
            super::encoding_from_label("windows-1252"),
            Ok(super::Encoding::Other(WINDOWS_1252))
        );
        assert_eq!(
            super::encoding_from_label("cp1252"),
            Ok(super::Encoding::Other(WINDOWS_1252))
        );
    }

    #[test]
    fn campaign_encoding_whitespace_and_exact_declaration_limits() {
        for whitespace in [' ', '\t', '\r', '\n'] {
            let declaration = format!("<?xml{whitespace}version='1.0' encoding='utf-8'");
            assert_eq!(
                super::encoding_pseudo_attr(&declaration).as_deref(),
                Some("utf-8")
            );
            let complete = format!("{declaration}?><r/>");
            assert!(super::check_bom_declaration(super::Encoding::Utf8, &complete).unwrap());
            let conflicting = format!("<?xml{whitespace}version='1.0' encoding='utf-16'?><r/>");
            assert!(super::check_bom_declaration(super::Encoding::Utf8, &conflicting).is_err());
        }
        let xml = "<?xml version='1.0'?><r/>";
        let limit = xml.find("?>").unwrap() - "<?xml".len();
        assert_eq!(
            super::borrow_complete_utf8(xml.as_bytes(), limit),
            Some(xml)
        );
        assert_eq!(super::borrow_complete_utf8(xml.as_bytes(), limit - 1), None);
        let prefix = "<?xml version='1.0'";
        let limit = prefix.len() - "<?xml".len();
        assert!(super::declaration_complete(prefix.as_bytes(), &mut 0, limit).is_ok());
        assert!(super::declaration_complete(prefix.as_bytes(), &mut 0, limit - 1).is_err());
        assert!(super::declaration_complete(b"<?xml-stylesheet?>", &mut 0, 0).unwrap());

        // Splitting inside `?>` must not count the trailing `?` against `max_text_len`.
        let split_q = "<?xml version='1.0'?";
        let mut scanned = 0;
        assert!(!super::declaration_complete(split_q.as_bytes(), &mut scanned, limit).unwrap());
        assert!(super::declaration_complete(xml.as_bytes(), &mut scanned, limit).unwrap());
        // Once another byte follows that `?` without closing `?>`, the `?` counts as body text.
        assert!(super::declaration_complete(b"<?xml version='1.0'? ", &mut 0, limit).is_err());
        assert!(super::declaration_complete(b"<?xml version='1.0'??", &mut 0, limit).is_err());
    }
    use alloc::format;

    use super::*;

    #[test]
    fn replay_xml_encoding_prefixes_wait_only_when_the_input_is_incomplete() {
        assert!(matches!(initial_encoding(b"<?xml", false), Ok(None)));
        for prefix in [b"<".as_slice(), b"<?", b"<?x", b"<?xm", b"<?xml"] {
            assert!(
                matches!(
                    initial_encoding(prefix, true),
                    Ok(Some(InitialEncoding::Utf8 {
                        strip_bom: 0,
                        check_bom_declaration: false
                    }))
                ),
                "{prefix:?}"
            );
        }
    }

    #[test]
    fn complete_utf8_borrowing_accepts_legal_non_ascii_and_defers_short_bom_input() {
        assert_eq!(
            borrow_complete_utf8("<a>é\u{a0}\u{fffd}\u{10000}</a>".as_bytes(), 1024),
            Some("<a>é\u{a0}\u{fffd}\u{10000}</a>")
        );
        assert_eq!(borrow_complete_utf8(b"<a>\x0c</a>", 1024), None);
        assert_eq!(
            borrow_complete_utf8(b"\xEF\xBB\xBF<r>x</r>", 1024),
            Some("<r>x</r>")
        );
        assert_eq!(borrow_complete_utf8(b"\xEF\xBB\xBF<r/>", 1024), None);
        assert_eq!(
            borrow_complete_utf8(b"\xEF\xBB\xBF<?xml version='1.0'", 1024),
            None
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn private_initial_encoding_and_bom_edges() {
        assert_eq!(
            initial_encoding(&[], true).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false
            })
        );
        assert_eq!(
            initial_encoding(b"<?xmlx", false).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false
            })
        );
        assert_eq!(
            initial_encoding(br#"<?xml version="1.0" encoding="utf-8"?><r/>"#, false).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false
            })
        );
        assert!(check_bom_declaration_consistency(Encoding::Ascii, "").is_ok());
        assert!(
            check_bom_declaration_consistency(Encoding::Latin1, "<?xml encoding='latin1'?>")
                .is_ok()
        );
        assert!(
            check_bom_declaration_consistency(Encoding::Utf8, "<?xml encoding='UTF8'?>").is_ok()
        );
        assert!(
            check_bom_declaration_consistency(Encoding::Utf8, "<?xml encoding='utf-16'?>").is_err()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn initial_encoding_finishes_complete_bare_xml_prefix() {
        assert_eq!(
            initial_encoding(b"<?xml", true).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false
            })
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn initial_encoding_waits_for_split_xml_prefix() {
        assert_eq!(initial_encoding(b"<?x", false).unwrap(), None);
    }

    #[test]
    fn detect_keeps_builtin_unicode_encoding_variants() {
        assert_eq!(
            detect(br#"<?xml version="1.0" encoding="utf-8"?><r/>"#).unwrap(),
            (Encoding::Utf8, 0)
        );
        assert_eq!(
            detect(br#"<?xml version="1.0" encoding="utf-16le"?><r/>"#).unwrap(),
            (Encoding::Utf16Le, 0)
        );
        assert_eq!(
            detect(br#"<?xml version="1.0" encoding="utf-16be"?><r/>"#).unwrap(),
            (Encoding::Utf16Be, 0)
        );
    }

    #[test]
    fn detect_keeps_latin1_and_ascii_aliases_out_of_the_whatwg_fallback() {
        for label in [
            "iso-8859-1",
            "latin1",
            "latin-1",
            "ISO_8859-1",
            "iso-ir-100",
            "l1",
            "IBM819",
            "CP819",
            "csISOLatin1",
        ] {
            let xml = format!("<?xml version=\"1.0\" encoding=\"{label}\"?><r/>");
            assert_eq!(detect(xml.as_bytes()).unwrap(), (Encoding::Latin1, 0));
        }
        for label in [
            "us-ascii",
            "ascii",
            "ANSI_X3.4-1968",
            "ANSI_X3.4-1986",
            "iso-ir-6",
            "ISO646-US",
            "us",
            "IBM367",
            "cp367",
            "csASCII",
        ] {
            let xml = format!("<?xml version=\"1.0\" encoding=\"{label}\"?><r/>");
            assert_eq!(detect(xml.as_bytes()).unwrap(), (Encoding::Ascii, 0));
        }
        // The colons in these names keep them out of an encoding declaration.
        assert_eq!(
            encoding_from_label("ISO_8859-1:1987").unwrap(),
            Encoding::Latin1
        );
        assert_eq!(
            encoding_from_label("ISO_646.irv:1991").unwrap(),
            Encoding::Ascii
        );
    }

    #[test]
    fn find_subslice_empty_needle_is_not_a_match() {
        assert_eq!(find_subslice(b"abc", b""), None);
    }

    #[test]
    fn find_subslice_matches_full_haystack() {
        assert_eq!(find_subslice(b"?>", b"?>"), Some(0));
    }

    #[test]
    fn reader_support_ascii_boundary_and_utf16_capacity_do_not_change_decoding() {
        let mut ascii = br#"<?xml version="1.0" encoding="us-ascii"?><r>"#.to_vec();
        ascii.push(0x80);
        ascii.extend_from_slice(b"</r>");
        assert!(decode(&ascii).is_err());
        assert_eq!(decode_body(Encoding::Ascii, b"\x7f").unwrap(), "\u{7f}");

        let utf16 = [b'<', 0, b'r', 0, b'/', 0, b'>', 0];
        assert_eq!(decode_body(Encoding::Utf16Le, &utf16).unwrap(), "<r/>");
    }

    #[test]
    fn reader_support_encoding_pseudo_attribute_grammar_edges() {
        assert_eq!(
            encoding_pseudo_attr("<?xml \t encoding \r = \n 'utf-8'"),
            Some("utf-8".into())
        );
        assert_eq!(
            encoding_pseudo_attr("<?xml myencoding='bad' encoding=\"latin1\""),
            Some("latin1".into())
        );
        for declaration in [
            "xyzzy version='1.0' encoding='utf-8'",
            "<?xmlversion='1.0' encoding='utf-8'",
            "<?xml version='1.0' encoding=utf-8",
            "<?xml version='1.0' encoding=uu",
            "<?xml version='1.0' encoding=",
            "<?xml version='1.0' encoding",
            "<?xml version='1.0' encodingx='utf-8'",
        ] {
            assert_eq!(encoding_pseudo_attr(declaration), None, "{declaration:?}");
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn reader_support_initial_encoding_branch_matrix() {
        for prefix in [
            b"\xEF".as_slice(),
            b"\xEF\xBB".as_slice(),
            b"\xFF".as_slice(),
            b"\xFE".as_slice(),
            b"<".as_slice(),
            b"\0".as_slice(),
        ] {
            assert_eq!(initial_encoding(prefix, false).unwrap(), None, "{prefix:?}");
        }

        assert_eq!(
            initial_encoding(b"\xEF\xBB\xBF<r/>", false).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 3,
                check_bom_declaration: true,
            })
        );
        assert!(matches!(
            initial_encoding(&[0, b'<', 0, b'r', 0, b'/', 0, b'>'], false).unwrap(),
            Some(InitialEncoding::Incremental {
                encoding: Encoding::Utf16Be,
                strip_bom: 0,
                check_bom_declaration: true,
            })
        ));
        assert_eq!(
            initial_encoding(b"plain", false).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false,
            })
        );
        assert_eq!(initial_encoding(b"<?xml ", false).unwrap(), None);
        assert_eq!(
            initial_encoding(b"<?xml ", true).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false,
            })
        );
        assert_eq!(
            initial_encoding(b"<?xml ?>", false).unwrap(),
            Some(InitialEncoding::Utf8 {
                strip_bom: 0,
                check_bom_declaration: false,
            })
        );

        let latin1 =
            initial_encoding(br#"<?xml version="1.0" encoding="latin1"?><r/>"#, false).unwrap();
        assert!(matches!(
            latin1,
            Some(InitialEncoding::Incremental {
                encoding: Encoding::Latin1,
                strip_bom: 0,
                check_bom_declaration: false,
            })
        ));
    }

    #[cfg(feature = "std")]
    #[test]
    fn reader_support_incremental_bom_declaration_completion_edges() {
        assert!(!check_bom_declaration(Encoding::Utf8, "").unwrap());
        assert!(!check_bom_declaration(Encoding::Utf8, "<?xml").unwrap());
        assert!(check_bom_declaration(Encoding::Utf8, "plain text").unwrap());
        assert!(check_bom_declaration(Encoding::Utf8, "<?xmlx").unwrap());
        assert!(!check_bom_declaration(Encoding::Utf8, "<?xml ").unwrap());
        assert!(check_bom_declaration(Encoding::Utf8, "<?xml encoding='utf-8'?>").unwrap());
        assert!(check_bom_declaration(Encoding::Utf8, "<?xml encoding='utf-16'?>").is_err());
    }

    #[test]
    fn reader_support_declaration_probe_uses_the_complete_declaration() {
        let prefix = "<?xml version='1.0' ";
        let suffix = "encoding='iso-8859-1'?>";
        for length in [399, 400, 401, 1024] {
            let padding = " ".repeat(length - prefix.len() - suffix.len());
            let declaration = format!("{prefix}{padding}{suffix}");
            let mut input = declaration.as_bytes().to_vec();
            input.extend_from_slice(b"<r>\xe9</r>");
            assert_eq!(declared_encoding(&input), Some("iso-8859-1".into()));
            assert_eq!(detect(&input).unwrap(), (Encoding::Latin1, 0));
            assert!(decode(&input).unwrap().ends_with("<r>é</r>"));
            assert_eq!(initial_encoding(&input[..length - 1], false).unwrap(), None);
            assert!(matches!(
                initial_encoding(&input, false).unwrap(),
                Some(InitialEncoding::Incremental {
                    encoding: Encoding::Latin1,
                    ..
                })
            ));
        }
    }
}
