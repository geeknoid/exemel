//! Owned-tree adapter for the DOM loading and navigation comparisons.

use xmltree::{Element, ParseError, ParserConfig, XMLNode};

/// Retain comments, whitespace, and coalesced character data like the other contenders.
pub(crate) fn parse(input: &str) -> Result<Vec<XMLNode>, ParseError> {
    Element::parse_all_with_config(
        input.as_bytes(),
        ParserConfig::new()
            .ignore_comments(false)
            .whitespace_to_characters(true)
            .cdata_to_characters(true),
    )
}

/// Count the document container, child-axis nodes, and attached attributes.
pub(crate) fn navigate(document: &[XMLNode]) -> u64 {
    1 + count_nodes(document)
}

fn count_nodes(nodes: &[XMLNode]) -> u64 {
    let mut total = 0;
    for node in nodes {
        total += 1;
        if let XMLNode::Element(element) = node {
            total += element.attributes.len() as u64 + count_nodes(&element.children);
        }
    }
    total
}
