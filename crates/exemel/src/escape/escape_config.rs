//! Context-dependent escaping rules and the shared escaping routines that apply them.
//!
//! The escaping *decision* (which character maps to which entity, in which context) is
//! centralized here so the writer, XSLT result output, and canonicalizer agree.
//! Each caller keeps its own scanning and output strategy and consults
//! [`escape_byte`] / [`escape_char`] for the per-character replacement.

#[cfg(any(feature = "dsig", test))]
use core::fmt::{self, Write};

use super::WsEscape;

/// The context-dependent escaping rules for one serialization pass.
///
/// Use the attribute configuration when serializing an attribute, not the text
/// configuration: quotation marks and tabs require different handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EscapeConfig {
    /// Attribute-value context: escape `"`, and (with a whitespace mode) `\t`/`\n`.
    pub attr: bool,
    /// Escape `>` as `&gt;`. Always set in text; unset for attributes under Canonical XML and
    /// the XSLT result writer, which leave `>` literal in attribute values.
    pub escape_gt: bool,
    /// How `\t`/`\n` (attribute only) and `\r` (both contexts) are escaped.
    pub ws: WsEscape,
}

impl EscapeConfig {
    /// Standard XML text content: escapes `&`, `<`, `>`, and CR (decimal references).
    pub const XML_TEXT: Self = Self {
        attr: false,
        escape_gt: true,
        ws: WsEscape::Decimal,
    };
    /// Standard XML attribute value: additionally escapes `"`, tab, and newline (decimal).
    pub const XML_ATTR: Self = Self {
        attr: true,
        escape_gt: true,
        ws: WsEscape::Decimal,
    };
    /// Canonical XML text: escapes `&`, `<`, `>`, and CR (hexadecimal references).
    #[cfg_attr(
        all(
            not(any(feature = "c14n", feature = "internal-bench", test)),
            feature = "xslt"
        ),
        expect(
            dead_code,
            reason = "canonical escaping is used by Canonical XML output"
        )
    )]
    pub const C14N_TEXT: Self = Self {
        attr: false,
        escape_gt: true,
        ws: WsEscape::Hex,
    };
    /// Canonical XML attribute value: escapes `&`, `<`, `"`, tab, newline, CR (hex); leaves `>`.
    #[cfg_attr(
        all(
            not(any(feature = "c14n", feature = "internal-bench", test)),
            feature = "xslt"
        ),
        expect(
            dead_code,
            reason = "canonical escaping is used by Canonical XML output"
        )
    )]
    pub const C14N_ATTR: Self = Self {
        attr: true,
        escape_gt: false,
        ws: WsEscape::Hex,
    };
}

/// The replacement entity for ASCII byte `b` under `cfg`, or `None` if `b` is emitted literally.
///
/// Only the ASCII markup/whitespace bytes are ever escaped; every other byte (including all
/// non-ASCII UTF-8 continuation bytes) returns `None`.
#[must_use]
pub const fn escape_byte(b: u8, cfg: EscapeConfig) -> Option<&'static str> {
    // One test rejects the common case, a byte that no configuration escapes.
    if b >= 64 || ESCAPABLE & (1 << b) == 0 {
        return None;
    }
    match b {
        b'&' => Some("&amp;"),
        b'<' => Some("&lt;"),
        b'>' if cfg.escape_gt => Some("&gt;"),
        b'"' if cfg.attr => Some("&quot;"),
        b'\t' if cfg.attr => cfg.ws.tab(),
        b'\n' if cfg.attr => cfg.ws.newline(),
        b'\r' => cfg.ws.carriage_return(),
        _ => None,
    }
}

/// The bytes that at least one configuration escapes, one bit per byte value below 64.
const ESCAPABLE: u64 =
    1 << b'&' | 1 << b'<' | 1 << b'>' | 1 << b'"' | 1 << b'\t' | 1 << b'\n' | 1 << b'\r';

/// The replacement entity for `char` `c` under `cfg`, or `None` if `c` is emitted literally.
#[must_use]
#[cfg(any(feature = "internal-bench", test))]
pub fn escape_char(c: char, cfg: EscapeConfig) -> Option<&'static str> {
    // Every escaped character is ASCII, and `escape_byte` rejects the bytes from 0x80 to 0xFF.
    u8::try_from(c).ok().and_then(|b| escape_byte(b, cfg))
}

/// Write `s` to `out`, replacing characters per `cfg`. A convenience for callers that do not need
/// their own scanning strategy or per-character validation.
///
/// # Errors
/// Propagates any error returned by the `out` sink.
#[cfg(any(feature = "dsig", test))]
pub fn write_escaped<W: Write>(out: &mut W, s: &str, cfg: EscapeConfig) -> fmt::Result {
    let bytes = s.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(rep) = escape_byte(b, cfg) {
            out.write_str(&s[last..i])?;
            out.write_str(rep)?;
            last = i + 1;
        }
    }
    out.write_str(&s[last..])
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[test]
    fn escape_output_stops_at_each_failed_literal_or_entity_write() {
        struct Sink {
            calls: usize,
            fail_at: usize,
        }
        impl Write for Sink {
            fn write_str(&mut self, _: &str) -> fmt::Result {
                let call = self.calls;
                self.calls += 1;
                if call == self.fail_at {
                    Err(fmt::Error)
                } else {
                    Ok(())
                }
            }
        }
        for fail_at in 0..5 {
            let mut out = Sink { calls: 0, fail_at };
            assert!(
                write_escaped(&mut out, "before&middle<after", EscapeConfig::C14N_TEXT).is_err()
            );
            assert_eq!(out.calls, fail_at + 1);
        }
    }
}
