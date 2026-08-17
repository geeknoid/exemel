//! Diagnostic-quality regression table: every malformed input must be rejected with the *right*
//! [`ErrorKind`] **and** an accurate source [`Position`] (1-based line and column). Line coverage
//! and `is_err()`-only assertions cannot catch a diagnostic that silently reports the wrong kind or
//! points at the wrong place; this table pins both so error reporting cannot regress unnoticed.
#![expect(clippy::panic, reason = "diagnostic regression harness")]

use crate::support::error_kind::ErrorKind;
use exemel::Position;
use exemel::stream::adapters::StringEventReader;

/// The first error a non-recovering parse of `xml` produces, as `(kind, position)`.
fn first_error(xml: &str) -> (ErrorKind, Position) {
    let mut r = StringEventReader::from_str(xml);
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            return (ErrorKind::from(&e), e.position());
        }
    }
    panic!("expected an error, but the parse succeeded:\n{xml}");
}

/// Each case pins the exact kind and 1-based (line, column) of the first reported error. The inputs
/// deliberately place the fault on a later line so a mistake in line tracking (e.g. counting a
/// normalized CRLF twice, or missing a line inside a comment/CDATA) is caught.
#[test]
fn malformed_inputs_report_the_right_kind_and_position() {
    let cases: &[(&str, ErrorKind, u32, u32)] = &[
        // Mismatched end tag: reported after the offending `</c>` on line 3.
        ("<a>\n  <b>\n  </c>", ErrorKind::MismatchedEndTag, 3, 7),
        // Undeclared namespace prefix, reported at the end of the `<p:x/>` tag on line 2.
        ("<a>\n<p:x/></a>", ErrorKind::UndeclaredPrefix, 2, 7),
        // Duplicate attribute, second occurrence on line 3.
        (
            "<a>\n<b x=\"1\"\n     x=\"2\"/></a>",
            ErrorKind::DuplicateAttribute,
            3,
            11,
        ),
        // A second document element (not a single root) on line 2.
        ("<a/>\n<b/>", ErrorKind::NotSingleRoot, 2, 1),
        // Truncated input: unexpected EOF at the start of the (empty) line 3.
        ("<a>\n  <b>\n", ErrorKind::UnexpectedEof, 3, 1),
        // An invalid element-name start character (`1`) on line 2, column 2.
        ("<a>\n<1bad/></a>", ErrorKind::InvalidName, 2, 2),
    ];
    for &(xml, kind, line, column) in cases {
        let (got_kind, pos) = first_error(xml);
        assert_eq!(got_kind, kind, "wrong kind for {xml:?}");
        assert_eq!(
            (pos.line, pos.column),
            (line, column),
            "wrong position for {xml:?} (kind {got_kind:?}); got {pos:?}"
        );
        assert!(pos.byte_offset > 0, "byte offset should be set for {xml:?}");
    }
}

/// Line endings are normalized (§2.11) for position tracking: `LF`, `CRLF`, and a lone `CR`
/// (classic-Mac) all advance the reported line, and a `CRLF` counts as a single break.
#[test]
fn position_tracking_across_line_ending_styles() {
    for nl in ["\n", "\r\n", "\r"] {
        let xml = format!("<a>{nl}  <b>{nl}  </c>");
        let (kind, pos) = first_error(&xml);
        assert_eq!(kind, ErrorKind::MismatchedEndTag);
        assert_eq!(
            pos.line, 3,
            "line mismatch for newline style {nl:?}: {pos:?}"
        );
    }
}

/// An error inside a parameter entity's replacement text is reported at the line and column of
/// the reference, however many references came before it on earlier lines.
#[test]
fn errors_in_parameter_entities_report_the_reference_after_earlier_references() {
    let xml =
        "<!DOCTYPE r [<!ENTITY % e ''><!ENTITY % bad '<!ELEMENT'>\n%e;\r\n  %e;%e;\n %bad;]><r/>";
    let (kind, pos) = first_error(xml);
    assert_eq!(kind, ErrorKind::MalformedDoctype);
    assert_eq!((pos.line, pos.column), (4, 16), "got {pos:?}");
    let spaced = xml.replace("%e;", "   ");
    assert_eq!(first_error(&spaced), (kind, pos));
}
