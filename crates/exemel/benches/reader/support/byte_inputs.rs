use exemel::dom::{ByteParser, Document, ParserItem};
use exemel::serialization::FromXmlEvents;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{ByteReader, ReaderItem};

#[path = "byte_projection.rs"]
pub(super) mod byte_projection;
#[path = "../../support/corpus.rs"]
#[expect(
    dead_code,
    reason = "byte-path studies use only the shared corpus generators"
)]
pub(super) mod corpus;

use byte_projection::ByteProjection;

pub(crate) struct ByteInputs {
    xml: String,
    path: String,
    expected: ByteProjection,
}

impl ByteInputs {
    pub(crate) fn new(size: usize, detail: &str) -> Self {
        let (shape, path) = detail.split_once('-').unwrap();
        let shape = corpus::Shape::ALL
            .into_iter()
            .find(|candidate| candidate.name() == shape)
            .unwrap();
        let xml = corpus::document(shape, size);
        let expected =
            ByteProjection::document(&Document::parse(StringEventReader::from_str(&xml)).unwrap());
        Self {
            xml,
            path: path.into(),
            expected,
        }
    }

    fn chunk(&self, value: &str) -> usize {
        match value {
            "complete" => self.xml.len(),
            "4k" => 4096,
            "64k" => 65536,
            _ => panic!("unknown byte-input chunk size"),
        }
    }

    fn events(&self, chunk: usize) -> ByteProjection {
        let mut reader = ByteReader::new();
        let mut result = ByteProjection::default();
        for bytes in self.xml.as_bytes().chunks(chunk) {
            let mut items = reader.push(bytes).unwrap();
            while let Some(item) = items.next_item() {
                match item.unwrap() {
                    ReaderItem::Event(event) => result.observe(event.kind()),
                    ReaderItem::Resource(_) => panic!("corpus has no external resources"),
                }
            }
        }
        let mut items = reader.finish().unwrap();
        while let Some(item) = items.next_item() {
            match item.unwrap() {
                ReaderItem::Event(event) => result.observe(event.kind()),
                ReaderItem::Resource(_) => panic!("corpus has no external resources"),
            }
        }
        result
    }

    fn dom(&self, chunk: usize) -> ByteProjection {
        let mut parser = ByteParser::new().unwrap();
        for bytes in self.xml.as_bytes().chunks(chunk) {
            let mut items = parser.push(bytes).unwrap();
            assert!(items.next_item().is_none());
        }
        let mut items = parser.finish().unwrap();
        let ParserItem::Complete(document) = items.next_item().unwrap().unwrap() else {
            panic!("corpus has no external resources");
        };
        assert!(items.next_item().is_none());
        ByteProjection::document(&document)
    }

    pub(crate) fn run(&self) {
        let result = match self.path.as_str() {
            "typed-bytes" => ByteProjection::from_bytes(self.xml.as_bytes()).unwrap(),
            "typed-string" => ByteProjection::from_xml_str(&self.xml).unwrap(),
            "events-string" => {
                let mut reader = StringEventReader::from_str(&self.xml);
                let mut result = ByteProjection::default();
                while let Some(event) = reader.next_event() {
                    result.observe(event.unwrap().kind());
                }
                result
            }
            "dom-string" => ByteProjection::document(
                &Document::parse(StringEventReader::from_str(&self.xml)).unwrap(),
            ),
            path if path.starts_with("events-") => self.events(self.chunk(&path[7..])),
            path if path.starts_with("dom-") => self.dom(self.chunk(&path[4..])),
            _ => panic!("unknown byte-input path"),
        };
        assert_eq!(result, self.expected);
    }
}
