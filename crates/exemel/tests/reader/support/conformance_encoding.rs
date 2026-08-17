//! Whole-input decoder oracle for `XMLconf`, retained from `src/reader/encoding.rs`.
//!
//! This deliberately does not use the production streaming decoder: malformed encodings must
//! still be rejected independently, and external resource text must retain its decoded contents.

use std::borrow::Cow;
use std::str;

use encoding_rs::{Encoding as RsEncoding, WINDOWS_1252};
use exemel::{Error, Position};

const XML_PREFIX: &str = "<?xml";
const ENCODING_PSEUDO_ATTR: &str = "encoding";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    Utf8,
    Ascii,
    Utf16Le,
    Utf16Be,
    Latin1,
    Other(&'static RsEncoding),
}

pub(super) fn decode(bytes: &[u8]) -> Result<Cow<'_, str>, Error> {
    let (enc, start) = detect(bytes)?;
    let had_bom = start > 0 || bytes.starts_with(&[0x3C, 0x00]) || bytes.starts_with(&[0x00, 0x3C]);
    let body = &bytes[start..];
    let decoded = decode_body(enc, body)?;
    if had_bom {
        check_bom_declaration_consistency(enc, &decoded)?;
    }
    Ok(decoded)
}

fn decode_body(enc: Encoding, body: &[u8]) -> Result<Cow<'_, str>, Error> {
    match enc {
        Encoding::Utf8 => match str::from_utf8(body) {
            Ok(s) => Ok(Cow::Borrowed(s)),
            Err(_) => Err(Error::invalid_encoding(Position::START)),
        },
        Encoding::Ascii => match body.iter().position(|&b| b >= 0x80) {
            Some(_) => Err(Error::invalid_encoding(Position::START)),
            None => Ok(String::from_utf8_lossy(body)),
        },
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
            let mut s = String::with_capacity(body.len() / 2);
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
        Encoding::Other(enc) => enc
            .decode_without_bom_handling_and_without_replacement(body)
            .ok_or_else(|| Error::invalid_encoding(Position::START)),
    }
}

fn check_bom_declaration_consistency(enc: Encoding, text: &str) -> Result<(), Error> {
    let Some(name) = declared_encoding_str(text) else {
        return Ok(());
    };
    let lower = name.to_ascii_lowercase();
    let compatible = match enc {
        Encoding::Utf8 => matches!(lower.as_str(), "utf-8" | "utf8"),
        Encoding::Utf16Le | Encoding::Utf16Be => {
            matches!(lower.as_str(), "utf-16" | "utf-16le" | "utf-16be")
        }
        Encoding::Latin1 | Encoding::Ascii | Encoding::Other(_) => true,
    };
    if compatible {
        Ok(())
    } else {
        Err(Error::invalid_encoding(Position::START))
    }
}

fn encoding_pseudo_attr(decl: &str) -> Option<String> {
    if !decl.starts_with(XML_PREFIX) {
        return None;
    }
    if !decl[XML_PREFIX.len()..].starts_with([' ', '\t', '\r', '\n']) {
        return None;
    }
    let bytes = decl.as_bytes();
    let mut from = XML_PREFIX.len();
    while let Some(rel) = decl[from..].find(ENCODING_PSEUDO_ATTR) {
        let idx = from + rel;
        let preceded_by_ws = idx > 0 && bytes[idx - 1].is_ascii_whitespace();
        let after = decl[idx + ENCODING_PSEUDO_ATTR.len()..].trim_start();
        if preceded_by_ws && let Some(rest) = after.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next()?;
            if quote != '"' && quote != '\'' {
                return None;
            }

            let inner = &rest[1..];
            let close = inner.find(quote)?;
            return Some(inner[..close].into());
        }
        from = idx + ENCODING_PSEUDO_ATTR.len();
    }
    None
}

fn declared_encoding_str(text: &str) -> Option<String> {
    let end = text.find("?>")?;
    encoding_pseudo_attr(&text[..end])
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
    if bytes.starts_with(&[0x3C, 0x00]) {
        return Ok((Encoding::Utf16Le, 0));
    }
    if bytes.starts_with(&[0x00, 0x3C]) {
        return Ok((Encoding::Utf16Be, 0));
    }
    if let Some(name) = declared_encoding(bytes) {
        return Ok((encoding_from_label(&name)?, 0));
    }
    Ok((Encoding::Utf8, 0))
}

fn encoding_from_label(name: &str) -> Result<Encoding, Error> {
    let lower = name.to_ascii_lowercase();
    if matches!(lower.as_str(), "windows-1252" | "cp1252") {
        return Ok(Encoding::Other(WINDOWS_1252));
    }
    let enc = match lower.as_str() {
        "utf-8" | "utf8" => Encoding::Utf8,
        "us-ascii" | "ascii" | "ansi_x3.4-1968" | "ansi_x3.4-1986" | "iso-ir-6"
        | "iso_646.irv:1991" | "iso646-us" | "us" | "ibm367" | "cp367" | "csascii" => {
            Encoding::Ascii
        }
        "utf-16" | "utf-16le" => Encoding::Utf16Le,
        "utf-16be" => Encoding::Utf16Be,
        "iso-8859-1" | "latin1" | "latin-1" | "iso_8859-1:1987" | "iso_8859-1" | "iso-ir-100"
        | "l1" | "ibm819" | "cp819" | "csisolatin1" => Encoding::Latin1,
        _ => match RsEncoding::for_label(lower.as_bytes()) {
            Some(enc) => Encoding::Other(enc),
            None => return Err(Error::invalid_encoding(Position::START)),
        },
    };
    Ok(enc)
}

fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let decl_end = find_subslice(bytes, b"?>")?;
    let decl_bytes = &bytes[..decl_end];
    let decl = str::from_utf8(decl_bytes).ok()?;
    encoding_pseudo_attr(decl)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
