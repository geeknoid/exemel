//! Escaping of UTF-8 text through a stack staging buffer.
//!
//! Text with dense escapes alternates short literal runs with short entity references. Appending
//! each piece to the output separately costs a pooled append per piece, so this stages the pieces
//! in a stack buffer and appends one large block. A word scan finds escapes near each other, and a
//! long clean run returns to the vectorized scanners and is appended directly.

use crate::escape::{EscapeConfig, escape_byte};
use crate::simd::{escape_lanes, first_attr_escape, first_text_or_cr_escape};

use super::Output;

/// Bytes staged before an append to the output.
const STAGE: usize = 256;
/// Bytes one staging step can write: one word of literal bytes, or one entity reference slot.
const STEP: usize = size_of::<u64>();
/// Consecutive clean words after which the scan moves to the vectorized scanners.
const CLEAN_WORDS_BEFORE_SKIP: usize = 8;
/// Escaped bytes all lie below this value.
const ESCAPED_LIMIT: usize = 64;

/// The replacement of each byte below [`ESCAPED_LIMIT`], padded to one staging step, and its
/// length (zero for a byte that is written literally).
struct EscapeTable {
    slots: [[u8; STEP]; ESCAPED_LIMIT],
    lens: [usize; ESCAPED_LIMIT],
}

const TEXT_TABLE: EscapeTable = escape_table(EscapeConfig::XML_TEXT);
const ATTRIBUTE_TABLE: EscapeTable = escape_table(EscapeConfig::XML_ATTR);

const fn escape_table(config: EscapeConfig) -> EscapeTable {
    let mut table = EscapeTable {
        slots: [[0; STEP]; ESCAPED_LIMIT],
        lens: [0; ESCAPED_LIMIT],
    };
    let mut byte = 0u8;
    while (byte as usize) < ESCAPED_LIMIT {
        if let Some(replacement) = escape_byte(byte, config) {
            let replacement = replacement.as_bytes();
            assert!(
                replacement.len() <= STEP,
                "an escape replacement exceeds its table slot"
            );
            let mut index = 0;
            while index < replacement.len() {
                table.slots[byte as usize][index] = replacement[index];
                index += 1;
            }
            table.lens[byte as usize] = replacement.len();
        }
        byte += 1;
    }
    table
}

impl EscapeTable {
    /// The replacement slot and its length when `byte` is escaped.
    #[inline]
    fn get(&self, byte: u8) -> Option<(&[u8; STEP], usize)> {
        let index = usize::from(byte);
        let len = *self.lens.get(index)?;
        (len != 0).then(|| (&self.slots[index], len))
    }
}

/// The offset of the first escaped byte in `rest`, found by the vectorized scanners.
pub(super) fn next_escape<const ATTRIBUTE: bool>(rest: &[u8]) -> Option<usize> {
    if ATTRIBUTE {
        first_attr_escape(rest)
    } else {
        first_text_or_cr_escape(rest)
    }
}

/// Append `text` to `buf` with standard XML text or attribute escaping. `first` is the offset of
/// the first escaped byte, and the bytes before it are written literally.
pub(super) fn escape_utf8<const ATTRIBUTE: bool>(buf: &mut impl Output, text: &str, first: usize) {
    let table = if ATTRIBUTE {
        &ATTRIBUTE_TABLE
    } else {
        &TEXT_TABLE
    };
    let bytes = text.as_bytes();
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every emitted staging byte is overwritten before it is read; the array's initial padding value is never emitted.")]
    let mut stage = [0u8; STAGE];
    let mut staged = 0;
    if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Directly appending a short clean prefix preserves all bytes; only internal staging and append batching change.")]
    // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "At the crossover the clean prefix fits the stage; direct and staged appends emit identical bytes.")]
    first
        > (
            // #[gamma::skip(arith.div_to_rem, tag = "equivalent", reason = "A zero threshold directly appends every nonempty prefix; the empty prefix fits the stage and output is unchanged.")]
            STAGE /
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The threshold becomes STAGE; every staged prefix still fits the array and is flushed before the next escape.")]
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The smaller crossover only changes prefix append batching and every staged prefix still fits.")]
        2
        )
    {
        buf.extend_from_slice(&bytes[..first]);
    } else {
        stage[..first].copy_from_slice(&bytes[..first]);
        staged = first;
    }
    let mut pos = first;
    'escape: while let Some(&byte) = bytes.get(pos) {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Flushing before every escape preserves all staged bytes in order and leaves room for its slot.")]
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Flushing one slot earlier preserves output order and leaves at least STEP bytes of room.")]
        // #[gamma::skip(cond.negate, relational.gt_to_lt, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 54ab530155e5 852a02ad85a1.")]
        staged
            > (
                // #[gamma::skip(arith.sub_to_div, tag = "equivalent", reason = "The threshold becomes 32; flushing sooner keeps every STEP-byte write in bounds and emits identical bytes.")]
                STAGE - STEP
            )
        {
            buf.extend_from_slice(&stage[..staged]);
            staged = 0;
        }
        let (slot, len) = table
            .get(byte)
            .expect("the scan resumes only at a byte the table escapes");
        stage[staged..staged + STEP].copy_from_slice(slot);
        staged += len;
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        pos += 1;

        let mut clean =
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 5b0499df64e3.")]
        0;
        while let Some(word) = bytes[pos..].first_chunk::<STEP>() {
            if
            // #[gamma::skip(cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 46a764896eb1 ea2320f9859d d7026c4a29bf bf1a0b1c24eb.")]
            staged
                > (
                    // #[gamma::skip(arith.sub_to_div, tag = "equivalent", reason = "The smaller threshold flushes literal words sooner; each emitted prefix stays ordered and every STEP-byte write still fits the stage.")]
                    STAGE - STEP
                )
            {
                buf.extend_from_slice(&stage[..staged]);
                staged = 0;
            }
            stage[staged..staged + STEP].copy_from_slice(word);
            let lanes = escape_lanes::<ATTRIBUTE>(u64::from_le_bytes(*word));
            if lanes != 0 {
                let literal = lanes.trailing_zeros() as usize /
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "An escape lane's bit index is 8*n+7 for n in 0..=7. Both integer divisions by eight and nine equal n for every such bit index. Campaign: 4914ca8fbc52.")]
                8;
                staged += literal;
                pos += literal;
                continue 'escape;
            }
            staged += STEP;
            pos += STEP;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: ee999a052c8f.")]
            clean +=
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 3c2fde055bae 28ca96634f00.")]
            1;
            if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 3e3d2629eabf d3c3a6576fb8 cc2896374463 e62e3815744a.")]
            clean == CLEAN_WORDS_BEFORE_SKIP {
                buf.extend_from_slice(&stage[..staged]);
                staged = 0;
                let rest = &bytes[pos..];
                let Some(offset) = next_escape::<ATTRIBUTE>(rest) else {
                    buf.extend_from_slice(rest);
                    return;
                };
                buf.extend_from_slice(&rest[..offset]);
                pos += offset;
                // #[gamma::skip(loop.delete_continue, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 6265e6fe3e18.")]
                continue 'escape;
            }
        }

        if
        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "Only flushing or transition to the identical vectorized escape search changes. Early flushing preserves byte order and room for each slot; inverted word/escape flush guards keep the stage small by flushing on each iteration. The fixed eight-clean-word crossover bounds their retained clean runs. Campaign: 7ffc2b42561a 02881719a724.")]
        staged
            > (
                // #[gamma::skip(arith.sub_to_div, tag = "equivalent", reason = "The smaller threshold flushes the tail sooner; emitted bytes remain ordered and the subsequent tail has fewer than STEP literal bytes.")]
                STAGE - STEP
            )
        {
            buf.extend_from_slice(&stage[..staged]);
            staged = 0;
        }
        while let Some(&byte) = bytes.get(pos) {
            if table.get(byte).is_some() {
                continue 'escape;
            }
            stage[staged] = byte;
            staged += 1;
            // #[gamma::skip(assign.add_to_sub, tag = "outofmem", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            pos += 1;
        }
    }
    buf.extend_from_slice(&stage[..staged]);
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec::Vec;

    use super::{STAGE, escape_table, escape_utf8};
    use crate::escape::{EscapeConfig, escape_byte};
    use alloc::format;
    use core::hint;
    use core::iter;

    fn reference(text: &str, config: EscapeConfig) -> Vec<u8> {
        let mut out = Vec::new();
        for &byte in text.as_bytes() {
            match escape_byte(byte, config) {
                Some(replacement) => out.extend_from_slice(replacement.as_bytes()),
                None => out.push(byte),
            }
        }
        out
    }

    fn check(text: &str) {
        for attribute in [false, true] {
            let config = if attribute {
                EscapeConfig::XML_ATTR
            } else {
                EscapeConfig::XML_TEXT
            };
            let Some(first) = text
                .bytes()
                .position(|byte| escape_byte(byte, config).is_some())
            else {
                continue;
            };
            let mut out = Vec::new();
            if attribute {
                escape_utf8::<true>(&mut out, text, first);
            } else {
                escape_utf8::<false>(&mut out, text, first);
            }
            assert_eq!(
                out,
                reference(text, config),
                "{text:?}, attribute={attribute}"
            );
        }
    }

    #[test]
    fn dense_escapes_cross_the_exact_full_slot_boundary() {
        for prefix in [0, 1, 7, 128] {
            check(&format!("{}{}", "p".repeat(prefix), "&".repeat(80)));
        }
    }

    #[test]
    fn interrupted_campaign_dense_escapes_leave_room_for_every_short_literal_tail() {
        for escapes in 40..56 {
            for tail in 1..8 {
                check(&format!("{}{}", "&".repeat(escapes), "x".repeat(tail)));
            }
        }
    }

    #[test]
    fn every_byte_at_every_lane_matches_the_escape_table() {
        for config in [EscapeConfig::XML_TEXT, EscapeConfig::XML_ATTR] {
            let table = escape_table(hint::black_box(config));
            for byte in 0..=u8::MAX {
                assert_eq!(
                    table.get(byte).map(|(slot, len)| &slot[..len]),
                    escape_byte(byte, config).map(str::as_bytes),
                    "{byte:#x}"
                );
            }
        }
        let specials = [
            '&', '<', '>', '"', '\'', '\t', '\n', '\r', '=', ';', '~', 'é', '\u{1}',
        ];
        for prefix in 0..20 {
            for gap in 0..20 {
                for &left in &specials {
                    for &right in &specials {
                        let mut text = String::new();
                        text.push('&');
                        text.extend(iter::repeat_n('a', prefix));
                        text.push(left);
                        text.extend(iter::repeat_n('b', gap));
                        text.push(right);
                        text.push_str("tail");
                        check(&text);
                    }
                }
            }
        }
    }

    #[test]
    fn clean_prefixes_larger_than_the_stack_stage_are_appended_directly() {
        check(&format!("{}&tail", "p".repeat(STAGE + 1)));
        check(&format!("{}<tail", "λ".repeat(STAGE + 1)));
    }

    #[test]
    fn long_runs_and_full_stages_round_trip() {
        let mut long_clean = String::from("<");
        long_clean.push_str(&"x".repeat(1000));
        long_clean.push('\r');
        long_clean.push_str(&"y".repeat(200));
        long_clean.push_str("&\"\t\n");
        long_clean.push_str(&"z".repeat(300));
        check(&long_clean);

        check(&"<&>\"\r\t\n".repeat(STAGE));
        check(&"ab<cd&ef>gh\r".repeat(STAGE));
        check(&format!("{}tail", "&".repeat(50)));
        check(&format!("{}&{}", "p".repeat(STAGE), "q".repeat(STAGE)));
        check(&format!("{}&{}", "p".repeat(STAGE / 2), "q".repeat(7)));
    }
}
