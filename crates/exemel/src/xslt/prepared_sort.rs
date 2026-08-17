use crate::dom::NodeHandle;
use crate::xslt::transform::{DirectSelect, direct_select};
use alloc::boxed::Box;

pub(super) struct PreparedSort {
    pub(super) owner: NodeHandle,
    pub(super) select: Box<str>,
    pub(super) direct: Option<DirectSelect>,
    pub(super) select_slot: Option<usize>,
    pub(super) flags: [(Box<str>, Option<bool>); 3],
    pub(super) language: Option<Box<str>>,
}

impl PreparedSort {
    pub(super) fn new(node: super::stylesheet_document::SheetRef<'_>) -> Self {
        let flags = [
            ("data-type", "text", "number"),
            ("order", "ascending", "descending"),
            ("case-order", "lower-first", "upper-first"),
        ]
        .map(|(name, default, enabled)| {
            let source = node.stylesheet_attribute(name).unwrap_or(default);
            let constant = (!source.contains(
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "str::contains with the two-char array asks whether either brace is present. Reversing { and } changes neither that set-membership answer nor the consequent constant-sort-flag decision.")]
                // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "validate_sort admits only brace-free static keyword flags or well-formed dynamic AVTs containing both opening and closing braces. Replacing either one brace with forbidden XML NUL leaves the other brace detecting every dynamic flag; escaped-brace static strings are not valid flag keywords.")]
                ['{', '}'],
            ))
            .then_some(source == enabled);
            (source.into(), constant)
        });
        let select = node.stylesheet_attribute("select").unwrap_or(".");
        Self {
            owner: node.handle(),
            select: select.into(),
            direct: direct_select(select),
            select_slot:
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "PreparedStylesheet::compile unconditionally replaces every PreparedSort.select_slot with the completed expression_slots lookup before publishing the descriptor. No sort consumer can observe this initializer.")]
                None,
            flags,
            language: node.stylesheet_attribute("lang").map(Box::from),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PreparedSort;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::stylesheet_document::StylesheetDocument;

    #[test]
    fn default_sort_flags_preserve_text_source_for_budget_accounting() {
        let doc = StylesheetDocument::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:sort/></xsl:stylesheet>"#,
        ))
        .expect("valid stylesheet document");
        let sort_node = doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("sort"))
            .expect("sort element");
        let prepared = PreparedSort::new(sort_node);
        assert_eq!(&*prepared.flags[0].0, "text");
        assert_eq!(prepared.flags[0].1, Some(false));
        assert_eq!(&*prepared.flags[1].0, "ascending");
        assert_eq!(prepared.flags[1].1, Some(false));
        assert_eq!(&*prepared.flags[2].0, "lower-first");
        assert_eq!(prepared.flags[2].1, Some(false));
    }
}
