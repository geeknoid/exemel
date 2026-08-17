//! DOM loads that expand `xi:include` while loading, shared by the instruction-count and heap
//! benchmarks.
//!
//! Each case is one main document, whether inclusion is enabled, and the in-memory resources that
//! answer its requests. Every case loads through the byte parser and through the reader-loop loader
//! for both stores, so the rows separate the cost of each entry point.

use exemel::dom::{
    ByteParser, Document, DocumentLoadOptions, DocumentOptions, IncludeRequest, LoadRequest,
    ParserItem, ReadOnlyByteParser, ReadOnlyDocument, XIncludeOptions,
};
use exemel::stream::adapters::StringEventReader;

const XI_NS: &str = "http://www.w3.org/2001/XInclude";

/// The byte parser receives input in chunks of this size.
const CHUNK: usize = 64 * 1024;

/// A main document, its inclusion setting, and the resources that answer its requests by `href`.
pub(crate) struct IncludeLoad {
    xml: String,
    xinclude: bool,
    resources: Vec<(String, String)>,
}

impl IncludeLoad {
    /// A document without `xi:include`, loaded with inclusion enabled or disabled.
    pub(crate) fn plain(xml: String, xinclude: bool) -> Self {
        Self {
            xml,
            xinclude,
            resources: Vec::new(),
        }
    }

    /// `document` with one inclusion of a small resource as the first child of its document
    /// element, so the loader records almost the whole document after the inclusion.
    pub(crate) fn include_near_start(document: &str) -> Self {
        let end = document.find('>').expect("the document has a start tag");
        let (start, rest) = document.split_at(end);
        let xml = format!(
            r#"{start} xmlns:xi="{XI_NS}"><xi:include href="small.xml"/>{}"#,
            &rest[1..]
        );
        Self {
            xml,
            xinclude: true,
            resources: vec![(
                String::from("small.xml"),
                String::from("<small>included</small>"),
            )],
        }
    }

    /// A chain of `depth` nested inclusions whose innermost resource is `leaf`.
    pub(crate) fn nested(depth: usize, leaf: String) -> Self {
        let include = |level: usize| {
            format!(
                r#"<level{level} xmlns:xi="{XI_NS}"><xi:include href="level{level}.xml"/></level{level}>"#
            )
        };
        let mut resources = vec![(String::from("level1.xml"), leaf)];
        for level in 2..=depth {
            resources.push((format!("level{level}.xml"), include(level - 1)));
        }
        Self {
            xml: include(depth),
            xinclude: true,
            resources,
        }
    }

    /// A chain of `depth` inclusions whose intermediate resources are only an `xi:include`, so
    /// each one's output is empty when the resource it includes is done. The innermost resource
    /// is `leaf`.
    pub(crate) fn chain(depth: usize, leaf: String) -> Self {
        let mut resources = vec![(String::from("level1.xml"), leaf)];
        for level in 2..=depth {
            resources.push((
                format!("level{level}.xml"),
                format!(
                    r#"<xi:include xmlns:xi="{XI_NS}" href="level{}.xml"/>"#,
                    level - 1
                ),
            ));
        }
        Self {
            xml: format!(
                r#"<root xmlns:xi="{XI_NS}"><xi:include href="level{depth}.xml"/></root>"#
            ),
            xinclude: true,
            resources,
        }
    }

    fn options(&self) -> DocumentOptions {
        let options = DocumentOptions::default();
        if self.xinclude {
            options.with_xinclude(XIncludeOptions::with_fixups())
        } else {
            options
        }
    }

    fn answer(&self, request: IncludeRequest<'_>) -> exemel::Result<()> {
        let (_, xml) = self
            .resources
            .iter()
            .find(|(href, _)| href == request.href())
            .expect("every inclusion has a resource");
        request.provide_xml(xml)
    }

    fn handler(&self) -> impl FnMut(LoadRequest<'_>) -> exemel::Result<()> + '_ {
        |request| match request {
            LoadRequest::Include(request) => self.answer(request),
            _ => panic!("the benchmark documents have no external entities"),
        }
    }

    fn load_options(&self) -> DocumentLoadOptions {
        DocumentLoadOptions::from(self.options())
    }
}

macro_rules! drain {
    ($load:expr, $items:expr) => {{
        let mut items = $items;
        loop {
            match items.next_item().expect("loading completes").unwrap() {
                ParserItem::Include(request) => $load.answer(request).unwrap(),
                ParserItem::Complete(document) => break document,
                _ => panic!("the benchmark documents have no external entities"),
            }
        }
    }};
}

/// Load a mutable document through [`ByteParser::with_options`].
pub(crate) fn bytes_mutable(load: &IncludeLoad) -> Document {
    let mut parser = ByteParser::with_options(&load.options()).unwrap();
    for chunk in load.xml.as_bytes().chunks(CHUNK) {
        assert!(parser.push(chunk).unwrap().next_item().is_none());
    }
    drain!(load, parser.finish().unwrap())
}

/// Load a read-only document through [`ReadOnlyByteParser::with_options`].
pub(crate) fn bytes_read_only(load: &IncludeLoad) -> ReadOnlyDocument {
    let mut parser = ReadOnlyByteParser::with_options(&load.options()).unwrap();
    for chunk in load.xml.as_bytes().chunks(CHUNK) {
        assert!(parser.push(chunk).unwrap().next_item().is_none());
    }
    drain!(load, parser.finish().unwrap())
}

/// Load a mutable document through the reader-loop loader.
pub(crate) fn reader_mutable(load: &IncludeLoad) -> Document {
    Document::parse_with_options(
        StringEventReader::from_str(&load.xml),
        &load.load_options(),
        Some(&mut load.handler()),
    )
    .unwrap()
}

/// Load a read-only document through the reader-loop loader.
pub(crate) fn reader_read_only(load: &IncludeLoad) -> ReadOnlyDocument {
    ReadOnlyDocument::parse_with_options(
        StringEventReader::from_str(&load.xml),
        &load.load_options(),
        Some(&mut load.handler()),
    )
    .unwrap()
}
