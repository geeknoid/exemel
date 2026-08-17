#![expect(clippy::panic, reason = "benchmark fixture assertions")]
//! Isolated Linux peak-RSS measurements for streaming schema validation.
#![expect(clippy::unwrap_used, reason = "standalone benchmark")]

use std::env;
use std::fs;
use std::io::{self, Read};

use std::time::Instant;

use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::CompilationError;
use exemel::xsd::SchemaForStreaming;

const REPEATED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="data"><xs:complexType><xs:sequence>
<xs:element name="code" minOccurs="1" maxOccurs="unbounded"><xs:simpleType>
<xs:restriction base="xs:string"><xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
<xs:length value="5"/></xs:restriction></xs:simpleType></xs:element>
<xs:element name="end" minOccurs="0" type="xs:int"/>
</xs:sequence><xs:attribute name="batch" type="xs:integer" use="required"/>
</xs:complexType></xs:element>
</xs:schema>"#;

const INDEXED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="root"><xs:complexType><xs:sequence>
<xs:element name="section" maxOccurs="unbounded"><xs:complexType><xs:sequence>
<xs:element name="link" minOccurs="0" maxOccurs="unbounded">
<xs:complexType><xs:attribute name="code" type="xs:int"/></xs:complexType></xs:element>
<xs:element name="item" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
<xs:attribute name="code" type="xs:decimal"/>
<xs:attribute name="label" type="xs:string"/></xs:complexType></xs:element>
</xs:sequence></xs:complexType>
<xs:key name="itemKey"><xs:selector xpath="item"/><xs:field xpath="@code"/></xs:key>
<xs:unique name="itemLabel"><xs:selector xpath="item"/><xs:field xpath="@label"/></xs:unique>
<xs:keyref name="itemLink" refer="itemKey"><xs:selector xpath="link"/><xs:field xpath="@code"/></xs:keyref>
</xs:element></xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

struct Rows {
    prefix: Vec<u8>,
    row: Vec<u8>,
    suffix: Vec<u8>,
    count: usize,
    position: usize,
    invalid: bool,
}

struct IndexedRows {
    next: usize,
    count: usize,
    pending: Vec<u8>,
    offset: usize,
    suffix_written: bool,
}

impl Read for IndexedRows {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.offset == self.pending.len() {
            self.pending = if self.next < self.count {
                let row = format!("<item code=\"{}\"/>", self.next);
                self.next += 1;
                row.into_bytes()
            } else if !self.suffix_written {
                self.suffix_written = true;
                b"</section></root>".to_vec()
            } else {
                return Ok(0);
            };
            self.offset = 0;
        }
        let n = buf.len().min(self.pending.len() - self.offset);
        buf[..n].copy_from_slice(&self.pending[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}

impl Read for Rows {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let prefix_end = self.prefix.len();
        let row_end = prefix_end + self.row.len() * self.count;
        let total = row_end + self.suffix.len();
        let n = buf.len().min(total - self.position);
        for (i, byte) in buf[..n].iter_mut().enumerate() {
            let at = self.position + i;
            *byte = if at < prefix_end {
                self.prefix[at]
            } else if at < row_end {
                let row_offset = at - prefix_end;
                if self.invalid && row_offset / self.row.len() + 1 == self.count {
                    b"<code>ab-12</code>"[row_offset % self.row.len()]
                } else {
                    self.row[row_offset % self.row.len()]
                }
            } else {
                self.suffix[at - row_end]
            };
        }
        self.position += n;
        Ok(n)
    }
}

fn peak_rss() -> usize {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<usize>()
        .unwrap()
}

fn main() {
    let mut args = env::args().skip(1).filter(|arg| arg != "--bench");
    let Some(shape) = args.next() else {
        eprintln!("local RSS benchmark: pass repeated|indexed, row count, 0|1");
        return;
    };
    let count: usize = args.next().expect("row count").parse().unwrap();
    assert!(count > 0, "row count must be positive");
    let invalid = match args.next().expect("0 or 1").as_str() {
        "0" => false,
        "1" => true,
        other => panic!("invalid acceptance control: {other}"),
    };
    assert!(args.next().is_none());
    let (schema, prefix, row, suffix) = match shape.as_str() {
        "repeated" => (
            REPEATED,
            b"<data batch=\"1\">".to_vec(),
            b"<code>AB-12</code>".to_vec(),
            b"</data>".to_vec(),
        ),
        "indexed" => (
            INDEXED,
            format!(
                "<root><section><link code=\"{}\"/>",
                count + usize::from(invalid) - 1
            )
            .into_bytes(),
            b"<item code=\"1\"/>".to_vec(),
            b"</section></root>".to_vec(),
        ),
        _ => panic!("unknown shape: {shape}"),
    };
    let step = Document::parse(StringEventReader::from_str(schema))
        .map_err(CompilationError::from)
        .and_then(SchemaForStreaming::compile)
        .unwrap();
    let CompilationStep::Complete(streamable) = step else {
        panic!("benchmark schema has no references");
    };
    let baseline = peak_rss();
    let started = Instant::now();
    let result = if shape == "indexed" {
        streamable.collect_reader(&mut IoEventReader::from_reader(IndexedRows {
            next: 0,
            count,
            pending: prefix,
            offset: 0,
            suffix_written: false,
        }))
    } else {
        streamable.collect_reader(&mut IoEventReader::from_reader(Rows {
            prefix,
            row,
            suffix,
            count,
            position: 0,
            invalid,
        }))
    };
    assert_eq!(result.is_err(), invalid, "{result:?}");
    println!(
        "shape={shape} rows={count} invalid={invalid} elapsed_ms={:.3} rss_baseline_kib={baseline} rss_peak_kib={}",
        started.elapsed().as_secs_f64() * 1_000.,
        peak_rss()
    );
}

#[path = "../../tests/xsd/support/reader.rs"]
mod xsd_reader;
use xsd_reader::ValidateReader as _;
