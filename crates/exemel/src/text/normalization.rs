use alloc::string::String;

/// Trim surrounding whitespace and replace each internal run with one space (`#x20`).
///
/// `is_ws` selects the whitespace dialect, such as space-only attribute normalization or the XSD
/// `collapse` facet over all XML whitespace. Every dialect is ASCII, so the scan works on bytes
/// and copies each word as one slice; a non-ASCII byte is never whitespace.
#[must_use]
pub(crate) fn collapse(s: impl AsRef<str>, is_ws: impl Fn(u8) -> bool) -> String {
    let s = s.as_ref();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut index = 0;
    loop {
        while
        // #[gamma::skip(relational.lt_to_gt, cond.negate, tag = "timeout", reason = "The whitespace scan must stop at the input boundary and consume leading whitespace.")]
        index < bytes.len() && is_ws(bytes[index]) {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The whitespace cursor must advance.")]
            index += 1;
        }
        if
        // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "At end of input the outer loop must return rather than append spaces indefinitely.")]
        index == bytes.len() {
            return out;
        }
        let start = index;
        while
        // #[gamma::skip(relational.lt_to_gt, cond.negate, unary.remove_not, tag = "timeout", reason = "The word scan must consume non-whitespace characters and stop at the input boundary.")]
        index < bytes.len() && !is_ws(bytes[index]) {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The word cursor must advance.")]
            index += 1;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s[start..index]);
    }
}

/// [`collapse`] over `#x20` only.
#[must_use]
pub(crate) fn collapse_ascii_spaces(s: impl AsRef<str>) -> String {
    collapse(s, |b| b == b' ')
}

/// [`collapse`] over XML whitespace (`#x20`, `#x9`, `#xA`, and `#xD`).
#[cfg(any(
    feature = "xpath",
    feature = "xslt",
    feature = "xsd",
    feature = "internal-bench",
    test
))]
#[must_use]
pub(crate) fn collapse_xml_whitespace(s: impl AsRef<str>) -> String {
    collapse(s, |b| crate::chars::is_whitespace(char::from(b)))
}

#[cfg(test)]
mod tests {
    use super::{collapse, collapse_ascii_spaces, collapse_xml_whitespace};
    use alloc::boxed::Box;
    use alloc::string::String;

    #[test]
    fn whitespace_dialects() {
        assert_eq!(
            collapse("  a \t b\n c  ", |b: u8| b.is_ascii_whitespace()),
            "a b c"
        );
        assert_eq!(collapse("abc", |b: u8| b.is_ascii_whitespace()), "abc");
        assert_eq!(collapse("   ", |b: u8| b.is_ascii_whitespace()), "");
        assert_eq!(collapse("", |b: u8| b.is_ascii_whitespace()), "");
        assert_eq!(
            collapse_xml_whitespace(" \u{E9}t\u{E9} \u{A0} x "),
            "\u{E9}t\u{E9} \u{A0} x"
        );
        assert_eq!(collapse_ascii_spaces("  a\tb  c  "), "a\tb c");
        assert_eq!(collapse_ascii_spaces(" a\t b  "), "a\t b");
        assert_eq!(collapse_xml_whitespace("  a\tb\nc  "), "a b c");
        assert_eq!(collapse_xml_whitespace(" a\t b  "), "a b");
        assert_eq!(collapse_xml_whitespace(String::from(" a \t b ")), "a b");
        assert_eq!(collapse_ascii_spaces(Box::<str>::from(" a  b ")), "a b");
        assert_eq!(
            collapse(String::from("a  b"), |b: u8| b.is_ascii_whitespace()),
            "a b"
        );
    }
}
