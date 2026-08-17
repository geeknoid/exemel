//! The markup state that external-subset expansion tracks to leave some text unprocessed.

use crate::reader::helpers::first_char_len;
use alloc::string::String;

const SECTION_OPEN: &str = "<![";
const SECTION_CLOSE: &str = "]]>";

/// What the external-subset expansion pass copies without processing: the contents of an IGNORE
/// conditional section (XML 1.0 §3.4), and the quoted literals of ATTLIST and NOTATION
/// declarations, where a parameter-entity reference is not recognized (§4.4.1).
///
/// One state is shared by the markup text and the replacement text of every parameter entity it
/// references, because a section, keyword, declaration, or literal may begin in one of them and
/// end in another. Offsets refer to the single output buffer they all append to.
#[derive(Debug, Default)]
pub(super) struct ExternalSubsetScan {
    /// The output offset just past a `<![` whose keyword has not ended yet.
    keyword_start: Option<usize>,
    /// How far the output has been searched for the `[` that ends the keyword.
    keyword_checked: usize,
    /// The nesting depth of the IGNORE section being copied, or zero outside one.
    ignored: usize,
    /// Whether an ATTLIST or NOTATION declaration is open.
    in_literal_decl: bool,
    /// The quote of a literal in that declaration whose closing quote has not been seen yet.
    open_quote: Option<u8>,
}

impl ExternalSubsetScan {
    /// Copy the step of `text` at `i` if it must not be processed, and return the offset after
    /// it. Returns `None` when the caller should process the step as ordinary markup.
    pub(super) fn copy_unprocessed(
        &mut self,
        text: &str,
        i: usize,
        out: &mut String,
    ) -> Option<usize> {
        self.end_keyword(out);
        let rest = &text[i..];
        if self.ignored > 0 {
            let len = self.ignored_step(rest);
            out.push_str(&rest[..len]);
            return Some(
                // #[gamma::skip(arith.add_to_mul, expr.decrement, tag = "timeout", reason = "An ignored-section step must advance past its copied bytes; a stationary offset copies them repeatedly.")]
                i + len,
            );
        }

        if self.in_literal_decl {
            if let Some(quote) = self.open_quote {
                let len = rest.find(char::from(quote)).map_or(rest.len(), |end| {
                    self.open_quote = None;
                    end + 1
                });
                out.push_str(&rest[..len]);
                return Some(i + len);
            }
            match rest.as_bytes().first() {
                Some(&quote @ (b'"' | b'\'')) => {
                    let len = rest[1..].find(char::from(quote)).map_or_else(
                        || {
                            self.open_quote = Some(quote);
                            rest.len()
                        },
                        |end| end + 2,
                    );
                    out.push_str(&rest[..len]);
                    return Some(i + len);
                }
                Some(b'>') => self.in_literal_decl = false,
                _ => {}
            }
        } else if rest.starts_with("<!ATTLIST") || rest.starts_with("<!NOTATION") {
            self.in_literal_decl = true;
        } else if rest.starts_with(SECTION_OPEN) {
            out.push_str(SECTION_OPEN);
            self.keyword_start = Some(out.len());
            self.keyword_checked = out.len();
            return Some(i + SECTION_OPEN.len());
        }
        // #[gamma::skip(option.none_to_some, tag = "timeout", reason = "Unprocessed markup must return None; Some(0) sends the caller back to the same input position.")]
        None
    }

    /// Look for the `[` that ends a pending conditional-section keyword in the output appended
    /// since the last call, and enter the section's contents if the keyword is `IGNORE`.
    fn end_keyword(&mut self, out: &str) {
        let Some(start) = self.keyword_start else {
            return;
        };
        let Some(found) = out.as_bytes()[self.keyword_checked..]
            .iter()
            .position(|&b| b == b'[')
        else {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "No bracket exists in the scanned prefix; rescanning it finds the same first newly appended keyword terminator.")]
            self.keyword_checked = out.len();
            return;
        };
        let bracket = self.keyword_checked + found;
        self.keyword_start = None;
        let keyword = out[start..bracket]
            .trim_matches(|c: char| c.is_ascii_whitespace() || c == '\u{1}' || c == '\u{2}');
        if keyword != "IGNORE" {
            return;
        }
        self.ignored = 1;
        // A parameter entity that supplied the `[` may also have supplied section delimiters.
        let mut rest = &out[
            // #[gamma::skip(arith.add_to_mul, arith.add_to_sub, tag = "equivalent", reason = "Beginning on the keyword's last E or its bracket only rescans ordinary non-marker bytes; nested section delimiters are unchanged.")]
            bracket +
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The keyword's bracket cannot begin either conditional marker, so including it preserves nesting updates.")]
                1..];
        while
        // #[gamma::skip(cond.negate, logical.and_remove_right, logical.and_to_or, tag = "timeout", reason = "The ignored-section scanner must stop at exhausted input, where ignored_step cannot consume bytes.")]
        self.ignored > 0 &&
                // #[gamma::skip(unary.remove_not, tag = "timeout", reason = "An empty suffix cannot make progress in ignored_step.")]
                !rest.is_empty()
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Each ignored-section step must advance the remaining suffix.")]
            rest = &rest[self.ignored_step(rest)..];
        }
    }

    /// The length of the step at the start of `rest` inside an ignored section. Only the section
    /// delimiters count there, wherever they appear, so this also tracks the nesting depth.
    // #[gamma::skip(fn_value.zero, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    fn ignored_step(&mut self, rest: &str) -> usize {
        // #[gamma::skip(expr.decrement, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        if rest.starts_with(SECTION_OPEN) {
            self.ignored += 1;
            SECTION_OPEN.len()
        } else if rest.starts_with(SECTION_CLOSE) {
            self.ignored -= 1;
            SECTION_CLOSE.len()
        } else {
            first_char_len(rest)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn campaign_keyword_replacement_consumes_nested_ignore_and_stops_at_its_close() {
        let mut scan = ExternalSubsetScan::default();
        let mut out = String::new();
        assert_eq!(scan.copy_unprocessed("<![", 0, &mut out), Some(3));
        out.push_str("IG");
        scan.end_keyword(&out);
        out.push_str("NORE[<![IGNORE[x]]>]]><!ENTITY e ']]>'>");
        scan.end_keyword(&out);
        assert_eq!(scan.ignored, 0);
        assert_eq!(scan.keyword_start, None);
        assert_eq!(scan.copy_unprocessed("%p;", 0, &mut out), None);
    }

    fn copy(scan: &mut ExternalSubsetScan, text: &str, out: &mut String) {
        let mut at = 0;
        let mut steps = 0;
        while at < text.len() {
            steps += 1;
            assert!(steps <= text.len(), "copying must make forward progress");
            if let Some(next) = scan.copy_unprocessed(text, at, out) {
                assert!(next > at && next <= text.len());
                at = next;
            } else {
                let len = first_char_len(&text[at..]);
                out.push_str(&text[at..at + len]);
                at += len;
            }
        }
    }

    #[test]
    fn campaign_external_decl_quotes_survive_replacement_boundaries_without_swallowing_markup() {
        for declaration in ["<!ATTLIST r a CDATA ", "<!NOTATION n SYSTEM "] {
            for quote in ['\'', '"'] {
                let mut scan = ExternalSubsetScan::default();
                let mut out = String::new();
                copy(&mut scan, declaration, &mut out);
                assert!(scan.in_literal_decl);
                copy(&mut scan, &format!("{quote}%unexpanded;"), &mut out);
                assert_eq!(scan.open_quote, Some(quote as u8));
                let tail = format!("λ{quote}>");
                assert_eq!(scan.copy_unprocessed(&tail, 0, &mut out), Some(3));
                assert_eq!(scan.open_quote, None);
                assert_eq!(scan.copy_unprocessed(&tail, 3, &mut out), None);
                assert!(!scan.in_literal_decl);
                out.push('>');
                assert_eq!(out, format!("{declaration}{quote}%unexpanded;λ{quote}>"));
                assert_eq!(scan.copy_unprocessed("%live;", 0, &mut out), None);

                let mut scan = ExternalSubsetScan::default();
                let mut out = String::new();
                copy(
                    &mut scan,
                    &format!("{declaration}{quote}v{quote}>"),
                    &mut out,
                );
                assert!(!scan.in_literal_decl);
                assert_eq!(scan.open_quote, None);
                assert_eq!(out, format!("{declaration}{quote}v{quote}>"));
                assert_eq!(scan.copy_unprocessed("%live;", 0, &mut out), None);
            }
        }
    }

    #[test]
    fn campaign_external_ignore_state_counts_nested_delimiters_and_unicode_bytes() {
        let mut scan = ExternalSubsetScan::default();
        let mut out = String::new();
        for chunk in [
            "<![",
            " IGNORE[",
            "λ<![nested[",
            "%unexpanded;]]>after",
            "]]>",
        ] {
            copy(&mut scan, chunk, &mut out);
        }
        assert_eq!(out, "<![ IGNORE[λ<![nested[%unexpanded;]]>after]]>");
        assert_eq!(scan.ignored, 0);
        assert_eq!(scan.keyword_start, None);
        assert_eq!(scan.copy_unprocessed("%live;", 0, &mut out), None);

        let mut scan = ExternalSubsetScan::default();
        let mut out = String::new();
        copy(&mut scan, "<![", &mut out);
        copy(&mut scan, "INCLUDE[", &mut out);
        assert_eq!(scan.copy_unprocessed("%live;", 0, &mut out), None);
        assert_eq!(scan.ignored, 0);
        assert_eq!(out, "<![INCLUDE[");
    }
}
