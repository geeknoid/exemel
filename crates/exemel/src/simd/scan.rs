#[cfg(any(test, feature = "internal-bench"))]
use core::str::from_utf8;
use memchr::memchr;
#[cfg(any(feature = "internal-bench", test))]
use memchr::memchr2;
#[cfg(any(feature = "internal-bench", test))]
use memchr::memchr3;

/// Find the first occurrence of byte `b` in `hay`.
#[must_use]
pub fn find_byte(hay: &[u8], b: u8) -> Option<usize> {
    memchr(b, hay)
}

/// Find the first occurrence of either `b1` or `b2` in `hay`.
#[must_use]
#[cfg(any(feature = "internal-bench", test))]
pub fn find_byte2(hay: &[u8], b1: u8, b2: u8) -> Option<usize> {
    memchr2(b1, b2, hay)
}

/// Find the first occurrence of any of three bytes in `hay`.
#[must_use]
#[cfg(any(feature = "internal-bench", test))]
pub fn find_byte3(hay: &[u8], b1: u8, b2: u8, b3: u8) -> Option<usize> {
    memchr3(b1, b2, b3, hay)
}

/// The first index in `text` that requires XML text-escaping (`&`, `<`, `>`), or
/// `None` if the whole slice can be copied verbatim.
#[must_use]
#[cfg(any(feature = "internal-bench", test))]
pub fn first_text_escape(text: &[u8]) -> Option<usize> {
    find_byte3(text, b'&', b'<', b'>')
}

/// The first index in `text` that requires XML *attribute*-value escaping, or `None` if the whole
/// slice is safe.
///
/// The escape set is `&`, `<`, `>`, `"`, and the whitespace characters tab, LF and CR.
///
/// Independent reductions classify 64-byte blocks with SIMD, followed by 16-byte blocks and
/// machine-word tails.
#[must_use]
pub fn first_attr_escape(text: &[u8]) -> Option<usize> {
    first_escape::<true>(text)
}

pub(crate) fn first_text_or_cr_escape(text: &[u8]) -> Option<usize> {
    first_escape::<false>(text)
}

fn first_escape<const ATTRIBUTE: bool>(text: &[u8]) -> Option<usize> {
    let (blocks, remainder) = text.as_chunks::<64>();
    let mut base = 0;
    for block in blocks {
        if block_has_escape::<ATTRIBUTE, 64>(block) {
            return block
                .iter()
                .position(|&byte| is_escape::<ATTRIBUTE>(byte))
                .map(|at| base + at);
        }
        base += 64;
    }
    let (blocks, remainder) = remainder.as_chunks::<16>();
    for block in blocks {
        if block_has_escape::<ATTRIBUTE, 16>(block) {
            return block
                .iter()
                .position(|&byte| is_escape::<ATTRIBUTE>(byte))
                .map(|at| base + at);
        }
        base += 16;
    }
    let (words, remainder) = remainder.as_chunks::<8>();
    for word in words {
        let flags = escape_lanes::<ATTRIBUTE>(u64::from_le_bytes(*word));
        if flags != 0 {
            return Some(
                base + flags.trailing_zeros() as usize
                    /
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "escape_lanes sets only byte high bits (8*k + 7 for k in 0..8), and (8*k + 7) / 9 == k == (8*k + 7) / 8 for every lane.")]
                    8,
            );
        }
        base += 8;
    }
    remainder
        .iter()
        .position(|&byte| is_escape::<ATTRIBUTE>(byte))
        .map(|p| base + p)
}

const fn is_escape<const ATTRIBUTE: bool>(byte: u8) -> bool {
    if ATTRIBUTE {
        matches!(byte, b'&' | b'<' | b'>' | b'"' | b'\t' | b'\n' | b'\r')
    } else {
        matches!(byte, b'&' | b'<' | b'>' | b'\r')
    }
}

#[expect(
    clippy::needless_bitwise_bool,
    reason = "non-short-circuit reductions enable SIMD classification"
)]
fn block_has_escape<const ATTRIBUTE: bool, const N: usize>(block: &[u8; N]) -> bool {
    // Separate reductions prevent LLVM from vectorizing the targets of one byte instead of
    // classifying adjacent bytes together.
    let angle = block
        .iter()
        .fold(false, |found, &byte| found | ((byte & !0x02) == b'<'));
    if ATTRIBUTE {
        let quote = block
            .iter()
            .fold(false, |found, &byte| found | ((byte & !0x04) == b'"'));
        let tab = block
            .iter()
            .fold(false, |found, &byte| found | ((byte & !0x04) == b'\t'));
        let lf = block
            .iter()
            .fold(false, |found, &byte| found | (byte == b'\n'));
        angle | quote | tab | lf
    } else {
        let amp = block
            .iter()
            .fold(false, |found, &byte| found | (byte == b'&'));
        let cr = block
            .iter()
            .fold(false, |found, &byte| found | (byte == b'\r'));
        angle | amp | cr
    }
}

/// The high bit of each little-endian byte lane that holds an escaped byte.
pub(crate) const fn escape_lanes<const ATTRIBUTE: bool>(word: u64) -> u64 {
    const LOW: u64 = u64::MAX / 0xFF;
    const HIGH: u64 = LOW << 7;
    const fn splat(byte: u8) -> u64 {
        LOW * byte as u64
    }
    const fn zero_lanes(word: u64) -> u64 {
        !(((word & !HIGH) + !HIGH) | word) & HIGH
    }
    let angle = zero_lanes((word ^ splat(b'<')) & !splat(0x02));
    if ATTRIBUTE {
        let quote = zero_lanes((word ^ splat(b'"')) & !splat(0x04));
        let tab = zero_lanes((word ^ splat(b'\t')) & !splat(0x04));
        angle | quote | tab | zero_lanes(word ^ splat(b'\n'))
    } else {
        angle | zero_lanes(word ^ splat(b'&')) | zero_lanes(word ^ splat(b'\r'))
    }
}

/// Validate that `bytes` is well-formed UTF-8.
#[must_use]
#[cfg(any(test, feature = "internal-bench"))]
pub fn validate_utf8(bytes: &[u8]) -> bool {
    from_utf8(bytes).is_ok()
}

/// The length of the leading run of ASCII `NameChar` bytes in `name`.
///
/// Stops at the first byte that is not an ASCII name character (including any byte `>= 0x80`,
/// which needs Unicode-aware classification by the caller). This is the branch-light fast
/// path for name scanning.
///
/// The reader hands the remainder to its Unicode-aware name scanner.
#[must_use]
#[cfg(any(test, feature = "internal-bench"))]
pub fn classify_name_run(name: &[u8]) -> usize {
    name.iter().take_while(|&&b| is_ascii_name_char(b)).count()
}

/// Whether `b` is an ASCII `NameChar` (`[A-Za-z0-9_:.-]`).
#[must_use]
#[cfg(any(test, feature = "internal-bench"))]
const fn is_ascii_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.')
}

#[cfg(test)]
mod escape_scanner_tests {
    use super::{escape_lanes, first_attr_escape, first_text_or_cr_escape};
    use alloc::vec;

    #[test]
    fn scanners_match_scalar_for_every_byte_and_block_boundary() {
        for size in [0, 1, 7, 8, 15, 16, 17, 63, 64, 65, 127, 128, 129] {
            let mut input = vec![b'a'; size];
            assert_eq!(first_attr_escape(&input), None);
            assert_eq!(first_text_or_cr_escape(&input), None);
            for byte in 0..=u8::MAX {
                for position in 0..size {
                    input[position] = byte;
                    let attr = matches!(byte, b'&' | b'<' | b'>' | b'"' | b'\t' | b'\n' | b'\r');
                    let text = matches!(byte, b'&' | b'<' | b'>' | b'\r');
                    assert_eq!(first_attr_escape(&input), attr.then_some(position));
                    assert_eq!(first_text_or_cr_escape(&input), text.then_some(position));
                    input[position] = b'a';
                }
            }
        }
    }

    #[test]
    fn lane_masks_are_exact_for_every_byte_in_every_lane() {
        for byte in 0..=u8::MAX {
            for lane in 0..8 {
                let mut bytes = [b'a'; 8];
                bytes[lane] = byte;
                let word = u64::from_le_bytes(bytes);
                let flag = 1u64 << (lane * 8 + 7);
                let attr = matches!(byte, b'&' | b'<' | b'>' | b'"' | b'\t' | b'\n' | b'\r');
                let text = matches!(byte, b'&' | b'<' | b'>' | b'\r');
                assert_eq!(escape_lanes::<true>(word), if attr { flag } else { 0 });
                assert_eq!(escape_lanes::<false>(word), if text { flag } else { 0 });
            }
        }
    }

    #[test]
    fn non_escape_bytes_in_earlier_blocks_do_not_hide_later_escapes() {
        for (block_len, total_len, escape_pos) in [(64, 70, 66), (16, 20, 18)] {
            for non_escape in 0..=u8::MAX {
                if !matches!(
                    non_escape,
                    b'&' | b'<' | b'>' | b'"' | b'\t' | b'\n' | b'\r'
                ) {
                    let mut input = vec![b'a'; total_len];
                    input[block_len - 1] = non_escape;
                    input[escape_pos] = b'<';
                    assert_eq!(first_attr_escape(&input), Some(escape_pos));
                    assert_eq!(first_text_or_cr_escape(&input), Some(escape_pos));
                }
            }
            for attr_only in *b"\"\t\n" {
                let mut input = vec![b'a'; total_len];
                input[block_len - 1] = attr_only;
                input[escape_pos] = b'&';
                assert_eq!(first_text_or_cr_escape(&input), Some(escape_pos));
            }
        }
    }
}
