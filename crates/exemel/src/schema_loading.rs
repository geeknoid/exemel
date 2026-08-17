use alloc::string::{String, ToString};
use core::iter;

use alloc::vec::Vec;

use crate::dom::{Navigator, NodeRef};

pub(crate) fn resolve_location(base: Option<&str>, reference: &str) -> String {
    crate::uri::resolve_reference(base.unwrap_or(""), reference)
}

pub(crate) fn node_base_uri(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    source: Option<&str>,
) -> Option<String> {
    let mut bases = Vec::new();
    let mut source = source.map(ToString::to_string);
    for node in iter::once(node).chain(node.ancestors()) {
        if let Some(base) = node.as_element().and_then(|element| {
            element.attribute_ns(Some("http://www.w3.org/XML/1998/namespace"), "base")
        }) {
            bases.push(base);
        }
        if let Some(origin) = node.entity_origin() {
            source = Some(origin.to_string());
            break;
        }
    }
    bases.iter().rev().fold(source, |base, next| {
        Some(resolve_location(base.as_deref(), next))
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn dec10_missing_source_uri_does_not_invent_a_base_path() {
        for reference in ["", "?query", "#fragment", "child.xsd", "../child.xsd"] {
            assert_eq!(super::resolve_location(None, reference), reference);
        }
        assert_eq!(
            super::resolve_location(Some("schemas/root.xsd"), "child.xsd"),
            "schemas/child.xsd"
        );
    }
}
