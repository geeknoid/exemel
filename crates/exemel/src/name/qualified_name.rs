use crate::chars;

/// Split a qualified name at the first colon without validation.
///
/// For untrusted input use the validated splitter instead.
#[must_use]
pub(crate) fn split_qname(name: &str) -> (Option<&str>, &str) {
    match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    }
}

/// Return the substring after the first colon, or the whole unprefixed name.
///
/// The split does not validate the qualified name.
#[cfg(any(feature = "xpath", feature = "xsd", test))]
#[must_use]
pub(crate) fn local_name(name: &str) -> &str {
    split_qname(name).1
}

/// Split a previously validated XML `Name` into a namespace `QName`.
///
/// Returns `None` for multiple colons, empty parts, or a local part that does not start with
/// `NameStartChar` (Namespaces in XML §3).
///
/// Unlike the unvalidated splitter, this rejects malformed qualified names.
#[must_use]
pub(crate) fn split_qname_validated(name: &str) -> Option<(Option<&str>, &str)> {
    let Some(idx) = sole_colon(name.as_bytes()).ok()? else {
        return Some((None, name));
    };
    let prefix = &name[..idx];
    let local = &name[idx + 1..];
    if prefix.is_empty() || !chars::is_name_start(local.chars().next()?) {
        return None;
    }
    Some((Some(prefix), local))
}

/// `bytes` holds more than one colon.
struct SeveralColons;

/// The index of the only colon in `bytes`, or `None` without a colon.
///
/// The scan classifies eight bytes per step, because most names are a few words long.
fn sole_colon(bytes: &[u8]) -> Result<Option<usize>, SeveralColons> {
    const LOW7: u64 = u64::MAX / 0xFF * 0x7F;
    const COLONS: u64 = u64::MAX / 0xFF * b':' as u64;
    // 0x80 in exactly the lanes of `word` that hold a colon: no carry crosses a lane.
    let colon_lanes = |word: u64| {
        let x = word ^ COLONS;
        !(((x & LOW7) + LOW7) | x | LOW7)
    };
    let mut found = None;
    let mut record = |lanes: u64, base: usize| {
        if lanes == 0 {
            return true;
        }
        if found.is_some()
            || lanes
                & (lanes -
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Colon flags occupy only bit seven of each byte. Subtracting one or two differs only in the low seven masked-out bits, so the multiple-colon result is identical.")]
            1) != 0
        {
            return false;
        }
        found = Some(
            base + (lanes.trailing_zeros() /
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "A sole flag is at bit 7+8*k for k in 0..8; dividing these positions by eight or nine gives the same byte index.")]
            8) as usize,
        );
        true
    };
    let (chunks, tail) = bytes.as_chunks::<8>();
    for (index, chunk) in chunks.iter().enumerate() {
        if !record(colon_lanes(u64::from_le_bytes(*chunk)), index * 8) {
            return Err(SeveralColons);
        }
    }
    let base = chunks.len() * 8;
    let tail_lanes = match bytes.last_chunk::<8>() {
        _ if tail.is_empty() => 0,
        // Reload the final eight bytes and drop the lanes the chunks already covered.
        Some(last) => {
            colon_lanes(u64::from_le_bytes(*last))
                >> ((8 - tail.len()) *
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The extra shift is one through seven bits, so every retained colon flag stays in its original byte and no flag is lost.")]
            8)
        }
        None => {
            let mut word = [
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Padding with zero or one cannot introduce a colon lane; the retained input bytes are copied over the padding.")]
                0; 8
            ];
            word[..tail.len()].copy_from_slice(tail);
            colon_lanes(u64::from_le_bytes(word))
        }
    };
    if record(tail_lanes, base) {
        Ok(found)
    } else {
        Err(SeveralColons)
    }
}

#[cfg(test)]
mod tests {
    use super::{local_name, split_qname, split_qname_validated};
    use alloc::vec;

    #[test]
    fn colon_scan_handles_zero_and_ff_overlap_bytes_without_tail_carry() {
        for length in 1..=24 {
            for background in [0, 0xFF, b'a'] {
                let mut bytes = vec![background; length];
                assert_eq!(super::sole_colon(&bytes).ok(), Some(None));
                for first in 0..length {
                    bytes[first] = b':';
                    assert_eq!(super::sole_colon(&bytes).ok(), Some(Some(first)));
                    for second in first + 1..length {
                        bytes[second] = b':';
                        let _error = super::sole_colon(&bytes).expect_err("multiple colons");
                        bytes[second] = background;
                    }
                    bytes[first] = background;
                }
            }
        }
    }

    #[test]
    fn name_helpers_split_and_validate_qnames() {
        assert_eq!(split_qname("p:local"), (Some("p"), "local"));
        assert_eq!(split_qname("local"), (None, "local"));
        assert_eq!(split_qname("p::item"), (Some("p"), ":item"));
        assert_eq!(local_name("p:local"), "local");
        assert_eq!(local_name("local"), "local");

        assert_eq!(split_qname_validated("p:local"), Some((Some("p"), "local")));
        assert_eq!(split_qname_validated("local"), Some((None, "local")));
        for invalid in [":local", "p:", "p:l:extra", "p:0local", "p::item"] {
            assert_eq!(split_qname_validated(invalid), None);
        }
    }

    #[test]
    fn validated_split_finds_colons_in_every_lane() {
        for len in 1..=24 {
            let plain = "a".repeat(len);
            assert_eq!(split_qname_validated(&plain), Some((None, plain.as_str())));
            for colon in 1..len - 1 {
                let mut name = plain.clone();
                name.replace_range(colon..=colon, ":");
                assert_eq!(
                    split_qname_validated(&name),
                    Some((Some(&plain[..colon]), &plain[colon + 1..])),
                    "{name}"
                );
                for second in colon + 1..len {
                    let mut twice = name.clone();
                    twice.replace_range(second..=second, ":");
                    assert_eq!(split_qname_validated(&twice), None, "{twice}");
                }
            }
        }
        assert_eq!(
            split_qname_validated("p:\u{E9}t\u{E9}"),
            Some((Some("p"), "\u{E9}t\u{E9}"))
        );
        assert_eq!(split_qname_validated("\u{E9}:\u{300}"), None);
    }
}
