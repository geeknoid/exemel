/// Decode a predefined XML entity name (`lt`, `gt`, `amp`, `apos`, or `quot`).
///
/// Numeric character references and general entities remain the caller's responsibility.
#[must_use]
#[inline]
pub(crate) fn decode_predefined_entity(name: impl AsRef<str>) -> Option<char> {
    // Comparing each name as one integer replaces a byte-by-byte comparison chain.
    const LT: u16 = u16::from_le_bytes(*b"lt");
    const GT: u16 = u16::from_le_bytes(*b"gt");
    const APOS: u32 = u32::from_le_bytes(*b"apos");
    const QUOT: u32 = u32::from_le_bytes(*b"quot");
    match *name.as_ref().as_bytes() {
        [a, b] => match u16::from_le_bytes([a, b]) {
            LT => Some('<'),
            GT => Some('>'),
            _ => None,
        },
        [b'a', b'm', b'p'] => Some('&'),
        [a, b, c, d] => match u32::from_le_bytes([a, b, c, d]) {
            APOS => Some('\''),
            QUOT => Some('"'),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::decode_predefined_entity;
    use alloc::string::String;

    #[test]
    fn predefined_entities() {
        for (name, value) in [
            ("lt", '<'),
            ("gt", '>'),
            ("amp", '&'),
            ("apos", '\''),
            ("quot", '"'),
        ] {
            assert_eq!(decode_predefined_entity(name), Some(value));
        }
        assert_eq!(decode_predefined_entity("unknown"), None);
        for name in [
            "",
            "l",
            "ltx",
            "am",
            "xt",
            "lx",
            "amp\0",
            "AMP",
            "l\u{03c4}",
            "quotx",
            "quoT",
            "apox",
        ] {
            assert_eq!(decode_predefined_entity(name), None, "{name:?}");
        }
        assert_eq!(decode_predefined_entity(String::from("amp")), Some('&'));
    }
}
