//! SVRL (Schematron Validation Report Language) serialization of a [`ValidationReport`].

use alloc::string::String;
use core::iter;
use core::mem;

use crate::escape::{EscapeConfig, escape_byte};
use crate::schematron::report::{MessageKind, ValidationMessage, ValidationReport};
use crate::{Error, Position, Result};
use core::str;

/// The SVRL namespace URI (ISO/IEC 19757-3:2016 Annex D).
const SVRL_NS: &str = "http://purl.oclc.org/dsdl/svrl";

impl ValidationReport {
    /// Returns the report written as one SVRL document.
    ///
    /// SVRL (Schematron Validation Report Language) is the standard XML format for Schematron
    /// results. Each finding becomes an `svrl:failed-assert` for a failed `assert`, or an
    /// `svrl:successful-report` for a triggered `report`. The element has `test` and
    /// `location` attributes, and `id` and `role` attributes when the assertion has them. Its
    /// `svrl:text` child holds the message text. The diagnostics and properties become
    /// `svrl:diagnostic-reference` and `svrl:property-reference` children.
    ///
    /// The elements come in report order. The method escapes text and attribute values for
    /// XML, and it keeps the `xml:lang` of each diagnostic. The SVRL namespace is
    /// `http://purl.oclc.org/dsdl/svrl`. The string has no XML declaration, with one exception.
    /// An XML 1.1 instance or schema can put a control character into a finding that only XML
    /// 1.1 allows. Then the string starts with an XML 1.1 declaration, and it holds those
    /// characters as character references.
    ///
    /// The method works without `std`, and it collects the whole document in memory. To write
    /// findings in chunks without a report, use [`SvrlSerializer`](super::SvrlSerializer).
    ///
    /// The output has no `svrl:active-pattern` and no `svrl:fired-rule` elements. These
    /// optional elements name the pattern and the rule of each finding. A report does not
    /// record this information. A consumer that uses the `id`, `test`, and `location` of an
    /// assertion works correctly. A consumer cannot rebuild the structure of the schema from
    /// the output.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::SchematronForStreaming;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="line"><assert test="@qty" id="a1">A line needs a quantity.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    /// let report = schema.validate_reader(StringEventReader::from_str("<order><line qty='1'/><line/></order>"))?;
    ///
    /// let svrl = report.to_svrl()?;
    /// assert!(svrl.starts_with(r#"<svrl:schematron-output xmlns:svrl="http://purl.oclc.org/dsdl/svrl">"#));
    /// assert!(svrl.contains(r#"<svrl:failed-assert test="@qty" id="a1""#));
    /// // The location names the second line, which is the line without a quantity.
    /// assert!(svrl.contains("[local-name()='line'][namespace-uri()=''][2]"));
    /// assert!(svrl.contains("<svrl:text>A line needs a quantity.</svrl:text>"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if a finding contains a character forbidden in XML, such as NUL.
    pub fn to_svrl(&self) -> Result<String> {
        let mut xml11 = false;
        for message in self.messages() {
            validate_message(message)?;
            xml11 |= needs_xml11(message);
        }
        let mut out = String::new();
        if xml11 {
            out.push_str("<?xml version=\"1.1\"?>");
        }
        for part in document_parts(self.messages(), true, true) {
            for piece in part.pieces(xml11) {
                out.push_str(piece);
            }
        }
        Ok(out)
    }
}

pub(super) fn validate_message(message: &ValidationMessage) -> Result<()> {
    for part in message_parts(message) {
        if let Part::Attribute(value) | Part::Text(value) = part
            && value
                .chars()
                .any(|character| !crate::chars::is_xml_char_11(character))
        {
            return Err(Error::well_formedness(Position::START)
                .with_context("SVRL finding contains a character that XML 1.1 does not allow"));
        }
    }
    Ok(())
}

/// Whether `message` has a character that XML 1.0 does not allow.
///
/// Findings hold only XML 1.1 characters, so these are the C0 controls other than tab, line feed,
/// and carriage return.
pub(super) fn needs_xml11(message: &ValidationMessage) -> bool {
    let restricted = |text: &str| {
        text.bytes()
            .any(|byte| byte < b' ' && !matches!(byte, b'\t' | b'\n' | b'\r'))
    };
    // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="These borrowed immutable fields are tested only by a pure existential byte predicate; permuting them preserves its result and has no side effects.")]
    [message.test(), message.location(), message.text()]
        .into_iter()
        .chain(message.id())
        .chain(message.role())
        .chain(message.diagnostics().iter().flat_map(|diagnostic| {
            // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="The two immutable strings feed the same pure existential byte predicate; reversing them changes neither its result nor any state.")]
            [diagnostic.id(), diagnostic.text()]
                .into_iter()
                .chain(diagnostic.lang())
        }))
        .chain(message.properties().iter().flat_map(|property|
                    // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="Both immutable property strings feed the same pure existential byte predicate; their order is unobservable.")]
                    [property.id(), property.text()]))
        .any(restricted)
}

/// Whether XML 1.1 output must write `character` as a reference to read it back unchanged.
///
/// These are the `RestrictedChar`s and the characters that XML 1.1 line-end handling replaces.
/// The escape configurations already cover tab, line feed, and carriage return.
const fn needs_xml11_reference(character: char) -> bool {
    matches!(
        character,
        '\u{1}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{7F}'..='\u{9F}' | '\u{2028}'
    )
}

/// `&#xHH;` for every code point below U+00A0, six bytes each.
static CHARACTER_REFERENCES: [u8; 0xA0 * 6] = {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut table = [0; 0xA0 * 6];
    let mut code = 0;
    while code < 0xA0 {
        let at = code * 6;
        table[at] = b'&';
        table[at + 1] = b'#';
        table[at + 2] = b'x';
        table[at + 3] = HEX[code >> 4];
        table[at + 4] = HEX[code & 0xF];
        table[at + 5] = b';';
        code += 1;
    }
    table
};

/// The character reference for a character that [`needs_xml11_reference`] accepts.
fn xml11_reference(character: char) -> &'static str {
    if character == '\u{2028}' {
        return "&#x2028;";
    }
    let at = character as usize * 6;
    str::from_utf8(&CHARACTER_REFERENCES[at..at + 6]).expect("character references are ASCII")
}

pub(super) enum Part<'a> {
    Literal(&'a str),
    Attribute(&'a str),
    Text(&'a str),
}

impl<'a> Part<'a> {
    /// Split this part into output pieces, writing references for XML 1.1 output if `xml11`.
    pub(super) fn pieces(self, xml11: bool) -> Pieces<'a> {
        let (remaining, attribute, literal) = match self {
            Self::Literal(text) => (
                text,
                // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="For Literal the literal flag is always true, so Pieces::next bypasses the entire branch that reads attribute; this remains true for every subsequent piece.")]
                false, true,
            ),
            Self::Attribute(text) => (text, true, false),
            Self::Text(text) => (text, false, false),
        };
        Pieces {
            remaining,
            attribute,
            literal,
            xml11,
        }
    }
}

pub(super) struct Pieces<'a> {
    remaining: &'a str,
    attribute: bool,
    literal: bool,
    xml11: bool,
}

impl<'a> Iterator for Pieces<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if
        // #[gamma::skip(cond.always_false, tag="timeout", reason="Dec10 214fbe9e4590 timed out: an empty remainder would keep producing Some(empty) instead of terminating.")]
        self.remaining.is_empty() {
            return None;
        }
        let escape = if self.literal {
            None
        } else {
            let config = if self.attribute {
                EscapeConfig::XML_ATTR
            } else {
                EscapeConfig::XML_TEXT
            };
            let escape = self
                .remaining
                .bytes()
                .enumerate()
                .find_map(|(index, byte)| {
                    escape_byte(byte, config).map(|value| {
                        (
                            index,
                            // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Dec10 74eefb3c245d timed out: consuming zero bytes repeats the same escaped byte forever.")]
                            1, value,
                        )
                    })
                });
            if self.xml11 {
                let end = escape.map_or(self.remaining.len(), |(index, ..)| index);
                self.remaining[..end]
                    .char_indices()
                    .find(|&(_, character)| needs_xml11_reference(character))
                    .map(|(index, character)| {
                        (index, character.len_utf8(), xml11_reference(character))
                    })
                    .or(escape)
            } else {
                escape
            }
        };
        match escape {
            None => Some(mem::take(&mut self.remaining)),
            Some((0, len, escaped)) => {
                // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Dec10 99389f199e1c timed out: omitting consumption repeats the same escape forever.")]
                self.remaining = &self.remaining[len..];
                Some(escaped)
            }
            Some((index, ..)) => {
                let (prefix, remaining) = self.remaining.split_at(index);
                // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Dec10 87d19fb29b83 timed out: omitting cursor advancement repeats the same unescaped prefix forever.")]
                self.remaining = remaining;
                Some(prefix)
            }
        }
    }
}

pub(super) fn document_parts<'a>(
    messages: impl Iterator<Item = &'a ValidationMessage> + 'a,
    opening: bool,
    closing: bool,
) -> impl Iterator<Item = Part<'a>> {
    [
        Part::Literal("<svrl:schematron-output xmlns:svrl=\""),
        Part::Literal(SVRL_NS),
        Part::Literal("\">"),
    ]
    .into_iter()
    .filter(move |_| opening)
    .chain(messages.flat_map(message_parts))
    .chain(iter::once(Part::Literal("</svrl:schematron-output>")).filter(move |_| closing))
}

fn attribute_parts<'a>(name: &'static str, value: &'a str) -> [Part<'a>; 5] {
    [
        Part::Literal(" "),
        Part::Literal(name),
        Part::Literal("=\""),
        Part::Attribute(value),
        Part::Literal("\""),
    ]
}

fn message_parts(message: &ValidationMessage) -> impl Iterator<Item = Part<'_>> {
    let element = match message.kind() {
        MessageKind::Assert => "failed-assert",
        MessageKind::Report => "successful-report",
    };
    let opening = [Part::Literal("<svrl:"), Part::Literal(element)]
        .into_iter()
        .chain(attribute_parts("test", message.test()))
        .chain(
            message
                .id()
                .into_iter()
                .flat_map(|id| attribute_parts("id", id)),
        )
        .chain(
            message
                .role()
                .into_iter()
                .flat_map(|role| attribute_parts("role", role)),
        )
        .chain(attribute_parts("location", message.location()))
        .chain(iter::once(Part::Literal(">")));
    opening
        .chain(message.diagnostics().iter().flat_map(|diagnostic| {
            iter::once(Part::Literal("<svrl:diagnostic-reference"))
                .chain(attribute_parts("diagnostic", diagnostic.id()))
                .chain(iter::once(Part::Literal("><svrl:text")))
                .chain(
                    diagnostic
                        .lang()
                        .into_iter()
                        .flat_map(|lang| attribute_parts("xml:lang", lang)),
                )
                .chain([
                    Part::Literal(">"),
                    Part::Text(diagnostic.text()),
                    Part::Literal("</svrl:text></svrl:diagnostic-reference>"),
                ])
        }))
        .chain(message.properties().iter().flat_map(|property| {
            iter::once(Part::Literal("<svrl:property-reference"))
                .chain(attribute_parts("property", property.id()))
                .chain([
                    Part::Literal("><svrl:text>"),
                    Part::Text(property.text()),
                    Part::Literal("</svrl:text></svrl:property-reference>"),
                ])
        }))
        .chain([
            Part::Literal("<svrl:text>"),
            Part::Text(message.text()),
            Part::Literal("</svrl:text></svrl:"),
            Part::Literal(element),
            Part::Literal(">"),
        ])
}

#[cfg(test)]
fn append_attribute(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    for piece in Part::Attribute(value).pieces(false) {
        out.push_str(piece);
    }
    out.push('"');
}

#[cfg(test)]
fn append_text(out: &mut String, value: &str) {
    for piece in Part::Text(value).pieces(false) {
        out.push_str(piece);
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use alloc::string::String;
    use alloc::vec;

    use super::{
        MessageKind, SVRL_NS, ValidationMessage, ValidationReport, append_attribute, append_text,
    };
    use crate::dom::ReadOnlyDocument as Document;
    use crate::schematron::report::{Diagnostic, Property};
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Context, XPath};
    use core::array;

    #[test]
    fn forbidden_xml_characters_are_rejected_in_every_finding_field() {
        for character in ['\0', '\u{FFFE}', '\u{FFFF}'] {
            for xml11 in [false, true] {
                for field in 0..12 {
                    let mut values: [String; 12] = array::from_fn(|_| "valid".into());
                    if xml11 {
                        values[5].push('\u{1}');
                    }
                    values[field].push(character);
                    let [
                        id,
                        role,
                        expression,
                        location,
                        message_text,
                        diagnostic_id,
                        diagnostic_text,
                        lang,
                        property_id,
                        property_text,
                        extra_id,
                        extra_text,
                    ] = values;
                    let message = ValidationMessage::new(
                        MessageKind::Assert,
                        Some(id.into()),
                        Some(role.into()),
                        expression.into(),
                        location,
                        message_text,
                        vec![Diagnostic::new(
                            diagnostic_id.into(),
                            diagnostic_text,
                            Some(lang.into()),
                        )],
                        vec![
                            Property::new(property_id.into(), property_text),
                            Property::new(extra_id.into(), extra_text),
                        ],
                    );
                    let report = ValidationReport::from_messages(vec![message]);
                    let error = report.to_svrl().expect_err("forbidden XML character");
                    assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
                    assert_eq!(
                        error.context(),
                        Some("SVRL finding contains a character that XML 1.1 does not allow")
                    );
                    #[cfg(feature = "std")]
                    {
                        let memory = bytesbuf::mem::GlobalPool::new();
                        let mut serializer = crate::schematron::SvrlSerializer::new(&memory);
                        serializer
                            .push(report.messages().next().unwrap())
                            .unwrap_err();
                    }
                }
            }
        }
    }

    #[test]
    fn dec10_late_text_whitespace_and_quotes_do_not_require_xml11_or_attribute_escaping() {
        let text = "a\tb\n\"quoted\" & < >";
        let report = ValidationReport::from_messages(vec![ValidationMessage::new(
            MessageKind::Assert,
            None,
            None,
            "true()".into(),
            "/".into(),
            text.into(),
            vec![],
            vec![],
        )]);
        let svrl = report.to_svrl().unwrap();
        assert!(!svrl.starts_with("<?xml"), "{svrl}");
        assert!(
            svrl.contains("<svrl:text>a\tb\n\"quoted\" &amp; &lt; &gt;</svrl:text>"),
            "{svrl}"
        );
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&svrl)).unwrap();
        assert_eq!(
            doc.document_element().unwrap().as_node().string_value(),
            text
        );
    }

    #[test]
    fn escaping_round_trips_every_xml_sensitive_character() {
        let attribute_value = "&<>\"\t\n\r";
        let text_value = "&<>\r";
        let report = ValidationReport::from_messages(vec![ValidationMessage::new(
            MessageKind::Assert,
            Some(attribute_value.into()),
            Some(attribute_value.into()),
            attribute_value.into(),
            "/".into(),
            text_value.into(),
            vec![Diagnostic::new(
                attribute_value.into(),
                text_value.into(),
                Some(attribute_value.into()),
            )],
            vec![Property::new(attribute_value.into(), text_value.into())],
        )]);
        let svrl = report.to_svrl().unwrap();
        let doc = Document::parse(StringEventReader::from_str(&svrl)).unwrap();
        let ctx = Context::new().with_namespace("svrl", SVRL_NS);
        for path in [
            "//svrl:failed-assert/@test",
            "//svrl:failed-assert/@id",
            "//svrl:failed-assert/@role",
            "//svrl:diagnostic-reference/@diagnostic",
            "//svrl:diagnostic-reference/svrl:text",
            "//svrl:property-reference/svrl:text",
            "//svrl:property-reference/@property",
            "//svrl:failed-assert/svrl:text",
        ] {
            let expected = if path.ends_with("text") && !path.ends_with("@test") {
                text_value
            } else {
                attribute_value
            };
            let actual = XPath::compile(path)
                .unwrap()
                .evaluate_with(
                    crate::dom::NodeRef::new(&doc, doc.root_handle().as_node()),
                    &ctx,
                )
                .unwrap()
                .to_string_value(&doc);
            assert_eq!(actual, expected, "{path}");
        }
    }

    #[test]
    fn greater_than_is_escaped_in_attributes_and_text() {
        let mut attribute = String::new();
        append_attribute(&mut attribute, "value", "a>b");
        assert_eq!(attribute, " value=\"a&gt;b\"");

        let mut text = String::new();
        append_text(&mut text, "a>b");
        assert_eq!(text, "a&gt;b");
    }
}
