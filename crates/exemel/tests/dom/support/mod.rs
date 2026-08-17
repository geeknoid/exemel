//! Helpers shared by several `dom` test files.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

pub(crate) mod tree_invariants;

use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::LoadRequest;
use exemel::stream::adapters::StringEventReader;

/// A document with a declaration, a doctype, namespaces, attributes, and every content node kind.
pub(crate) const RICH: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!DOCTYPE root PUBLIC "pubid" "sysid">
<root xmlns="urn:default" xmlns:a="urn:a">
<a:child xmlns:c="urn:c" a:aattr="av" plain="pv">hello<!--cm--><![CDATA[cd]]><?pt pd?></a:child>
<reset xmlns=""><plain2/></reset>
</root>"#;

/// Parses [`RICH`] with resource requests answered as unavailable.
pub(crate) fn rich_document() -> Document {
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                RICH,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut |request| {
                match request {
                    LoadRequest::Resource(request) => request.unavailable(),
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => {
                        unreachable!("inclusion loading is disabled")
                    }
                    _ => panic!("unexpected future API variant"),
                }
                Ok(())
            }),
        )
    }
    .unwrap()
}

/// Parses a well-formed document.
pub(crate) fn parse(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}
