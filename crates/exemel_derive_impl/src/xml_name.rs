//! XML name (`NCName`) validation shared by container and field attribute parsing.

use syn::{Error, LitStr};

fn is_valid_xml_name(name: &str) -> bool {
    fn is_start(c: char) -> bool {
        matches!(c,
            '_' | 'A'..='Z' | 'a'..='z'
            | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
            | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
            | '\u{10000}'..='\u{EFFFF}')
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_start(first)
        && chars.all(|c| {
            is_start(c)
                || matches!(c,
                    '-' | '.' | '0'..='9' | '\u{B7}'
                    | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
        })
}

/// Parse a `LitStr` and reject it unless it is a legal `NCName` (an XML name with no colon), as
/// required for namespace prefixes and XML local names.
pub(super) fn validated_ncname(lit: &LitStr) -> Result<String, Error> {
    let value = lit.value();
    if is_valid_xml_name(&value) {
        Ok(value)
    } else {
        Err(Error::new(
            lit.span(),
            format!("`{value}` is not a valid XML local name or namespace prefix (NCName)"),
        ))
    }
}

const XML_NS_URI: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS_URI: &str = "http://www.w3.org/2000/xmlns/";

const fn is_xml_char_10(ch: char) -> bool {
    matches!(
        ch as u32,
        0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10_FFFF
    )
}

/// Reject a `namespace` and `prefix` pair that no namespace-well-formed document can declare,
/// which the runtime name check would otherwise reject only on some write paths.
pub(super) fn validate_namespace_binding(
    namespace: Option<&LitStr>,
    prefix: Option<&LitStr>,
) -> Result<(), Error> {
    if let Some(prefix) = prefix
        && prefix.value() == "xmlns"
    {
        return Err(Error::new(
            prefix.span(),
            "the `xmlns` prefix is reserved for namespace declarations",
        ));
    }
    let Some(namespace) = namespace else {
        return Ok(());
    };
    let uri = namespace.value();
    if uri.is_empty() {
        return Err(Error::new(
            namespace.span(),
            "`namespace` must not be empty; omit it for a name in no namespace",
        ));
    }
    if !uri.chars().all(is_xml_char_10) {
        return Err(Error::new(
            namespace.span(),
            "`namespace` must contain only legal XML 1.0 characters",
        ));
    }
    if uri == XMLNS_NS_URI {
        return Err(Error::new(
            namespace.span(),
            format!("the `{XMLNS_NS_URI}` namespace is reserved for namespace declarations"),
        ));
    }
    match prefix {
        Some(prefix) if prefix.value() == "xml" && uri != XML_NS_URI => Err(Error::new(
            prefix.span(),
            format!("the `xml` prefix can be bound only to `{XML_NS_URI}`"),
        )),
        Some(prefix) if prefix.value() != "xml" && uri == XML_NS_URI => Err(Error::new(
            prefix.span(),
            format!("`{XML_NS_URI}` can be bound only to the `xml` prefix"),
        )),
        None if uri == XML_NS_URI => Err(Error::new(
            namespace.span(),
            format!("`{XML_NS_URI}` requires `prefix = \"xml\"`"),
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::is_valid_xml_name;

    #[test]
    fn xml_name_validation_accepts_and_rejects() {
        assert!(is_valid_xml_name("name"));
        assert!(is_valid_xml_name("_x"));
        assert!(!is_valid_xml_name("ns:local"));
        assert!(is_valid_xml_name("a-b.c1"));
        assert!(!is_valid_xml_name("\u{80}"));
        assert!(!is_valid_xml_name("\u{300}"));
        assert!(!is_valid_xml_name("\u{F0000}"));
        assert!(is_valid_xml_name("é名\u{300}\u{B7}\u{203F}"));
        assert!(is_valid_xml_name("\u{10000}\u{EFFFF}"));
        assert!(!is_valid_xml_name("\u{7f}"));
        assert!(!is_valid_xml_name(""));
        assert!(!is_valid_xml_name("1abc"));
        assert!(!is_valid_xml_name("bad name"));
        assert!(!is_valid_xml_name("bad<name"));
    }
}
