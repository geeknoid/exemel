use exemel::dom::Document;
use exemel::stream::adapters::{IoEventReader, StringEventReader};

use super::byte_inputs::{byte_projection::ByteProjection, corpus};
use super::chunked_bytes::ChunkedBytes;

pub(crate) struct IoInputs {
    bytes: Vec<u8>,
    chunk: usize,
    expected: ByteProjection,
}

impl IoInputs {
    pub(crate) fn new(size: usize, detail: &str) -> Self {
        let parts: Vec<_> = detail.split('-').collect();
        assert_eq!(parts.len(), 3);
        let shape = corpus::Shape::ALL
            .into_iter()
            .find(|shape| shape.name() == parts[0])
            .unwrap();
        let xml = corpus::document(shape, size);
        let expected =
            ByteProjection::document(&Document::parse(StringEventReader::from_str(&xml)).unwrap());
        let bytes = match parts[1] {
            "utf8" => xml.into_bytes(),
            "utf16" => {
                let mut bytes = Vec::with_capacity(xml.len() * 2 + 2);
                bytes.extend_from_slice(b"\xFF\xFE");
                for unit in xml.encode_utf16() {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                bytes
            }
            "latin1" => {
                assert!(xml.is_ascii());
                format!("<?xml version='1.0' encoding='ISO-8859-1'?>{xml}").into_bytes()
            }
            _ => panic!("unknown I/O encoding"),
        };
        let chunk = parts[2].parse().unwrap();
        assert!([7, 4096].contains(&chunk));
        Self {
            bytes,
            chunk,
            expected,
        }
    }

    pub(crate) fn run(&self) {
        let mut reader = IoEventReader::from_reader(ChunkedBytes::new(&self.bytes, self.chunk));
        let mut result = ByteProjection::default();
        while let Some(event) = reader.next_event() {
            result.observe(event.unwrap().kind());
        }
        assert_eq!(result, self.expected);
    }
}
