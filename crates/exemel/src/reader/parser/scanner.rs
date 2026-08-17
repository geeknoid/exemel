//! Stateless byte scanners used by parser phases.

/// Locate the closing quote of a value that needs no reference expansion or normalization.
///
/// The value may hold printable ASCII other than `&` and `<`, and any byte above `0x7F`. In an
/// XML 1.1 document, where `U+0085` and `U+2028` end lines, the caller must decline a non-ASCII
/// value. The document character check has already rejected the characters that are not legal
/// literals.
#[inline(always)]
pub(super) fn simple_attribute_value_len(bytes: &[u8], quote: u8) -> Option<usize> {
    const WORD: usize = size_of::<usize>();
    const LOW: usize = usize::MAX / 0xFF;
    const HIGH: usize = LOW << 7;
    const fn equal(word: usize, byte: u8) -> usize {
        let word = word ^ (LOW * byte as usize);
        word.wrapping_sub(LOW) & !word & HIGH
    }
    let (chunks, tail) = bytes.as_chunks::<WORD>();
    let mut offset = 0;
    for chunk in chunks {
        let word = usize::from_le_bytes(*chunk);
        // Like `equal`, a borrow only marks lanes above a byte that is itself marked.
        let special = (word.wrapping_sub(LOW * 0x20) & !word & HIGH)
            | equal(word, 0x7F)
            | equal(word, b'&')
            | equal(word, b'<')
            | equal(word, quote);
        if special != 0 {
            let index = special.trailing_zeros() as usize /
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "With supported usize widths at most 64 bits, every special mask starts at bit 8*k+7 for lane k in 0..8; dividing by 9 instead of 8 yields the same lane.")]
                8;
            return (chunk[index] == quote).then_some(offset + index);
        }
        offset += WORD;
    }
    let index = tail.iter().position(|&byte| {
        byte == quote || byte < 0x20 || byte == 0x7F || matches!(byte, b'&' | b'<')
    })?;
    (tail[index] == quote).then_some(offset + index)
}

pub(super) fn advance_past_ascii_whitespace(bytes: &[u8], offset: &mut usize) {
    let whitespace_len = bytes[*offset..]
        .iter()
        .take_while(|byte| byte.is_ascii_whitespace())
        .count();
    *offset += whitespace_len;
}

/// The next byte index at or after `from` that
/// [`Parser::decode_impl`](super::Parser::decode_impl)'s loop must act on, or `None` when the rest
/// of `raw` can be copied verbatim.
///
/// Splitting the scan out of the loop is what lets the loop bulk-copy the spans between triggers.
/// The triggers are `&` and `\r` always, tab and newline inside an attribute value (XML
/// attribute-value normalization), and — in an XML 1.1 document — `\u{85}` and `\u{2028}`, which
/// are matched by their UTF-8 lead bytes and then confirmed, since no other character starting with
/// those bytes is a trigger.
pub(super) fn next_decode_trigger(
    raw: &str,
    from: usize,
    in_attribute: bool,
    doc_is_11: bool,
) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut i = from;
    while bytes.get(i).is_some() {
        let off = bytes[i..].iter().position(|&b| {
            b == b'&'
                || b == b'\r'
                || (in_attribute && (b == b'\n' || b == b'\t'))
                || (doc_is_11 && (b == 0xC2 || b == 0xE2))
        })?;
        i += off;
        if bytes[i] == 0xC2 || bytes[i] == 0xE2 {
            let c = raw[i..]
                .chars()
                .next()
                .expect("a UTF-8 lead byte begins a character");
            if c == '\u{85}' || c == '\u{2028}' {
                return Some(i);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The decoder-trigger scanner must advance past a checked Unicode character.")]
            // #[gamma::skip(assign.add_to_sub, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            i += c.len_utf8();
        } else {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::{advance_past_ascii_whitespace, next_decode_trigger, simple_attribute_value_len};
    use crate::chars::{version_agnostic_legal_ascii_run, version_agnostic_plain_literal_run};

    #[test]
    fn replay_word_attribute_scanner_locates_quotes_in_each_nonzero_lane() {
        for lane in 1..size_of::<usize>() {
            let mut bytes = vec![b'a'; size_of::<usize>() * 2];
            bytes[lane] = b'\'';
            assert_eq!(simple_attribute_value_len(&bytes, b'\''), Some(lane));
            bytes[lane] = b'&';
            assert_eq!(simple_attribute_value_len(&bytes, b'\''), None);
        }
    }

    #[test]
    fn legal_ascii_run_stops_at_every_non_shared_ascii_boundary() {
        assert_eq!(version_agnostic_legal_ascii_run(&[b'x'; 32]), 32);

        let mut plain = vec![b'x'; 64];
        assert_eq!(version_agnostic_legal_ascii_run(&plain), plain.len());

        for &non_literal in &[0, 0x1F, 0x7F, 0x80] {
            plain[32] = non_literal;
            assert_eq!(version_agnostic_legal_ascii_run(&plain), 32);
        }

        assert_eq!(version_agnostic_legal_ascii_run(b"\t\r\n "), 4);
    }

    #[test]
    fn plain_literal_run_passes_multibyte_text_and_stops_at_lead_bytes_needing_checks() {
        let text = "αβγ – 日本語 😀 é".repeat(8);
        assert_eq!(
            version_agnostic_plain_literal_run(text.as_bytes()),
            text.len()
        );
        for stop in ["\u{85}", "\u{FEFF}", "\u{7F}", "\u{1}"] {
            for lane in [0, 31, 32, 63, 64, 70] {
                let mut input = "é".repeat(40);
                let at = lane / 2 * 2;
                input.insert_str(at, stop);
                assert_eq!(
                    version_agnostic_plain_literal_run(input.as_bytes()),
                    at,
                    "{stop:?} at {at}"
                );
            }
        }
    }

    #[test]
    fn plain_literal_run_matches_scalar_at_every_byte_and_lane() {
        for len in [3, 10, 40, 64 + 20, 128 + 63] {
            for byte in 0..=u8::MAX {
                for lane in 0..len {
                    let mut input = vec![b'x'; len];
                    input[lane] = byte;
                    let expected = input
                        .iter()
                        .take_while(|&&b| {
                            matches!(b, b'\t' | b'\n' | b'\r' | b' '..=b'~')
                                || (b >= 0x80 && b != 0xC2 && b != 0xEF)
                        })
                        .count();
                    assert_eq!(
                        version_agnostic_plain_literal_run(&input),
                        expected,
                        "byte {byte:#04x}, lane {lane} of {len}"
                    );
                }
            }
        }
    }

    #[test]
    fn plain_literal_run_finds_a_stop_at_every_position_of_every_tail_length() {
        // Every tail length on its own and after one whole block. A tab filler fails the cheap
        // printable test, so the full classification also runs on the bytes beside the stop.
        for len in 0..2 * 64 {
            for filler in *b"x\t" {
                for stop in [0x00, 0x7F, 0xC2, 0xEF] {
                    for lane in 0..=len {
                        let mut input = vec![filler; len];
                        if let Some(byte) = input.get_mut(lane) {
                            *byte = stop;
                        }
                        assert_eq!(
                            version_agnostic_plain_literal_run(&input),
                            lane,
                            "stop {stop:#04x} at {lane} of {len}, filler {filler:#04x}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn legal_ascii_word_scan_matches_scalar_at_every_byte_and_lane() {
        let word = 32;
        for byte in 0..=u8::MAX {
            for lane in 0..word {
                let mut input = vec![b'x'; word * 3];
                input[word + lane] = byte;
                let expected = input
                    .iter()
                    .take_while(|&&b| matches!(b, b'\t' | b'\n' | b'\r' | b' '..=b'~'))
                    .count();
                assert_eq!(
                    version_agnostic_legal_ascii_run(&input),
                    expected,
                    "byte {byte:#04x}, lane {lane}"
                );
            }
        }
    }

    #[test]
    fn simple_attribute_scan_matches_scalar_at_every_byte_and_boundary() {
        for &quote in b"'\"" {
            for byte in 0..=u8::MAX {
                // Values up to three words long put the byte in every word lane and the tail.
                for len in 1..=24 {
                    for lane in 0..len {
                        let mut input = vec![b'x'; len];
                        input[lane] = byte;
                        input.push(quote);
                        input.extend_from_slice(b"><next />");
                        let expected = input
                            .iter()
                            .position(|&byte| {
                                byte == quote
                                    || byte < 0x20
                                    || byte == 0x7F
                                    || matches!(byte, b'&' | b'<')
                            })
                            .filter(|&index| input[index] == quote);
                        assert_eq!(
                            simple_attribute_value_len(&input[..=len], quote),
                            expected,
                            "quote {quote}, byte {byte:#04x}, lane {lane} of {len}"
                        );
                        assert_eq!(
                            simple_attribute_value_len(&input, quote),
                            expected,
                            "quote {quote}, byte {byte:#04x}, lane {lane} of {len}"
                        );
                    }
                }
            }
            for len in 0..32 {
                let mut input = vec![b'x'; len];
                assert_eq!(simple_attribute_value_len(&input, quote), None);
                input.push(quote);
                assert_eq!(simple_attribute_value_len(&input, quote), Some(len));
            }
        }
    }

    #[test]
    fn ascii_whitespace_scan_starts_at_supplied_offset() {
        let mut offset = 2;
        advance_past_ascii_whitespace(b"xx \t\nname", &mut offset);
        assert_eq!(offset, 5);
    }

    #[test]
    fn decode_trigger_honors_contextual_and_xml11_triggers() {
        assert_eq!(next_decode_trigger("plain", 0, false, false), None);
        assert_eq!(next_decode_trigger("ab\rcd", 0, false, false), Some(2));
        assert_eq!(next_decode_trigger("ab\tcd", 0, true, false), Some(2));
        assert_eq!(next_decode_trigger("ab\ncd", 0, true, false), Some(2));
        assert_eq!(next_decode_trigger("ab\u{85}cd", 0, false, true), Some(2));
        assert_eq!(next_decode_trigger("ab\u{2028}cd", 0, false, true), Some(2));
        assert_eq!(next_decode_trigger("ab\u{A0}&", 0, false, true), Some(4));
        assert_eq!(next_decode_trigger("ab\u{2000}&", 0, false, true), Some(5));
    }
}
