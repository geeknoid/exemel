use crate::{Error, Position, Result};

#[derive(Clone, Copy, Debug)]
pub(super) struct CheckedText<'a> {
    pub(super) text: &'a str,
    pub(super) first_escape: Option<usize>,
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[test]
    fn unicode_validation_preserves_absent_or_exact_first_escape_for_each_version() {
        for xml11 in [false, true] {
            for (text, expected) in [
                ("éplain", None),
                ("safe&tail", Some(4)),
                ("é<&", Some(2)),
                ("\u{a0}\u{a0}<&", Some(4)),
                ("prefix\u{a0}\u{a0}<&", Some(10)),
            ] {
                let checked = CheckedText::for_version::<false>(text, xml11)
                    .expect("campaign fixture must succeed");
                assert_eq!(checked.text, text);
                assert_eq!(checked.first_escape, expected);
                assert_eq!(
                    CheckedText::for_version::<true>(text, xml11)
                        .expect("campaign fixture must succeed")
                        .first_escape,
                    expected
                );
            }
        }
    }
}

const WORD: usize = size_of::<usize>();

impl<'a> CheckedText<'a> {
    /// Check `text` for a document whose declaration may select XML 1.1.
    ///
    /// After a 1.1 declaration, the escape run also starts at the first `RestrictedChar`, NEL, or
    /// LINE SEPARATOR, which the emitter then writes as character references.
    #[inline]
    pub(super) fn for_version<const ATTRIBUTE: bool>(text: &'a str, xml11: bool) -> Result<Self> {
        if xml11 {
            Self::new_xml11::<ATTRIBUTE>(text)
        } else {
            Self::new::<ATTRIBUTE>(text)
        }
    }

    #[cold]
    fn new_xml11<const ATTRIBUTE: bool>(text: &'a str) -> Result<Self> {
        let mut first_escape = None;
        for (index, character) in text.char_indices() {
            if !crate::chars::is_xml_char_11(character) {
                return Err(invalid_character());
            }
            if first_escape.is_none() && needs_escape_xml11::<ATTRIBUTE>(character) {
                first_escape = Some(index);
            }
        }
        Ok(Self { text, first_escape })
    }

    pub(super) fn new<const ATTRIBUTE: bool>(text: &'a str) -> Result<Self> {
        let bytes = text.as_bytes();
        let classes = if ATTRIBUTE {
            &ATTRIBUTE_BYTES
        } else {
            &TEXT_BYTES
        };
        let mut offset = 0;
        let first_escape = loop {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Without the word skip the byte loop validates the same prefix and records the same first escape.")]
            offset =
                // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "Resetting the word-scan cursor to zero repeats the already scanned prefix indefinitely.")]
                // #[gamma::skip(call_result.default, tag = "timeout", reason = "Discarding the word-scan result resets the cursor to zero and prevents forward progress.")]
                skip_clean_words(bytes, offset, word_needs_check::<ATTRIBUTE>);
            let Some(&byte) = bytes.get(offset) else {
                return Ok(Self {
                    text,
                    first_escape: None,
                });
            };
            let class = classes[usize::from(byte)];
            // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Falling through to check_unicode validates the same ASCII bytes against is_xml_char_10 and memchr/memchr3 escape scanning with identical results.")]
            match class {
                0 => {
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                    offset +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero increment leaves the scanner on the same clean byte indefinitely.")]
                    1;
                }
                1 => break offset,
                2 => return Err(invalid_character()),
                _ => return Self::check_unicode::<ATTRIBUTE>(text, &offset, None),
            }
        };
        // Once the first escape is known, later bytes need only the character checks.
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Rechecking the already-known escape is harmless; first_escape is preserved and the validation loop advances.")]
        offset +=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Rechecking the first escape preserves its offset and the later validation loop still advances.")]
            1;
        loop {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Removing the word skip only validates the same remaining ASCII bytes individually.")]
            offset =
                // #[gamma::skip(call.replace_with_default, tag = "timeout", reason = "Resetting the validation cursor to zero repeatedly revisits the prefix after the first escape.")]
                // #[gamma::skip(call_result.default, tag = "timeout", reason = "Discarding the validation scan offset resets progress to the prefix indefinitely.")]
                skip_clean_words(bytes, offset, word_needs_character_check);
            let Some(&byte) = bytes.get(offset) else {
                return Ok(Self {
                    text,
                    first_escape: Some(first_escape),
                });
            };
            let class = classes[usize::from(byte)];
            // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "Falling through to check_unicode validates the remaining ASCII bytes against is_xml_char_10 while preserving first_escape identically.")]
            match class {
                0 | 1 => {
                    // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The post-escape validation loop must advance over every accepted byte.")]
                    offset +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero increment prevents the post-escape validation loop from advancing.")]
                    1;
                }
                2 => return Err(invalid_character()),
                _ => {
                    return Self::check_unicode::<ATTRIBUTE>(text, &offset, Some(first_escape));
                }
            }
        }
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Keep the equivalent zero-offset mutation separate from the observable first-escape parameter shadow"
    )]
    fn check_unicode<const ATTRIBUTE: bool>(
        text: &'a str,
        offset: &usize,
        mut first_escape: Option<usize>,
    ) -> Result<Self> {
        let offset = *offset;
        let bytes = text.as_bytes();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The vectorized suffix validator and scalar fallback implement the same XML 1.0 character and first-escape rules.")]
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Checking another leading UTF-8 byte only chooses between equivalent scalar and vectorized suffix validation.")]
        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Reversing this fallback heuristic changes only which equivalent suffix validator runs.")]
        matches!(bytes[offset], 0xC2 | 0xEF) {
            let width = text[offset..]
                .chars()
                .next()
                .expect("non-ASCII offset starts a character")
                .len_utf8();
            let next =
            // #[gamma::skip(call.replace_with_default, call_result.default, tag = "equivalent", reason = "The next offset only chooses scalar versus vectorized suffix validation; both validate the same suffix and preserve the supplied first escape. Campaign: 27210abced02 694281170e6f.")]
            next_character_offset(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:9d3fcd301020 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            offset, width);
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The vectorized validator checks the same suffix characters and computes the same first escape as the scalar fallback.")]
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The scalar validator checks the same suffix characters and computes the same first escape as the vectorized path.")]
            // #[gamma::skip(cond.negate, tag = "equivalent", reason = "This density heuristic only selects between equivalent suffix validation algorithms.")]
            bytes
                .get(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:7d137cf6e225 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:5f673998e423 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
                    next,
                )
                .is_some_and(|byte| matches!(byte, 0xC2 | 0xEF))
            {
                return Self::check_scalar::<ATTRIBUTE>(text, &text[offset..], first_escape);
            }
        }
        let mut checked = offset;
        while let Some(&byte) = bytes.get(checked) {
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:5fe2f65dc835 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:7f358b2b5ee5 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            // #[gamma::skip(cond.negate, tag = "equivalent", reason = "Dec10:302045042e14 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            // #[gamma::skip(unary.remove_not, tag = "equivalent", reason = "Dec10:f8d7dcbd2807 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            !matches!(byte, 0..=8 | 11 | 12 | 14..=31 | 0x7F | 0xC2 | 0xEF) {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:163bd2629e1f Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
                checked += crate::chars::version_agnostic_plain_literal_run(&bytes[checked..]);
                if checked == bytes.len() {
                    // #[gamma::skip(loop.break_to_continue, tag = "equivalent", reason = "Dec10:71eeaee9946e Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
                    break;
                }
            }
            let character = text[checked..]
                .chars()
                .next()
                .expect("literal classifier stops at a character boundary");
            if !crate::chars::is_xml_char_10(character) {
                return Err(invalid_character());
            }
            // #[gamma::skip(stmt.delete_assign, assign.add_to_mul, tag = "timeout", reason = "The recorded mutations stop Unicode validation from advancing past the current character.")]
            checked += character.len_utf8();
        }
        if first_escape.is_none() {
            let tail = &bytes[offset..];
            let candidates =
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec10:d8345e83457d Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            [
                memchr::memchr3(b'&', b'<', b'>', tail),
                memchr::memchr(b'\r', tail),
                if ATTRIBUTE {
                    memchr::memchr3(b'"', b'\t', b'\n', tail)
                } else {
                    None
                },
            ];
            first_escape = candidates.into_iter().flatten().min().map(|at| offset + at);
        }
        Ok(Self { text, first_escape })
    }

    #[cold]
    fn check_scalar<const ATTRIBUTE: bool>(
        text: &'a str,
        suffix: &'a str,
        mut first_escape: Option<usize>,
    ) -> Result<Self> {
        let offset = text.len() - suffix.len();
        for (index, character) in suffix.char_indices() {
            if !crate::chars::is_xml_char_10(character) {
                return Err(invalid_character());
            }
            if first_escape.is_none() && needs_escape::<ATTRIBUTE>(character) {
                first_escape = Some(offset + index);
            }
        }
        Ok(Self { text, first_escape })
    }
}

#[inline]
fn next_character_offset(offset: usize, utf8_width: usize) -> usize {
    offset + utf8_width
}

/// The offset of the first word from `offset` that `needs_check` flags, or the length of `bytes`
/// when no remaining byte needs a check.
#[inline]
// #[gamma::skip(fn_value.one, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
// #[gamma::skip(fn_value.zero, parameter.default_shadow, return_value.default, tag = "timeout", reason = "The recorded mutations reset the word-scan cursor and repeatedly revisit an already validated prefix.")]
fn skip_clean_words(bytes: &[u8], mut offset: usize, needs_check: impl Fn(usize) -> bool) -> usize {
    let (words, _) = bytes[offset..].as_chunks::<WORD>();
    for word in words {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:3da8b29424d1 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
        needs_check(usize::from_ne_bytes(*word)) {
            return offset;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:12553a3ddf53 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
        offset += WORD;
    }
    // The final word overlaps bytes that already passed, so a clean final word clears the tail.
    if
    // #[gamma::skip(relational.lt_to_gt, tag = "equivalent", reason = "Dec10:6bd845eceb4b Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
    // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Dec10:b31c64c01676 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
    offset < bytes.len()
        && let Some(word) = bytes.last_chunk::<WORD>()
        && !needs_check(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:6f859c1ae4a8 Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:76000f63fe8f Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
            usize::from_ne_bytes(*word),
        )
    {
        return
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:c800cf89a5cf Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
        // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Dec10:648a0e787c0c Scalar/vectorized validation and changed crossover predicates validate the same characters and retain the same first escape. A zero word advance only returns an earlier cursor for scalar rechecking. The final overlapping word starts with an already-checked clean ASCII byte, so word +/-1 cannot carry/borrow into the unchecked tail or overflow; it can only request extra checking. A clean-tail len-1 rechecks its last ASCII byte and len+1 is immediately recognized by get(None). Heuristic next offsets change no actual validation offset, and candidate reversal preserves min().")]
        bytes.len();
    }
    offset
}

const TEXT_BYTES: [u8; 256] = classify_bytes::<false>();
const ATTRIBUTE_BYTES: [u8; 256] = classify_bytes::<true>();

const fn classify_bytes<const ATTRIBUTE: bool>() -> [u8; 256] {
    let mut classes = [0; 256];
    let mut byte = 0;
    while byte < classes.len() {
        classes[byte] = if byte >= 0x80 {
            3
        } else if byte < 0x20 && !matches!(byte, 9 | 10 | 13) {
            2
        } else if matches!(byte, 38 | 60 | 62 | 13) || (ATTRIBUTE && matches!(byte, 34 | 9 | 10)) {
            1
        } else {
            0
        };
        byte += 1;
    }
    classes
}

const fn needs_escape<const ATTRIBUTE: bool>(character: char) -> bool {
    matches!(character, '&' | '<' | '>' | '\r')
        || (ATTRIBUTE && matches!(character, '"' | '\t' | '\n'))
}

/// Whether XML 1.1 output must write `character` as a reference or an entity.
///
/// A `RestrictedChar` cannot appear literally, and NEL and LINE SEPARATOR would read back as line
/// feeds.
pub(super) const fn needs_escape_xml11<const ATTRIBUTE: bool>(character: char) -> bool {
    needs_escape::<ATTRIBUTE>(character) || needs_reference(character, true)
}

/// Whether `character` survives a read back only when written as a character reference.
///
/// A reader turns a literal CR into a line feed, and under XML 1.1 also NEL and LINE SEPARATOR.
/// XML 1.1 also forbids a literal `RestrictedChar`. Markup that cannot hold a reference (a CDATA
/// section, comment, or processing instruction) cannot hold these characters.
pub(super) const fn needs_reference(character: char, xml11: bool) -> bool {
    character == '\r'
        || (xml11
            && (crate::chars::is_restricted_char(character)
                || matches!(character, '\u{85}' | '\u{2028}')))
}

const LOW: usize = usize::MAX / 0xFF;
const HIGH: usize = LOW << 7;

/// The high bit of each byte lane of `word` that is not ASCII or holds a control character.
const fn non_ascii_or_control(word: usize) -> usize {
    (word | !((word & !HIGH).wrapping_add(LOW * 0x60))) & HIGH
}

const fn word_needs_check<const ATTRIBUTE: bool>(word: usize) -> bool {
    const fn has_byte(word: usize, byte: u8) -> usize {
        let value = word ^ (LOW * byte as usize);
        value.wrapping_sub(LOW) & !value & HIGH
    }
    let escapes = has_byte(word, b'&') | has_byte(word, b'<') | has_byte(word, b'>');
    non_ascii_or_control(word) | escapes | if ATTRIBUTE { has_byte(word, b'"') } else { 0 } != 0
}

const fn word_needs_character_check(word: usize) -> bool {
    non_ascii_or_control(word) != 0
}

fn invalid_character() -> Error {
    Error::well_formedness(Position::START).with_context("text contains a character illegal in XML")
}

#[cfg(test)]
mod tests {
    use super::{CheckedText, classify_bytes, next_character_offset};
    use crate::escape::{EscapeConfig, escape_byte, escape_char};
    use crate::writer::validate::validate_chars;
    use alloc::format;
    use core::hint;

    #[test]
    fn next_character_offset_handles_a_valid_large_string_index() {
        let offset = hint::black_box(usize::MAX / 3 + 1);
        let width = '\u{fe00}'.len_utf8();
        let total_length = offset.checked_add(width).expect("valid string length");
        // A space prefix followed by U+FE00 has this length without needing to allocate it.
        isize::try_from(total_length).expect("conceptual string fits the allocation bound");
        assert_eq!(next_character_offset(offset, width), total_length);
    }

    #[test]
    fn multibyte_blocks_preserve_escape_offsets_and_reject_invalid_tails() {
        for length in [15, 16, 63, 64, 65, 127, 128, 129] {
            for prefix in ["é🙂汉", "é&🙂", "Ａ，", "\u{80}\u{85}"] {
                for tail in ["", "&<>\"\r\t\n", "\u{fffe}", "\u{ffff}", "\0"] {
                    let text = format!("{prefix}{}{tail}", "a".repeat(length));
                    for attribute in [false, true] {
                        let actual = if attribute {
                            CheckedText::new::<true>(&text)
                        } else {
                            CheckedText::new::<false>(&text)
                        };
                        assert_eq!(
                            actual.as_ref().map(|_| ()),
                            validate_chars(&text).as_ref().copied()
                        );
                        if let Ok(checked) = actual {
                            let configuration = if attribute {
                                EscapeConfig::XML_ATTR
                            } else {
                                EscapeConfig::XML_TEXT
                            };
                            let expected = text.char_indices().find_map(|(index, character)| {
                                escape_char(character, configuration).map(|_| index)
                            });
                            assert_eq!(checked.first_escape, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fused_scan_matches_character_and_escape_rules_at_word_boundaries() {
        for (classes, configuration) in [
            (
                hint::black_box(classify_bytes::<false> as fn() -> [u8; 256])(),
                EscapeConfig::XML_TEXT,
            ),
            (
                hint::black_box(classify_bytes::<true> as fn() -> [u8; 256])(),
                EscapeConfig::XML_ATTR,
            ),
        ] {
            for byte in 0..=u8::MAX {
                let expected = if !byte.is_ascii() {
                    3
                } else if !crate::chars::is_xml_char_10(char::from(byte)) {
                    2
                } else {
                    u8::from(escape_byte(byte, configuration).is_some())
                };
                assert_eq!(classes[usize::from(byte)], expected, "{byte:#x}");
            }
        }
        for offset in 0..32 {
            for character in (0..=127).filter_map(char::from_u32).chain([
                '\u{80}',
                'é',
                '\u{d7ff}',
                '\u{e000}',
                '\u{fffd}',
                '\u{fffe}',
                '\u{ffff}',
                '\u{10000}',
                '\u{10ffff}',
            ]) {
                let text = format!("{}{character}{}", "a".repeat(offset), "z".repeat(32));
                let expected = validate_chars(&text);
                for attribute in [false, true] {
                    let actual = if attribute {
                        CheckedText::new::<true>(&text)
                    } else {
                        CheckedText::new::<false>(&text)
                    };
                    assert_eq!(
                        actual.as_ref().map(|_| ()),
                        expected.as_ref().copied(),
                        "{character:?}, offset={offset}"
                    );
                    if let Ok(checked) = actual {
                        let configuration = if attribute {
                            EscapeConfig::XML_ATTR
                        } else {
                            EscapeConfig::XML_TEXT
                        };
                        let first = text
                            .char_indices()
                            .find_map(|(index, ch)| escape_char(ch, configuration).map(|_| index));
                        assert_eq!(
                            checked.first_escape, first,
                            "{character:?}, offset={offset}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn escapes_and_unicode_never_hide_a_later_invalid_character() {
        for prefix in ["<&>\r", "é&", "abcdefgh&", "abcdefghijklmnop"] {
            let text = format!("{prefix}{}\u{ffff}", "x".repeat(100));
            assert_eq!(
                CheckedText::new::<false>(&text)
                    .expect_err("invalid trailing scalar")
                    .category(),
                crate::ErrorCategory::InvalidInput,
            );
            assert_eq!(
                CheckedText::new::<true>(&text)
                    .expect_err("invalid trailing scalar")
                    .category(),
                crate::ErrorCategory::InvalidInput,
            );
        }
    }
}
