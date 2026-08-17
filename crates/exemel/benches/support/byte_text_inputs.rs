use bytesbuf::mem::GlobalPool;
use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
use exemel::stream::WriterOptions;
use exemel::stream::adapters::{IoEventReader, IoEventWriter};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::chunked_bytes::ChunkedBytes;
use std::env;
use std::fs;
use std::iter;
use std::process;

pub(crate) struct ByteTextInputs {
    detail: String,
    text: String,
    expected: String,
    bytes: Vec<u8>,
    file: Option<PathBuf>,
}

impl ByteTextInputs {
    pub(crate) fn new(size: usize, detail: &str) -> Self {
        let pattern = if detail.contains("ascii") || detail.contains("file") {
            "alpha beta "
        } else if detail.contains("cjk") {
            "数据内容"
        } else if detail.contains("utf16") {
            "é🙂汉"
        } else if detail.contains("emoji") {
            "🙂🚀"
        } else if detail.contains("fullwidth") {
            "Ａ，Ｂ："
        } else if detail.contains("c1") {
            "\u{80}\u{85}\u{a0}"
        } else {
            "café naïve "
        };
        let mut text = pattern.repeat(size / pattern.len());
        text.extend(iter::repeat_n('x', size - text.len()));
        if detail.contains("escaped") {
            text.push_str("&<>\"\r\t\n");
        }
        let attribute = detail.starts_with("writer-attribute");
        let mut escaped = String::with_capacity(text.len());
        for character in text.chars() {
            match character {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' if attribute => escaped.push_str("&quot;"),
                '\r' => escaped.push_str("&#13;"),
                '\t' if attribute => escaped.push_str("&#9;"),
                '\n' if attribute => escaped.push_str("&#10;"),
                _ => escaped.push(character),
            }
        }
        let expected = if attribute {
            format!("<r value=\"{escaped}\"></r>")
        } else {
            format!("<r>{escaped}</r>")
        };
        let bytes = if detail.starts_with("reader-latin1") {
            format!("<?xml version='1.0' encoding='ISO-8859-1'?><r>{text}</r>")
                .chars()
                .map(|character| u8::try_from(u32::from(character)).unwrap())
                .collect()
        } else if detail.starts_with("reader-ascii") {
            format!("<?xml version='1.0' encoding='US-ASCII'?><r>{text}</r>").into_bytes()
        } else if detail.starts_with("reader-utf16") {
            let mut bytes = vec![0xFF, 0xFE];
            for unit in format!("<r>{text}</r>").encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes
        } else {
            format!("<r>{text}</r>").into_bytes()
        };
        let file = (detail == "reader-file-ascii").then(|| {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "exemel-byte-text-{}-{}.xml",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
            path
        });
        Self {
            detail: detail.into(),
            text,
            expected,
            bytes,
            file,
        }
    }

    pub(crate) fn run(&self) {
        if self.detail.starts_with("writer-") {
            let memory = GlobalPool::new();
            let options = WriterOptions::new().with_write_declaration(false);
            let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap();
            let name = XmlName::new("r");
            let attributes = [Attribute {
                name: XmlName::new("value"),
                value: &self.text,
            }];
            let start = XmlEvent::start_element(name);
            if self.detail.starts_with("writer-attribute") {
                writer
                    .push(&start.with_attributes(&attributes).unwrap())
                    .unwrap();
            } else {
                writer.push(&start).unwrap();
                writer.push(&XmlEvent::text(&self.text)).unwrap();
            }
            writer.push(&XmlEvent::end_element(name)).unwrap();
            writer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap();
            writer.finish().unwrap();
            assert_eq!(writer.into_inner().unwrap(), self.expected.as_bytes());
        } else if let Some(file) = &self.file {
            self.read(IoEventReader::from_file(file).unwrap());
        } else {
            let chunk = self.detail.rsplit_once('-').unwrap().1.parse().unwrap();
            self.read(IoEventReader::from_reader(ChunkedBytes::new(
                &self.bytes,
                chunk,
            )));
        }
    }

    fn read<R: Read>(&self, mut reader: IoEventReader<R>) {
        let mut text = String::with_capacity(self.text.len());
        let mut elements = 0;
        while let Some(event) = reader.next_event() {
            match event.unwrap().kind() {
                EventKind::Text(value) => text.push_str(value),
                EventKind::StartElement { name, .. } => {
                    assert_eq!(name.local, "r");
                    elements += 1;
                }
                _ => {}
            }
        }
        assert_eq!(elements, 1);
        assert_eq!(text, self.text);
    }
}

impl Drop for ByteTextInputs {
    fn drop(&mut self) {
        if let Some(path) = &self.file {
            fs::remove_file(path).unwrap();
        }
    }
}
