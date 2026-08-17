//! Escape text and attribute values for XML output.
//!
//! Pick the [`EscapeConfig`] that matches the output context: an attribute must
//! escape quotes and normalize whitespace differently from element text.

mod escape_config;
mod ws_escape;

#[cfg(any(feature = "internal-bench", test))]
pub use escape_config::escape_char;
#[cfg(any(feature = "dsig", test))]
pub use escape_config::write_escaped;
#[doc(inline)]
pub use escape_config::{EscapeConfig, escape_byte};
#[doc(inline)]
pub use ws_escape::WsEscape;

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::string::String;

    use super::*;

    #[test]
    fn escape_config_matrix_and_write_errors() {
        let attr_no_ws = EscapeConfig {
            attr: true,
            escape_gt: false,
            ws: WsEscape::None,
        };
        assert_eq!(escape_byte(b'\t', attr_no_ws), None);
        assert_eq!(escape_byte(b'\n', attr_no_ws), None);
        assert_eq!(escape_byte(b'\r', attr_no_ws), None);
        assert_eq!(escape_byte(b'"', attr_no_ws), Some("&quot;"));
        assert_eq!(escape_byte(b'>', attr_no_ws), None);
        assert_eq!(escape_char('>', attr_no_ws), None);
        assert_eq!(escape_char('\n', EscapeConfig::XML_ATTR), Some("&#10;"));
        assert_eq!(escape_byte(0x80, EscapeConfig::XML_TEXT), None);

        let mut out = String::new();
        write_escaped(&mut out, "\"&<>\t\n\ré", EscapeConfig::XML_ATTR).unwrap();
        assert_eq!(out, "&quot;&amp;&lt;&gt;&#9;&#10;&#13;é");
    }

    fn esc(s: &str, cfg: EscapeConfig) -> String {
        let mut out = String::new();
        write_escaped(&mut out, s, cfg).unwrap();
        out
    }

    #[test]
    fn xml_text_escapes_amp_lt_gt_cr_only() {
        assert_eq!(
            esc("a&b<c>d\"e'f", EscapeConfig::XML_TEXT),
            "a&amp;b&lt;c&gt;d\"e'f"
        );
        assert_eq!(esc("x\ry\tz\n", EscapeConfig::XML_TEXT), "x&#13;y\tz\n");
    }

    #[test]
    fn xml_attr_escapes_quote_and_whitespace_decimal() {
        assert_eq!(
            esc("a\"b\tc\nd\re", EscapeConfig::XML_ATTR),
            "a&quot;b&#9;c&#10;d&#13;e"
        );
        assert_eq!(esc("a>b", EscapeConfig::XML_ATTR), "a&gt;b");
    }

    #[test]
    fn c14n_attr_leaves_gt_and_uses_hex_ws() {
        assert_eq!(esc("a>b", EscapeConfig::C14N_ATTR), "a>b");
        assert_eq!(
            esc("\t\n\r\"", EscapeConfig::C14N_ATTR),
            "&#x9;&#xA;&#xD;&quot;"
        );
    }

    #[test]
    fn c14n_text_escapes_gt_and_cr_hex_only() {
        assert_eq!(esc("a>b\r\t", EscapeConfig::C14N_TEXT), "a&gt;b&#xD;\t");
    }

    #[test]
    fn no_ws_mode_leaves_whitespace_and_optionally_gt() {
        let xslt_text = EscapeConfig {
            attr: false,
            escape_gt: true,
            ws: WsEscape::None,
        };
        let xslt_attr = EscapeConfig {
            attr: true,
            escape_gt: false,
            ws: WsEscape::None,
        };
        assert_eq!(esc("a>b\r\t\n", xslt_text), "a&gt;b\r\t\n");
        assert_eq!(esc("a>b\"c\t", xslt_attr), "a>b&quot;c\t");
    }

    #[test]
    fn non_ascii_is_literal() {
        assert_eq!(escape_char('é', EscapeConfig::XML_ATTR), None);
        // These non-ASCII scalars have low bytes equal to ASCII escape characters. Truncating them
        // before checking ASCII would incorrectly turn them into entities.
        assert_eq!(escape_char('\u{126}', EscapeConfig::XML_ATTR), None);
        assert_eq!(escape_char('\u{13c}', EscapeConfig::XML_ATTR), None);
        assert_eq!(escape_char('&', EscapeConfig::XML_TEXT), Some("&amp;"));
    }
}
