//! Support for generated XML derives; not intended for direct use.
//!
//! Enable `dom` and `derive` to read values with `FromXmlElement`.
//! Enable `readwrite-dom` to write values with `ToXmlElement`.

use crate::NodeKind;
#[cfg(feature = "readwrite-dom")]
use crate::dom::Document;
use crate::dom::{ElementRef, Navigator, NodeRef};
use alloc::borrow::Cow;
use alloc::string::String;

/// Parse the input of a generated `FromXmlElement` implementation.
///
/// # Errors
/// Returns the document parser's error for invalid XML or exhausted capacity.
#[cfg(feature = "readwrite-dom")]
pub fn parse_document(input: &str) -> crate::Result<Document> {
    Document::parse_str_internal(input)
}

/// Whether `node`'s expanded name is `local` in `namespace`.
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::derive_support::is_expanded_name;
/// let doc = Document::parse(exemel::stream::adapters::StringEventReader::from_str("<item/>"))?;
/// assert!(is_expanded_name(doc.document_element().unwrap().as_node(), None, "item"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[must_use]
pub fn is_expanded_name<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
    namespace: Option<&str>,
    local: impl AsRef<str>,
) -> bool {
    let local = local.as_ref();
    node.local_name() == Some(local) && node.namespace_uri() == namespace
}

/// The text of the first attribute of `elem` whose expanded name matches, if any.
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::derive_support::find_attr;
/// let doc = Document::parse(exemel::stream::adapters::StringEventReader::from_str("<item code='A'/>"))?;
/// assert_eq!(find_attr(doc.document_element().unwrap(), None, "code").as_deref(), Some("A"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[must_use]
pub fn find_attr<'a, S: Navigator + ?Sized>(
    elem: ElementRef<'a, S>,
    namespace: Option<&str>,
    local: impl AsRef<str>,
) -> Option<Cow<'a, str>> {
    elem.attribute_ns(namespace, local)
}

/// Borrow `node`'s string value when it is one stored character-data run.
///
/// See [`is_expanded_name`] for obtaining a node to inspect.
#[must_use]
pub fn string_value_cow<S: Navigator + ?Sized>(node: ElementRef<'_, S>) -> Cow<'_, str> {
    node.as_node().string_value()
}

/// Borrow `node`'s direct text when it is one stored character-data run.
///
/// See [`string_value_cow`] for the whole-subtree alternative; the
/// [`is_expanded_name`] example shows how to obtain an element view.
#[must_use]
pub fn direct_text_cow<S: Navigator + ?Sized>(node: ElementRef<'_, S>) -> Cow<'_, str> {
    let mut text = Cow::Borrowed("");
    for child in node.as_node().children() {
        if matches!(child.kind(), NodeKind::Text | NodeKind::CData) {
            let value = child.string_value();
            if text.is_empty() {
                text = value;
            } else if !value.is_empty() {
                text.to_mut().push_str(&value);
            }
        }
    }
    text
}

/// The single child element of `elem` with the given expanded name, or an error if more than one
/// is present (a non-repeated field cannot bind repeated elements).
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::derive_support::find_child;
/// let doc = Document::parse(exemel::stream::adapters::StringEventReader::from_str("<root><item/></root>"))?;
/// assert!(find_child(doc.document_element().unwrap(), None, "item")?.is_some());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// # Errors
/// Returns a message when a second matching child is found.
pub fn find_child<'a, S: Navigator + ?Sized>(
    elem: ElementRef<'a, S>,
    namespace: Option<&str>,
    local: impl AsRef<str>,
) -> Result<Option<ElementRef<'a, S>>, String> {
    let local = local.as_ref();
    let mut found = None;
    for child in elem.as_node().child_elements() {
        if is_expanded_name(child.as_node(), namespace, local) {
            if found.is_some() {
                return Err(duplicate_field(local));
            }
            found = Some(child);
        }
    }
    Ok(found)
}

/// The "missing field" error message for `local`.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::derive_support::missing_field;
/// assert_eq!(missing_field("id"), "missing field 'id'");
/// # Ok(())
/// # }
/// ```
#[must_use]
pub fn missing_field(local: impl AsRef<str>) -> String {
    let local = local.as_ref();
    let mut error = String::from("missing field '");
    error.push_str(local);
    error.push('\'');
    error
}

/// The "duplicate element" error message for `local`.
///
/// See [`find_child`] for a lookup that returns this message when a scalar
/// field has more than one matching child.
#[must_use]
pub fn duplicate_field(local: impl AsRef<str>) -> String {
    let local = local.as_ref();
    let mut error = String::from("duplicate element '");
    error.push_str(local);
    error.push_str("' for a non-repeated field (use a `Vec` for repeated elements)");
    error
}

/// An error message prefixed by `prefix` and suffixed by `node`'s expanded name.
///
/// See the [`is_expanded_name`] example for obtaining a named node from a document.
#[must_use]
pub fn error_for_node<S: Navigator + ?Sized>(
    prefix: impl AsRef<str>,
    node: NodeRef<'_, S>,
) -> String {
    let prefix = prefix.as_ref();
    let mut error = String::from(prefix);
    if let Some(namespace) = node.namespace_uri() {
        error.push_str(" {");
        error.push_str(namespace);
        error.push('}');
    }
    if let Some(local) = node.local_name() {
        error.push(' ');
        error.push_str(local);
    }
    error
}

/// Append `s` to `out`, escaping the XML text-content specials (`&`, `<`, `>`, CR).
#[cfg(feature = "readwrite-dom")]
#[inline]
pub(crate) fn esc_text(s: impl AsRef<str>, out: &mut String) {
    let s = s.as_ref();
    // #[gamma::skip(cond.always_false, logical.and_remove_left, relational.ge_to_gt, relational.ge_to_le, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, call.replace_with_default, tag = "equivalent", reason = "SIMD fast path vs scalar fallback produce byte-for-byte identical XML text escaping for every string.")]
    if s.len() >= 64 && append_escaped(s, out, false) {
        return;
    }
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let rep = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'\r' => "&#13;",
            _ => {
                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The plain-byte branch must advance before continuing.")]
                i += 1;
                continue;
            }
        };
        out.push_str(&s[start..i]);
        out.push_str(rep);
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Revisiting an escaped byte appends its replacement repeatedly.")]
        i += 1;
        start = i;
    }
    out.push_str(&s[start..]);
}

/// Append `s` to `out`, escaping the XML attribute-value specials (`&`, `<`, `>`, `"`, tab, LF, CR).
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::derive_support::esc_attr;
/// let mut out = String::new();
/// esc_attr("a&\"b", &mut out);
/// assert_eq!(out, "a&amp;&quot;b");
/// # Ok(())
/// # }
/// ```
#[inline]
pub fn esc_attr(s: impl AsRef<str>, out: &mut String) {
    let s = s.as_ref();
    // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
    // #[gamma::skip(cond.always_false, logical.and_remove_left, relational.ge_to_gt, relational.ge_to_le, literal.int_decrement, literal.int_to_one, literal.int_to_zero, call.replace_with_default, tag = "equivalent", reason = "SIMD fast path vs scalar fallback produce byte-for-byte identical XML attribute escaping for every string.")]
    if s.len() >= 64 && append_escaped(s, out, true) {
        return;
    }
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let rep = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\t' => "&#9;",
            b'\n' => "&#10;",
            b'\r' => "&#13;",
            _ => {
                // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "timeout", reason = "The plain-byte branch must advance before continuing.")]
                i += 1;
                continue;
            }
        };
        out.push_str(&s[start..i]);
        out.push_str(rep);
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Revisiting an escaped byte appends its replacement repeatedly.")]
        i += 1;
        start = i;
    }
    out.push_str(&s[start..]);
}

#[inline(never)]
fn append_escaped(mut text: &str, out: &mut String, attribute: bool) -> bool {
    let configuration = if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When attribute is false, first_text_or_cr_escape only matches &, <, >, and CR, which escape identically under XML_TEXT and XML_ATTR.")]
    attribute {
        crate::escape::EscapeConfig::XML_ATTR
    } else {
        crate::escape::EscapeConfig::XML_TEXT
    };
    let mut next = if attribute {
        crate::simd::first_attr_escape(text.as_bytes())
    } else {
        crate::simd::first_text_or_cr_escape(text.as_bytes())
    };
    if next.is_some_and(|offset| offset < 16) {
        return false;
    }
    while let Some(offset) = next {
        out.push_str(&text[..offset]);
        out.push_str(
            crate::escape::escape_byte(text.as_bytes()[offset], configuration)
                .expect("the scanner and XML escaping configuration have the same escape set"),
        );
        // #[gamma::skip(arith.add_to_mul, literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Revisiting an escaped byte appends its replacement repeatedly.")]
        text = &text[offset + 1..];
        next = if attribute {
            crate::simd::first_attr_escape(text.as_bytes())
        } else {
            crate::simd::first_text_or_cr_escape(text.as_bytes())
        };
    }
    out.push_str(text);
    true
}

/// Append the qualified name `prefix:local` (or just `local`) to `out`.
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::derive_support::write_name;
/// let mut out = String::new();
/// write_name("book", Some("lib"), &mut out);
/// assert_eq!(out, "lib:book");
/// # Ok(())
/// # }
/// ```
pub fn write_name(local: impl AsRef<str>, prefix: Option<&str>, out: &mut String) {
    let local = local.as_ref();
    if let Some(prefix) = prefix {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(local);
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(
        clippy::literal_string_with_formatting_args,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn escape_helpers_preserve_unicode_and_append_at_vector_boundaries() {
        for length in [0, 15, 16, 63, 64, 65, 127, 128] {
            let prefix = "a".repeat(length);
            let input = format!("{prefix}é😀<&>\"\t\n\r");
            let mut text = String::from("kept:");
            esc_text(&input, &mut text);
            assert_eq!(text, format!("kept:{prefix}é😀&lt;&amp;&gt;\"\t\n&#13;"));
            let mut attribute = String::from("kept:");
            esc_attr(&input, &mut attribute);
            assert_eq!(
                attribute,
                format!("kept:{prefix}é😀&lt;&amp;&gt;&quot;&#9;&#10;&#13;")
            );
        }
    }

    #[test]
    fn singleton_fields_distinguish_namespaced_and_unqualified_children() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root xmlns:p='urn:p'><p:item id='qualified'/><item id='plain'/></root>",
        ))
        .expect("fixture");
        let root = document.document_element().expect("root");
        for (namespace, expected) in [(Some("urn:p"), "qualified"), (None, "plain")] {
            let child = find_child(root, namespace, "item")
                .expect("one matching child")
                .expect("matching child");
            assert_eq!(child.attribute("id").as_deref(), Some(expected));
        }
    }

    #[test]
    fn derive_error_messages_preserve_field_context() {
        assert_eq!(missing_field("title"), "missing field 'title'");
        assert_eq!(
            duplicate_field("title"),
            "duplicate element 'title' for a non-repeated field (use a `Vec` for repeated elements)"
        );
        let doc = Document::parse(StringEventReader::from_str(
            r#"<p:item xmlns:p="urn:test"/>"#,
        ))
        .unwrap();
        let item = doc.document_element().unwrap();
        assert_eq!(
            error_for_node("unexpected", item.as_node()),
            "unexpected {urn:test} item"
        );
    }

    #[test]
    fn derive_lookup_and_escape_helpers_are_exact() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r code="7" other="8"><other/><item/><item/></r>"#,
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        assert_eq!(find_attr(root, None, "code").as_deref(), Some("7"));
        assert_eq!(find_attr(root, None, "missing"), None);
        assert!(find_child(root, None, "missing").unwrap().is_none());
        assert!(find_child(root, None, "other").unwrap().is_some());
        assert_eq!(
            find_child(root, None, "item").unwrap_err(),
            duplicate_field("item")
        );

        let mut text = String::new();
        esc_text("&a<b>c\rd", &mut text);
        assert_eq!(text, "&amp;a&lt;b&gt;c&#13;d");

        let mut attr = String::new();
        esc_attr("&a<b>c\"d\te\nf\rg", &mut attr);
        assert_eq!(attr, "&amp;a&lt;b&gt;c&quot;d&#9;e&#10;f&#13;g");

        let mut qualified = String::new();
        write_name("item", Some("p"), &mut qualified);
        assert_eq!(qualified, "p:item");
    }

    #[test]
    fn derive_text_helpers_preserve_string_and_direct_text_values() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r>direct<child>nested</child>tail</r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        assert_eq!(string_value_cow(root), "directnestedtail");
        assert_eq!(direct_text_cow(root), "directtail");
    }

    #[test]
    fn find_attr_honors_namespace_and_append_escaped_obeys_offset_16_and_mode() {
        let doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:p' p:code='ns' code='plain'/>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        assert_eq!(
            find_attr(root, Some("urn:p"), "code").as_deref(),
            Some("ns")
        );
        assert_eq!(find_attr(root, None, "code").as_deref(), Some("plain"));

        // Offset 15 < 16 returns false without mutating out.
        let mut out = String::from("p:");
        assert!(!append_escaped("0123456789abcde&tail", &mut out, false));
        assert_eq!(out, "p:");

        // Offset 16 == 16 returns true and appends escaped prefix + trailing slice.
        assert!(append_escaped("0123456789abcdef&tail", &mut out, false));
        assert_eq!(out, "p:0123456789abcdef&amp;tail");

        // Text mode leaves quotes/tabs/newlines untouched; attribute mode escapes them.
        let mut text_out = String::new();
        assert!(append_escaped(
            "0123456789abcdef\"tail\t\n",
            &mut text_out,
            false
        ));
        assert_eq!(text_out, "0123456789abcdef\"tail\t\n");

        let mut attr_out = String::new();
        assert!(append_escaped(
            "0123456789abcdef\"tail",
            &mut attr_out,
            true
        ));
        assert_eq!(attr_out, "0123456789abcdef&quot;tail");
    }
}
