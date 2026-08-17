//! Standard (RFC 4648) base64 encoding and decoding for XML Signature 1.1 `DigestValue` and `SignatureValue`.
//! Uses the `base64` crate's strict `STANDARD` engine, with canonical padding and no trailing bits.
//! XML permits whitespace within `base64Binary` content.
//! [`decode`] accepts this whitespace and decodes values directly into its output buffer.

use alloc::string::String;
use alloc::vec::Vec;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// Encode `data` as standard base64 (with `=` padding).
///
#[must_use]
pub(crate) fn encode(data: &[u8]) -> String {
    STANDARD.encode(data)
}

/// Append the standard base64 encoding of `data` (with `=` padding) to `out`.
pub(crate) fn encode_into(data: &[u8], out: &mut String) {
    STANDARD.encode_string(data, out);
}

/// Decode standard base64, ignoring ASCII whitespace. Returns `None` on an invalid character, a
/// malformed length, non-canonical padding, or non-zero trailing bits.
///
/// Whitespace within XML `base64Binary` content is accepted, but invalid characters are not.
#[must_use]
pub(crate) fn decode(text: impl AsRef<str>) -> Option<Vec<u8>> {
    let text = text.as_ref();
    let mut encoded_len = 0;
    let mut has_xml_whitespace =
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The whitespace decoder and strict STANDARD decoder accept the same compact alphabet, padding and trailing bits.")]
        false;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() {
            has_xml_whitespace = true;
        } else {
            encoded_len += 1;
        }
    }
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The whitespace decoder and strict STANDARD decoder accept the same compact alphabet, padding and trailing bits.")]
    has_xml_whitespace {
        decode_xml_whitespace(text, encoded_len)
    } else {
        STANDARD.decode(text).ok()
    }
}

fn decode_xml_whitespace(text: &str, encoded_len: usize) -> Option<Vec<u8>> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "the final quartet_len check rejects an incomplete quartet even without this early rejection")]
    !encoded_len.is_multiple_of(
        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "accepting every length here is redundant with the final quartet_len==0 check")]
        4,
    ) {
        return None;
    }

    let mut decoded = Vec::with_capacity(encoded_len / 4 * 3);
    let mut quartet = [
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every quartet slot is overwritten before decoding; incomplete quartets never read the initial fill.")]
        0; 4];
    let mut quartet_len = 0;
    let mut saw_padding = false;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if saw_padding {
            return None;
        }
        quartet[quartet_len] = byte;
        quartet_len += 1;
        if quartet_len == quartet.len() {
            saw_padding = decode_quartet(quartet, &mut decoded)?;
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "usize::default() is identically 0")]
            quartet_len = 0;
        }
    }
    (quartet_len == 0).then_some(decoded)
}

/// Streaming standard-base64 validator that checks RFC 4648 syntax, canonical padding, and
/// zero trailing bits across text chunks without allocating a decoded buffer.
#[derive(Default)]
pub(super) struct Validator {
    quartet: [u8; 4],
    quartet_len: usize,
    saw_padding: bool,
}

impl Validator {
    pub(crate) fn update(&mut self, chunk: &str) -> bool {
        for byte in chunk.bytes() {
            if byte.is_ascii_whitespace() {
                continue;
            }
            if self.saw_padding {
                return false;
            }
            self.quartet[self.quartet_len] = byte;
            self.quartet_len += 1;
            if self.quartet_len == 4 {
                let Some(padded) = validate_quartet(self.quartet) else {
                    return false;
                };
                self.saw_padding = padded;
                self.quartet_len = 0;
            }
        }
        true
    }

    pub(crate) const fn finish(self) -> bool {
        self.quartet_len == 0
    }
}

/// Streaming standard-base64 decoder across text chunks without concatenating them first.
pub(crate) struct Decoder {
    decoded: Vec<u8>,
    quartet: [u8; 4],
    quartet_len: usize,
    saw_padding: bool,
}

impl Decoder {
    pub(super) fn with_encoded_capacity(encoded_bytes: usize) -> Self {
        Self {
            decoded: Vec::with_capacity(encoded_bytes / 4 * 3),
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "every slot in quartet is overwritten before validate_quartet/decode_quartet reads it")]
            quartet: [0; 4],
            quartet_len: 0,
            saw_padding: false,
        }
    }

    pub(crate) fn update(&mut self, chunk: &str) -> bool {
        for byte in chunk.bytes() {
            if byte.is_ascii_whitespace() {
                continue;
            }
            if self.saw_padding {
                return false;
            }
            self.quartet[self.quartet_len] = byte;
            self.quartet_len += 1;
            if self.quartet_len == 4 {
                let Some(padded) = decode_quartet(self.quartet, &mut self.decoded) else {
                    return false;
                };
                self.saw_padding = padded;
                self.quartet_len = 0;
            }
        }
        true
    }

    pub(crate) fn finish(self) -> Option<Vec<u8>> {
        (self.quartet_len == 0).then_some(self.decoded)
    }
}

fn validate_quartet(quartet: [u8; 4]) -> Option<bool> {
    let _first = base64_value(quartet[0])?;
    let second = base64_value(quartet[1])?;
    match (quartet[2], quartet[3]) {
        (b'=', b'=') => (second.trailing_zeros() >= 4).then_some(true),
        (b'=', _) => None,
        (third, b'=') => {
            let third = base64_value(third)?;
            (third.trailing_zeros() >= 2).then_some(true)
        }
        (third, fourth) => {
            let _third = base64_value(third)?;
            let _fourth = base64_value(fourth)?;
            Some(false)
        }
    }
}

fn decode_quartet(quartet: [u8; 4], decoded: &mut Vec<u8>) -> Option<bool> {
    let first = base64_value(quartet[0])?;
    let second = base64_value(quartet[1])?;
    match (quartet[2], quartet[3]) {
        (b'=', b'=') => {
            if second & 0b0000_1111 != 0 {
                return None;
            }
            decoded.push((first << 2) | (second >> 4));
            Some(true)
        }
        (b'=', _) => None,
        (third, b'=') => {
            let third = base64_value(third)?;
            if third & 0b0000_0011 != 0 {
                return None;
            }
            decoded
                .extend_from_slice(&[(first << 2) | (second >> 4), (second << 4) | (third >> 2)]);
            Some(true)
        }
        (third, fourth) => {
            let third = base64_value(third)?;
            let fourth = base64_value(fourth)?;
            decoded.extend_from_slice(&[
                (first << 2) | (second >> 4),
                (second << 4) | (third >> 2),
                (third << 6) | fourth,
            ]);
            Some(false)
        }
    }
}

const fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::string::String;
    use alloc::vec::Vec;

    use base64::Engine as _;

    use super::{STANDARD, decode, encode};
    use alloc::vec;

    #[test]
    fn whitespace_decoder_bounds_retained_allocation_and_preserves_bytes() {
        for length in [3, 6, 12, 24] {
            let input = vec![b'a'; length];
            let compact = encode(&input);
            let spaced = with_xml_whitespace(&compact);
            let decoded = decode(&spaced).unwrap();
            assert_eq!(decoded, input);
            assert!(
                decoded.capacity() <= compact.len() / 4 * 3,
                "whitespace decoding retained excess capacity for {length} bytes",
            );
        }
    }

    #[test]
    fn base64_round_trips() {
        for (bytes, encoded) in [
            (&b""[..], ""),
            (b"f".as_slice(), "Zg=="),
            (b"fo".as_slice(), "Zm8="),
            (b"foo".as_slice(), "Zm9v"),
            (b"foob".as_slice(), "Zm9vYg=="),
            (b"fooba".as_slice(), "Zm9vYmE="),
            (b"foobar".as_slice(), "Zm9vYmFy"),
        ] {
            assert_eq!(encode(bytes), encoded);
            assert_eq!(decode(encode(bytes)).unwrap(), bytes);
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode("Zm9vYmFy").unwrap(), b"foobar");
        let owned = String::from("Zm9vYmFy");
        assert_eq!(decode(&owned).unwrap(), b"foobar");
        assert_eq!(decode(owned).unwrap(), b"foobar");
        assert_eq!(decode(" \n\tZm 9v\r\nYg==\t ").unwrap(), b"foob");
        for invalid in [
            "TWE=garbage",
            "TWE=A",
            "TWE",
            "T===",
            "Zh==",
            "Zm=9",
            "Zm$=",
            "Z",
            "Zg===",
            "Z m =",
        ] {
            assert!(decode(invalid).is_none(), "{invalid} should be rejected");
        }
    }

    fn with_xml_whitespace(compact: &str) -> String {
        let mut formatted = String::from("\t");
        for (index, byte) in compact.bytes().enumerate() {
            formatted.push(char::from(byte));
            formatted.push(match index % 4 {
                0 => ' ',
                1 => '\t',
                2 => '\r',
                _ => '\n',
            });
        }
        formatted
    }

    #[test]
    fn whitespace_decode_matches_standard_for_valid_values() {
        for len in [0, 1, 2, 3, 4, 5, 31, 32, 33, 255] {
            let bytes: Vec<u8> = (0..len)
                .map(|index| u8::try_from(index).unwrap().wrapping_mul(73))
                .collect();
            let compact = encode(&bytes);
            assert_eq!(
                decode(with_xml_whitespace(&compact)),
                STANDARD.decode(compact).ok()
            );
        }
    }

    #[test]
    fn whitespace_decode_rejects_noncanonical_and_invalid_values() {
        for malformed in [
            "TWE=garbage",
            "TWE=A",
            "TWE",
            "T===",
            "Zh==",
            "Zm9=",
            "Zm=9",
            "Zm$=",
            "Z",
            "Zg===",
            "Zg==Zm8=",
            "Zg==\u{00a0}",
        ] {
            assert_eq!(
                decode(with_xml_whitespace(malformed)),
                STANDARD.decode(malformed).ok(),
                "{malformed:?}"
            );
        }
    }

    #[test]
    fn whitespace_decoder_observes_quartet_and_padding_boundaries() {
        for (encoded, expected) in [
            (" Z g = = ", b"f".as_slice()),
            ("Z m 8 =", b"fo".as_slice()),
            (" Z m 9 v ", b"foo".as_slice()),
            ("\r\nY W J j Z A = =\t", b"abcd".as_slice()),
        ] {
            assert_eq!(decode(encoded).as_deref(), Some(expected), "{encoded:?}");
        }

        for malformed in [
            "Z g =",
            "Zg== A",
            "Zg==\nZg==",
            "Zm8= Zg==",
            "Zh==",
            "Z C = =",
            "Zm9=",
            "Z m K =",
            "=m9v",
            "Zm=v",
            "Zm9!",
        ] {
            assert_eq!(decode(malformed), None, "{malformed:?}");
        }

        assert_eq!(decode("Zm9v"), Some(b"foo".to_vec()));
        assert_eq!(decode(""), Some(Vec::new()));
    }

    #[test]
    fn whitespace_decoder_reports_invalid_unpadded_quartet_positions() {
        for invalid in [" !m9v ", " Zm!v ", " Zm9! "] {
            assert!(decode(invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn streaming_validator_checks_whitespace_padding_trailing_bits_and_quartet_positions() {
        for valid in ["", " Z g = = ", "ZQ==", "ZmE=", "Zm8=", " Z m 9 v "] {
            let mut validator = super::Validator::default();
            assert!(validator.update(valid), "{valid:?} should validate");
            assert!(validator.finish(), "{valid:?} should finish");
        }
        // Invalid single-chunk inputs covering every quartet slot, trailing-bit boundary,
        // padding continuation, and whitespace-before-invalid-char. Complete invalid quartets
        // must fail in `update` itself rather than relying on `finish()` seeing `quartet_len == 4`.
        for invalid in [
            "!!!!", "!g==", "Z!==", "ZI==", // second = 8 (trailing_zeros == 3, < 4)
            "Zm!=", "ZmC=", // third = 2 (trailing_zeros == 1, < 2)
            "Zm8=Zm9v", "Zm!v", "Zm9!", "Zm=v",
        ] {
            let mut validator = super::Validator::default();
            assert!(
                !validator.update(invalid),
                "{invalid:?} must be rejected directly by Validator::update"
            );
        }
        let mut short_invalid = super::Validator::default();
        assert!(short_invalid.update(" !"));
        assert!(!short_invalid.finish());
        // Whitespace followed by incomplete quartet must not break out early on whitespace.
        let mut incomplete = super::Validator::default();
        assert!(incomplete.update(" Zg="));
        assert!(!incomplete.finish());
    }

    #[test]
    fn streaming_decoder_reserves_exact_capacity_and_rejects_invalid_chunks() {
        let mut decoder = super::Decoder::with_encoded_capacity(24);
        assert_eq!(decoder.decoded.capacity(), 18);
        let initial_ptr = decoder.decoded.as_ptr();
        let input = b"0123456789abcdefgh";
        let encoded = encode(input);
        assert_eq!(encoded.len(), 24);
        assert!(decoder.update(&encoded));
        let out = decoder.finish().unwrap();
        assert_eq!(out, input);
        assert_eq!(out.as_ptr(), initial_ptr);

        let mut bad = super::Decoder::with_encoded_capacity(4);
        assert!(!bad.update("!!!!"));
    }
}
