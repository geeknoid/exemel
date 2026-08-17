//! Write UTF-16 XML bytes and read them back.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example writer_encoded`.

use std::io::Cursor;

use exemel::dom::Document;
use exemel::stream::adapters::{BytesWriter, IoEventReader, StringEventReader};
use exemel::stream::{OutputEncoding, WriterOptions};
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let source = "<message>caf\u{e9} \u{1f600} &amp; XML</message>";
    let memory = bytesbuf::mem::GlobalPool::new();
    for (encoding, mark) in [
        (OutputEncoding::Utf16Le, [0xff, 0xfe]),
        (OutputEncoding::Utf16Be, [0xfe, 0xff]),
    ] {
        let options = WriterOptions::new()
            .with_encoding(encoding)
            .with_write_bom(true);
        let mut writer = BytesWriter::with_options(options, &memory);
        let mut reader = StringEventReader::from_str(source);
        while let Some(event) = reader.next_event() {
            writer.push(&event?)?;
        }
        // UTF-16 requires byte output. String output only supports UTF-8.
        let mut output = writer.finish_bytes()?;
        let mut bytes = Vec::with_capacity(output.len());
        // The output can contain several slices. Collect all of them.
        output.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert!(bytes.starts_with(&mark));
        let document = Document::parse(IoEventReader::from_reader(Cursor::new(&bytes)))?;
        assert!(document.to_xml_string()?.ends_with(source));
        println!("{encoding:?}: {} bytes, round trip passed", bytes.len());
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
