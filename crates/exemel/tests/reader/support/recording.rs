//! Records events as strings across the string, byte, and I/O readers.

use exemel::{
    Error,
    model::{EventKind, QName, XmlEvent},
    stream::{
        ByteReader, ReaderItem, ReaderOptions,
        adapters::{IoEventReader, StringEventReader},
    },
};
use std::io::{self, Read};

fn record(event: &XmlEvent<'_, '_>, output: &mut Vec<String>) {
    match event.kind() {
        EventKind::StartElement {
            name, attributes, ..
        } => {
            output.push(format!(
                "start {}",
                QName {
                    prefix: name.prefix,
                    local: name.local
                }
            ));
            for attribute in attributes {
                output.push(format!(
                    "{}={}",
                    QName {
                        prefix: attribute.name.prefix,
                        local: attribute.name.local
                    },
                    attribute.value
                ));
            }
        }
        EventKind::EndElement { name } => {
            output.push(format!(
                "end {}",
                QName {
                    prefix: name.prefix,
                    local: name.local
                }
            ));
        }
        EventKind::Text(text) | EventKind::CData(text) => {
            output.push(format!("text {text}"));
        }
        EventKind::EndDocument => output.push("done".into()),
        _ => {}
    }
}

pub(crate) fn string_events(xml: &str, options: ReaderOptions) -> Result<Vec<String>, Error> {
    let mut reader = StringEventReader::from_str_with_options(xml, &options);
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        record(&event?, &mut output);
    }
    Ok(output)
}

pub(crate) fn byte_events(chunks: &[&[u8]], options: ReaderOptions) -> Result<Vec<String>, Error> {
    let mut reader = ByteReader::with_options(&options);
    let mut output = Vec::new();
    for chunk in chunks {
        let mut operation = reader.push(chunk)?;
        while let Some(item) = operation.next_item() {
            match item? {
                ReaderItem::Event(event) => record(&event, &mut output),
                ReaderItem::Resource(request) => request.unavailable(),
            }
        }
    }
    let mut operation = reader.finish()?;
    while let Some(item) = operation.next_item() {
        match item? {
            ReaderItem::Event(event) => record(&event, &mut output),
            ReaderItem::Resource(request) => request.unavailable(),
        }
    }
    Ok(output)
}

struct Chunks<'a> {
    chunks: Vec<&'a [u8]>,
    index: usize,
}

impl Read for Chunks<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.index < self.chunks.len() {
            let chunk = self.chunks[self.index];
            if chunk.is_empty() {
                self.index += 1;
                continue;
            }
            let len = chunk.len().min(buf.len());
            buf[..len].copy_from_slice(&chunk[..len]);
            self.chunks[self.index] = &chunk[len..];
            return Ok(len);
        }
        Ok(0)
    }
}

pub(crate) fn io_events(chunks: &[&[u8]], options: ReaderOptions) -> Result<Vec<String>, Error> {
    let mut reader = IoEventReader::from_reader_with_options(
        Chunks {
            chunks: chunks.to_vec(),
            index: 0,
        },
        &options,
    );
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        record(&event?, &mut output);
    }
    Ok(output)
}
