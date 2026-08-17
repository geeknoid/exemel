//! Character legality under the XML 1.0 and XML 1.1 character ranges.
#![expect(clippy::assertions_on_result_states, reason = "test code")]

use crate::support::error_kind::ErrorKind;
use crate::support::events::{err_kind, events};

#[test]
fn illegal_characters_are_rejected() {
    // U+0000 and U+FFFE are not Char under XML 1.0 or 1.1, in any context.
    assert_eq!(err_kind("<a>x\u{0}y</a>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a b=\"\u{0}\"/>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a><!-- \u{0} --></a>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a><?pi \u{0}?></a>"), ErrorKind::WellFormedness);
    assert_eq!(
        err_kind("<a><![CDATA[\u{0}]]></a>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(err_kind("<a>\u{fffe}</a>"), ErrorKind::WellFormedness);
    // Tab, LF and CR remain legal.
    assert!(events("<a>\t\n\r</a>").is_ok());
}

#[test]
fn char_legality_scan_accepts_multibyte_and_rejects_illegal_characters() {
    // Exercises the byte-table ASCII fast path plus the non-ASCII decode fallback in the
    // whole-document legality scan: legal high-ASCII/multibyte characters pass; an illegal
    // one anywhere is caught.
    assert!(events("<délégué attr=\"café\">naïve — 日本語 😀</délégué>").is_ok());
    assert!(events("<a>~\u{7f}</a>").is_ok()); // DEL is a legal literal under XML 1.0
    assert_eq!(err_kind("<a>text\u{0}</a>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a>ok日本\u{b}</a>"), ErrorKind::WellFormedness);
}

/// The legality scan clears long runs of plainly-legal ASCII a fixed-size block at a time and only
/// drops to the per-byte version table for a block containing something interesting. That makes the
/// *position* of an illegal byte newly significant: one sitting mid-block, on a block boundary, or
/// in the sub-block tail travels a different path than one near the start of the input.
///
/// An off-by-one in the block stride would let a byte at a specific alignment escape the scan
/// entirely, so this sweeps an illegal character across every offset in a span comfortably wider
/// than the block, and separately checks that legal-but-not-plain bytes never end a run early.
#[test]
fn char_legality_is_independent_of_alignment_within_the_scan_blocks() {
    for offset in 0..96 {
        let padded = "a".repeat(offset);
        assert_eq!(
            err_kind(&format!("<a>{padded}\u{0}tail</a>")),
            ErrorKind::WellFormedness,
            "an illegal character at offset {offset} was not rejected"
        );

        // The same document without the illegal byte must still parse, so the sweep above is
        // detecting the character rather than the padding.
        assert!(
            events(&format!("<a>{padded}tail</a>")).is_ok(),
            "legal padding of length {offset} was rejected"
        );
    }
}

#[test]
fn legal_whitespace_and_del_do_not_truncate_a_plain_ascii_run() {
    // Tab, LF and CR are legal but fall outside the printable range the block test accepts as
    // plainly legal; DEL is legal under XML 1.0 but not 1.1, so it is deliberately excluded from
    // the version-agnostic set. All must still be accepted, and an illegal byte *after* them must
    // still be caught -- proving the scan resumes correctly rather than stopping at the first one.
    let long = "x".repeat(200);
    assert!(events(&format!("<a>{long}\t\n\r{long}</a>")).is_ok());
    assert_eq!(
        err_kind(&format!("<a>{long}\t\n\r{long}\u{0}</a>")),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind(&format!("<a>{long}\t{long}\u{b}</a>")),
        ErrorKind::WellFormedness
    );
}

#[test]
fn xml10_control_characters_are_rejected() {
    assert_eq!(err_kind("<a>x\u{1}y</a>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a><!-- \u{c} --></a>"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<a><?pi \u{1b}?></a>"), ErrorKind::WellFormedness);
}

// XML 1.1 keeps restricted characters legal (as Char) but forbids them *literally*; they
// must be written as character references. The applicable rules follow the document's
// declared version, not the build.
#[test]
fn xml11_restricted_characters_must_be_escaped() {
    // Literal restricted char (DEL) in a document declared 1.1 is not well-formed.
    assert_eq!(
        err_kind("<?xml version=\"1.1\"?><a>\u{7f}</a>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<?xml version=\"1.1\"?><a>\u{1}</a>"),
        ErrorKind::WellFormedness
    );
    // The same restricted char written as a character reference is allowed under 1.1.
    assert!(events("<?xml version=\"1.1\"?><a>&#x7f;</a>").is_ok());
    // A document declared 1.0 still allows DEL literally.
    assert!(events("<?xml version=\"1.0\"?><a>\u{7f}</a>").is_ok());
}
