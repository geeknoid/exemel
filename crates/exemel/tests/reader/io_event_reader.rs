//! `IoEventReader`: bounded-memory incremental reading over `io::Read` sources and files.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    clippy::format_push_string,
    reason = "test code"
)]

use crate::owned_events::{OwnedEvent, OwnedEvents};
use std::error::Error;
use std::fmt;

use crate::support::contract::{
    EXTERNAL_INPUTS, MALFORMED_INPUTS, METADATA_INPUT, assert_metadata, drain, failure,
    requesting_resources, text,
};
use crate::support::error_kind::ErrorKind;
use crate::support::events::display_name;
use core::ptr;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::model::{EventKind, EventKind as XmlEvent, QName, XmlEvent as Event, XmlSpace};
use exemel::stream::ReaderItem;
use exemel::stream::adapters::{EventReader, IoEventReader, StringEventReader};
use exemel::stream::{DtdPolicy, ReaderOptions};
use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::rc::Rc;

#[test]
fn standard_api_io_reader_returns_source_after_success_and_failure() {
    for (xml, valid) in [("<v>ok</v>", true), ("<v>", false)] {
        let source = io::Cursor::new(xml.as_bytes().to_vec());
        let mut reader = IoEventReader::from_reader(source);
        let mut failed = false;
        while let Some(event) = reader.next_event() {
            if event.is_err() {
                failed = true;
                break;
            }
        }
        assert_eq!(!failed, valid);
        let recovered = reader.into_inner();
        assert_eq!(recovered.get_ref().as_slice(), xml.as_bytes());
        assert_eq!(recovered.position(), xml.len() as u64);
    }
}

#[test]
fn retained_io_values_survive_refill_compaction_and_reader_drop() {
    use std::borrow::Cow;

    let first = "a".repeat(20_000);
    let second = "b".repeat(20_000);
    let xml = format!("<r><n a='first'>{first}</n><n a='second'>{second}</n></r>");
    let mut texts: Vec<Cow<'static, str>> = Vec::new();
    let mut attributes: Vec<Cow<'static, str>> = Vec::new();
    {
        let mut reader = IoEventReader::from_reader(io::Cursor::new(xml.as_bytes()));
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            if let Some(text) = event.text_cow() {
                assert!(matches!(&text, Cow::Owned(_)));
                texts.push(text);
            }
            if let Some(value) = event.attribute_cow(None, "a") {
                assert!(matches!(&value, Cow::Owned(_)));
                attributes.push(value);
            }
        }
    }
    assert_eq!(texts.concat(), first + &second);
    assert_eq!(attributes, ["first", "second"]);
}

#[test]
fn file_constructors_open_streams_and_apply_reader_options() {
    use std::path::Path;

    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dom/data/read_only_parse_file.xml");
    let mut reader = IoEventReader::from_file(&path).unwrap();
    let mut saw_root = false;
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), XmlEvent::StartElement { .. }) {
            saw_root = true;
        }
    }
    assert!(saw_root);
    let mut limited = IoEventReader::from_file_with_options(
        &path,
        &ReaderOptions::default().with_max_document_size(1),
    )
    .unwrap();
    let mut rejected = false;
    while let Some(event) = limited.next_event() {
        if event.is_err() {
            rejected = true;
            break;
        }
    }
    assert!(rejected);
    let error = IoEventReader::from_file(path.with_extension("missing")).unwrap_err();
    assert!(error.is_io_error());
    assert!(!error.is_invalid_encoding());
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::NotFound));
    let source = Error::source(&error).unwrap();
    assert_eq!(
        source.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::NotFound
    );
}

#[derive(Debug)]
struct SourceFailure;

impl fmt::Display for SourceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("source failure")
    }
}

impl Error for SourceFailure {}

#[test]
fn failures_are_retained_and_never_read_past_the_first_error() {
    use std::error::Error as _;

    struct ErrorThenData {
        calls: Rc<Cell<usize>>,
    }
    impl io::Read for ErrorThenData {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let calls = self.calls.get();
            self.calls.set(calls + 1);
            if calls == 0 {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    SourceFailure,
                ))
            } else {
                buf[..4].copy_from_slice(b"<r/>");
                Ok(4)
            }
        }
    }
    let calls = Rc::new(Cell::new(0));
    let mut reader = IoEventReader::from_reader(ErrorThenData {
        calls: Rc::clone(&calls),
    });
    let error = reader.next_event().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
    let original = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert!(
        original
            .get_ref()
            .unwrap()
            .downcast_ref::<SourceFailure>()
            .is_some()
    );
    assert_eq!(reader.failure(), Some(&error));
    assert!(ptr::eq(
        error.source().unwrap(),
        error.clone().source().unwrap()
    ));
    for _ in 0..3 {
        assert!(reader.next_event().is_none());
        assert_eq!(reader.failure(), Some(&error));
    }
    assert_eq!(calls.get(), 1);
}

#[test]
fn parser_decoder_and_clean_end_states_are_fused() {
    for (bytes, expected) in [
        (&b"<r></wrong>"[..], Some(ErrorCategory::InvalidInput)),
        (&b"<r>\xff</r>"[..], Some(ErrorCategory::InvalidInput)),
        (&b"<r>\xf0\x9f"[..], Some(ErrorCategory::InvalidInput)),
        (&b"<r/>"[..], None),
    ] {
        let source = ObservingChunkyRead::new(bytes.to_vec(), 1);
        let consumed = Rc::clone(&source.consumed);
        let mut reader = IoEventReader::from_reader(source);
        let mut failure = None;
        while let Some(event) = reader.next_event() {
            if let Err(error) = event {
                failure = Some(error);
                break;
            }
        }
        assert_eq!(failure.as_ref().map(exemel::Error::category), expected);
        assert_eq!(reader.failure(), failure.as_ref());
        let at_end = consumed.get();
        for _ in 0..3 {
            assert!(reader.next_event().is_none());
        }
        assert_eq!(consumed.get(), at_end);
    }
}

#[test]
fn source_failures_report_the_decoded_end_after_compaction() {
    let prefix = format!("<r>\né\r\n{}", "a".repeat(20 * 1024));
    let source = io::Cursor::new(prefix.as_bytes()).chain(crate::io_failure::FailingRead(
        io::ErrorKind::PermissionDenied,
    ));
    let mut reader = IoEventReader::from_reader(source);
    let mut failure = None;
    while let Some(event) = reader.next_event() {
        if let Err(error) = event {
            failure = Some(error);
            break;
        }
    }
    let error = failure.expect("the source failure must be reported");
    assert!(error.is_io_error());
    assert_eq!(
        error.position(),
        Position::new(prefix.len(), 3, 20 * 1024 + 1)
    );
    assert!(reader.next_event().is_none());
}

#[test]
fn source_read_failures_are_not_encoding_failures() {
    let error = IoEventReader::from_reader(crate::io_failure::FailingRead(
        io::ErrorKind::PermissionDenied,
    ))
    .next_event()
    .unwrap()
    .unwrap_err();
    assert!(error.is_io_error());
    assert!(!error.is_invalid_encoding());
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::PermissionDenied));
}

/// A `Read` source that hands out at most `chunk` bytes per call, to exercise the incremental
/// refill / UTF-8-stitching / buffer-compaction paths.
struct ChunkyRead<'a> {
    data: &'a [u8],
    pos: usize,
    chunk: usize,
}

impl io::Read for ChunkyRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = &self.data[self.pos..];
        let n = remaining.len().min(self.chunk).min(buf.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        self.pos += n;
        Ok(n)
    }
}

/// A chunked source whose progress remains observable after the reader takes ownership of it.
struct ObservingChunkyRead {
    data: Vec<u8>,
    pos: usize,
    chunk: usize,
    consumed: Rc<Cell<usize>>,
}

impl ObservingChunkyRead {
    fn new(data: Vec<u8>, chunk: usize) -> Self {
        Self {
            data,
            pos: 0,
            chunk,
            consumed: Rc::new(Cell::new(0)),
        }
    }
}

impl io::Read for ObservingChunkyRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (self.data.len() - self.pos).min(self.chunk).min(buf.len());
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        self.consumed.set(self.pos);
        Ok(n)
    }
}

/// A compact textual signature of an event stream, independent of the interner.
fn sig(ev: &Event<'_, '_>) -> String {
    match ev.kind() {
        XmlEvent::StartElement { name, .. } => format!("<{}", name.local),
        XmlEvent::EndElement { name, .. } => format!("</{}", name.local),
        XmlEvent::Text(t) => format!("t:{t}"),
        XmlEvent::CData(t) => format!("c:{t}"),
        XmlEvent::Comment(t) => format!("!:{t}"),
        _ => String::new(),
    }
}

#[test]
fn matches_the_buffered_reader_over_a_chunky_source() {
    let xml = "<r a='1' b='2'>hello<c/><!--x--><![CDATA[<z>]]>tail</r>";

    // Reference: the fully-buffered sync reader.
    let mut expected = Vec::new();
    let mut b = StringEventReader::from_str(xml);
    while let Some(ev) = b.next_event() {
        let ev = ev.unwrap();
        let s = sig(&ev);
        if !s.is_empty() {
            expected.push(s);
        }
    }

    // The incremental reader, fed 3 bytes at a time.
    let mut got = Vec::new();
    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: xml.as_bytes(),
        pos: 0,
        chunk: 3,
    });
    while let Some(ev) = r.next_event() {
        let ev = ev.unwrap();
        let s = sig(&ev);
        if !s.is_empty() {
            got.push(s);
        }
    }

    assert_eq!(got, expected);
}

#[test]
fn xml_space_reflects_preserve_scope() {
    let mut reader = IoEventReader::from_reader(io::Cursor::new(
        br#"<r><c xml:space="preserve"> keep </c></r>"#.to_vec(),
    ));

    loop {
        let event = reader.next_event().expect("preserve element").unwrap();
        let preserve =
            matches!(event.kind(), XmlEvent::StartElement { name, .. } if name.local == "c");
        drop(event);
        if preserve {
            assert_eq!(reader.xml_space(), XmlSpace::Preserve);
            break;
        }
    }
}

#[test]
fn parser_errors_surface_from_incremental_reader() {
    let mut r = IoEventReader::from_reader(io::Cursor::new(b"<r></x>".to_vec()));
    assert!(r.next_event().expect("document start").is_ok());
    assert!(r.next_event().expect("element start").is_ok());
    let err = r
        .next_event()
        .expect("mismatched end tag")
        .expect_err("must report parser error");
    assert!(err.is_mismatched_end_tag());
}

#[test]
fn streams_large_input_in_bounded_memory() {
    // Large enough to force many refills and buffer compactions.
    let mut xml = String::from("<root>");
    for i in 0..5000 {
        xml.push_str(&format!("<item id='{i}'>value{i}</item>"));
    }
    xml.push_str("</root>");

    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: xml.as_bytes(),
        pos: 0,
        chunk: 7,
    });
    let mut starts = 0_usize;
    let mut ends = 0_usize;
    while let Some(ev) = r.next_event() {
        match ev.unwrap().kind() {
            XmlEvent::StartElement { .. } => starts += 1,
            XmlEvent::EndElement { .. } => ends += 1,
            _ => {}
        }
    }
    assert_eq!(starts, 5001); // root + 5000 items
    assert_eq!(ends, 5001);
}

fn utf16le(s: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn collect_text_from_bytes(bytes: &[u8], chunk: usize) -> String {
    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: bytes,
        pos: 0,
        chunk,
    });
    let mut out = String::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::Text(t) = ev.unwrap().kind() {
            out.push_str(t);
        }
    }
    out
}

#[test]
fn decodes_incremental_utf16_input() {
    let bytes = utf16le("<r>é</r>");
    assert_eq!(collect_text_from_bytes(&bytes, 3), "é");
}

#[test]
fn decodes_declared_legacy_encoding_input() {
    let bytes = b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><r>\xE9</r>";
    assert_eq!(collect_text_from_bytes(bytes, 5), "é");
}

#[test]
fn exact_declaration_limit_tolerates_split_terminator_across_byte_and_io_readers() {
    use exemel::stream::{ByteReader, ReaderOptions};

    let xml = b"<?xml version='1.0'?><r/>";
    let limit = " version='1.0'".len();
    let options = ReaderOptions::new().with_max_text_len(limit);
    let tighter = ReaderOptions::new().with_max_text_len(limit - 1);

    for split in 1..xml.len() {
        let mut reader = ByteReader::with_options(&options);
        let mut saw_root = false;
        for chunk in [&xml[..split], &xml[split..]] {
            let mut items = reader.push(chunk).unwrap();
            while let Some(item) = items.next_item() {
                if let ReaderItem::Event(ev) = item.unwrap()
                    && let XmlEvent::StartElement { name, .. } = ev.kind()
                {
                    assert_eq!(name.local, "r");
                    saw_root = true;
                }
            }
        }
        let mut items = reader.finish().unwrap();
        while let Some(item) = items.next_item() {
            if let ReaderItem::Event(ev) = item.unwrap()
                && let XmlEvent::StartElement { name, .. } = ev.kind()
            {
                assert_eq!(name.local, "r");
                saw_root = true;
            }
        }
        assert!(saw_root, "ByteReader missed root at split {split}");

        let mut io_reader = IoEventReader::from_reader_with_options(
            ChunkyRead {
                data: xml,
                pos: 0,
                chunk: split,
            },
            &options,
        );
        let mut io_saw_root = false;
        while let Some(ev) = io_reader.next_event() {
            if let XmlEvent::StartElement { name, .. } = ev.unwrap().kind() {
                assert_eq!(name.local, "r");
                io_saw_root = true;
            }
        }
        assert!(io_saw_root, "IoEventReader missed root at split {split}");
    }

    // One byte tighter must still fail as a resource limit when split right at `?`.
    let split_at = xml.len() - "><r/>".len();
    let mut reader = ByteReader::with_options(&tighter);
    let mut byte_err = None;
    for chunk in [&xml[..split_at], &xml[split_at..]] {
        match reader.push(chunk) {
            Ok(mut items) => {
                while let Some(item) = items.next_item() {
                    if let Err(e) = item {
                        byte_err = Some(e);
                        break;
                    }
                }
            }
            Err(e) => {
                byte_err = Some(e);
                break;
            }
        }
        if byte_err.is_some() {
            break;
        }
    }
    assert_eq!(
        byte_err
            .expect("limit - 1 must reject declaration")
            .category(),
        ErrorCategory::ResourceLimit
    );

    let mut io_reader = IoEventReader::from_reader_with_options(
        ChunkyRead {
            data: xml,
            pos: 0,
            chunk: split_at,
        },
        &tighter,
    );
    let mut io_err = None;
    while let Some(ev) = io_reader.next_event() {
        if let Err(e) = ev {
            io_err = Some(e);
            break;
        }
    }
    assert_eq!(
        io_err
            .expect("limit - 1 must reject declaration")
            .category(),
        ErrorCategory::ResourceLimit
    );
}

/// The incremental decoder must emit a record before it has received the tail of the stream. This
/// exercises byte boundaries through both multi-byte Unicode encodings and a declaration-selected
/// legacy encoding rather than merely proving that the completed document parses.
#[test]
fn non_utf8_and_utf8_streams_deliver_the_first_record_before_eof() {
    fn assert_first_record_before_eof(label: &str, bytes: Vec<u8>) {
        let total = bytes.len();
        let source = ObservingChunkyRead::new(bytes, 3);
        let consumed = Rc::clone(&source.consumed);
        let mut reader = IoEventReader::from_reader(source);

        loop {
            let event = reader
                .next_event()
                .unwrap_or_else(|| panic!("{label} reached EOF before the first record"))
                .unwrap_or_else(|error| panic!("{label} failed before the first record: {error}"));
            if let XmlEvent::StartElement { name, .. } = event.kind()
                && name.local == "record"
            {
                assert!(
                    consumed.get() < total,
                    "{label} buffered the complete source before delivering the first record"
                );
                return;
            }
        }
    }

    let tail = "<record>later</record>".repeat(2_000);
    assert_first_record_before_eof(
        "utf8",
        format!("<root><record>first</record>{tail}</root>").into_bytes(),
    );
    assert_first_record_before_eof(
        "utf16le",
        utf16le(&format!("<root><record>first</record>{tail}</root>")),
    );

    let mut legacy = b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><root><record>caf".to_vec();
    legacy.push(0xE9);
    legacy.extend_from_slice(b"</record>");
    legacy.extend_from_slice(tail.as_bytes());
    legacy.extend_from_slice(b"</root>");
    assert_first_record_before_eof("windows-1252", legacy);
}

#[test]
fn incremental_non_utf8_decoder_preserves_bom_and_malformed_input_errors() {
    let inconsistent_utf8_bom = b"\xEF\xBB\xBF<?xml version=\"1.0\" encoding=\"UTF-16\"?><r/>";
    assert_eq!(
        first_error_from_bytes(inconsistent_utf8_bom, 1),
        ErrorKind::InvalidEncoding
    );

    let mut inconsistent_bom = utf16le(r#"<?xml version="1.0" encoding="UTF-8"?><r/>"#);
    assert_eq!(
        first_error_from_bytes(&inconsistent_bom, 1),
        ErrorKind::InvalidEncoding
    );

    let malformed_shift_jis = b"<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><r>\x82".to_vec();
    assert_eq!(
        first_error_from_bytes(&malformed_shift_jis, 1),
        ErrorKind::InvalidEncoding
    );

    inconsistent_bom.truncate(3);
    assert_eq!(
        first_error_from_bytes(&inconsistent_bom, 1),
        ErrorKind::InvalidEncoding
    );
}

#[test]
fn utf8_bom_input_exposes_text_and_declaration_metadata() {
    let doc = b"\xEF\xBB\xBF<!DOCTYPE r [<!ATTLIST r id ID #IMPLIED lang CDATA \"en\">]><r id='x'><c xml:space='preserve'>t</c></r>";
    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: doc,
        pos: 0,
        chunk: 3,
    });
    let mut saw_text = false;
    while let Some(ev) = r.next_event() {
        if let XmlEvent::Text(t) = ev.unwrap().kind() {
            saw_text = t == "t";
        }
        let _ = r.xml_space();
    }
    assert!(saw_text);
    assert!(r.declared_id_attributes().next().is_some());
    assert!(r.attribute_defaults().next().is_some());
}

fn first_error_from_bytes(bytes: &[u8], chunk: usize) -> ErrorKind {
    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: bytes,
        pos: 0,
        chunk,
    });
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return ErrorKind::from(&e),
            None => panic!("expected an error"),
        }
    }
}

#[test]
fn invalid_utf8_edges_are_reported() {
    assert_eq!(
        first_error_from_bytes(&[0xF0], 1),
        ErrorKind::InvalidEncoding
    );
    assert_eq!(
        first_error_from_bytes(b"<r>\xF0\x28</r>", 32),
        ErrorKind::InvalidEncoding
    );
}

#[test]
fn pull_iteration_forwards_streamed_events() {
    let xml = r#"<r xmlns:p="u" a="1">t<![CDATA[c]]><!--m--><?pi d?></r>"#;
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Parse);
    let mut r = IoEventReader::from_reader_with_options(
        ChunkyRead {
            data: xml.as_bytes(),
            pos: 0,
            chunk: 2,
        },
        &opts,
    );
    let mut events = Vec::new();
    while let Some(event) = r.next_event() {
        match event.unwrap().kind() {
            XmlEvent::StartElement {
                name,
                attributes,
                namespaces,
                ..
            } => {
                events.push(format!(
                    "start:{}:{}:{}",
                    QName {
                        prefix: name.prefix,
                        local: name.local
                    },
                    attributes.len(),
                    namespaces.len()
                ));
            }
            XmlEvent::CData(text) => events.push(format!("cdata:{text}")),
            XmlEvent::ProcessingInstruction { target, data } => {
                events.push(format!("pi:{target}:{data}"));
            }
            _ => {}
        }
    }
    assert_eq!(events, ["start:r:1:1", "cdata:c", "pi:pi:d"]);
}

/// The absolute byte offset a fully-buffered parse reports for the first error. This is the oracle
/// for the streaming cases below: `StringEventReader::from_str` sees the whole document at once, so its
/// `base_offset` is permanently zero and its offsets are absolute by construction.
fn buffered_error_offset(xml: &str) -> usize {
    let mut r = StringEventReader::from_str(xml);
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return e.position().byte_offset,
            None => panic!("expected an error"),
        }
    }
}

/// The same, streamed in small chunks so the buffer is compacted before the fault is reached.
fn streamed_error_offset(xml: &str, chunk: usize) -> usize {
    let mut r = IoEventReader::from_reader(ChunkyRead {
        data: xml.as_bytes(),
        pos: 0,
        chunk,
    });
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return e.position().byte_offset,
            None => panic!("expected an error"),
        }
    }
}

/// Every position assertion elsewhere runs over `StringEventReader::from_str`, where `base_offset` is
/// permanently zero, so the compaction arithmetic that rebases offsets when the front of the buffer
/// is dropped is executed but never checked. A reported offset that points into the compacted
/// buffer window instead of the document is the worst kind of diagnostic: confidently wrong.
///
/// The buffered parse is the oracle rather than a hand-computed constant, so the test states the
/// property that matters — streaming and buffered parses describe the same document identically —
/// without pinning which byte of the fault the parser chooses to blame.
#[test]
fn streamed_error_offsets_survive_buffer_compaction() {
    // Well past the 16 KiB compaction threshold, so the fault lands after at least one compaction.
    let mut xml = String::from("<r>");
    while xml.len() < 64 * 1024 {
        xml.push_str("<i>text</i>");
    }
    let fault_offset = xml.len();
    xml.push_str("</wrong></r>");

    let expected = buffered_error_offset(&xml);
    assert!(
        expected >= fault_offset,
        "the fault must sit past the compaction point, or this proves nothing"
    );

    // Several chunk sizes, since compaction boundaries fall differently in each.
    for chunk in [1, 7, 4096, 64 * 1024] {
        assert_eq!(
            streamed_error_offset(&xml, chunk),
            expected,
            "streamed offset diverged from the buffered parse at chunk size {chunk}"
        );
    }
}

/// Entity expansion parses the replacement text with `base_offset` temporarily reset to zero, then
/// restores it. If the restore is dropped, offsets after the entity collapse toward the start of
/// the document — and a fault inside the entity must not report a document-absolute offset either.
#[test]
fn streamed_error_offsets_survive_entity_expansion_after_compaction() {
    let mut xml = String::from("<!DOCTYPE r [<!ENTITY e \"expanded\">]><r>");
    while xml.len() < 64 * 1024 {
        xml.push_str("<i>&e;</i>");
    }
    let fault_offset = xml.len();
    xml.push_str("</wrong></r>");

    let expected = buffered_error_offset(&xml);
    assert!(expected >= fault_offset);

    for chunk in [1, 7, 4096] {
        assert_eq!(
            streamed_error_offset(&xml, chunk),
            expected,
            "streamed offset diverged after entity expansion at chunk size {chunk}"
        );
    }
}

/// An error's line and column must be the same however much of the document has been discarded.
///
/// This reader only compacts once the consumed prefix passes a threshold, so between compactions
/// its line/column base sits *ahead* of the start of the buffer — the case the whole-document
/// reader (base always at zero) and the push reader driven with an immediate release (base always
/// at the start of what is left) both miss. The document is deliberately larger than the
/// threshold so several compactions happen before the error.
#[test]
fn error_positions_are_unaffected_by_how_much_input_has_been_discarded() {
    let mut doc = String::from("<catalog>\n");
    for i in 0..40_000 {
        doc.push_str(&format!("<item id=\"{i}\">value {i}</item>\r\n"));
    }
    doc.push_str("</wrong>");

    let mut whole = StringEventReader::from_str(&doc);
    let expected = loop {
        match whole.next_event() {
            Some(Err(e)) => break e.position(),
            Some(Ok(_)) => {}
            None => panic!("the document ends with a mismatched end tag"),
        }
    };
    assert_eq!(expected.line, 40_002);

    let mut streaming = IoEventReader::from_reader(io::Cursor::new(doc.into_bytes()));
    let actual = loop {
        match streaming.next_event() {
            Some(Err(e)) => break e.position(),
            Some(Ok(_)) => {}
            None => panic!("the streaming reader missed the mismatched end tag"),
        }
    };
    assert_eq!(actual, expected);
}

/// An illegal character reports the same line and column after the reader has dropped the
/// consumed front of its buffer, whether the check runs as a read arrives or as an event is parsed.
#[test]
fn illegal_character_positions_survive_buffer_compaction() {
    fn first_error(mut events: impl FnMut() -> Option<exemel::Result<()>>) -> Position {
        loop {
            match events() {
                Some(Err(e)) => break e.position(),
                Some(Ok(())) => {}
                None => panic!("the illegal character was not reported"),
            }
        }
    }

    let mut doc = String::from("<r>\n");
    for i in 0..6_000 {
        doc.push_str(&format!("<i>line {i} \u{e9}</i>\r\n"));
    }
    doc.push_str("<i>bad \u{e9}\u{1}</i></r>");

    let mut whole = StringEventReader::from_str(&doc);
    let expected = first_error(|| whole.next_event().map(|event| event.map(drop)));
    assert_eq!((expected.line, expected.column), (6_002, 9));
    assert!(expected.byte_offset > 16 * 1024 + 64 * 1024);

    let mut cursor = IoEventReader::from_reader(io::Cursor::new(doc.as_bytes()));
    let actual = first_error(|| cursor.next_event().map(|event| event.map(drop)));
    assert_eq!(actual, expected, "io::Cursor");
    for chunk in [1_000, 8_192] {
        let mut chunked = IoEventReader::from_reader(ChunkyRead {
            data: doc.as_bytes(),
            pos: 0,
            chunk,
        });
        let actual = first_error(|| chunked.next_event().map(|event| event.map(drop)));
        assert_eq!(actual, expected, "chunk {chunk}");
    }
}

struct Segments<'a> {
    bytes: &'a [u8],
    size: usize,
    reads: Rc<Cell<usize>>,
    interrupted: bool,
    fail_at_end: bool,
}

impl Read for Segments<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reads.set(self.reads.get() + 1);
        if self.interrupted {
            self.interrupted = false;
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.bytes.is_empty() && self.fail_at_end {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "sentinel read error",
            ));
        }
        let count = self.size.min(self.bytes.len()).min(buf.len());
        buf[..count].copy_from_slice(&self.bytes[..count]);
        self.bytes = &self.bytes[count..];
        Ok(count)
    }
}

fn segments(bytes: &[u8], size: usize) -> Segments<'_> {
    Segments {
        bytes,
        size,
        reads: Rc::new(Cell::new(0)),
        interrupted: false,
        fail_at_end: false,
    }
}

struct Fixture {
    path: PathBuf,
    _directory: crate::scratch_dir::ScratchDir,
}

impl Fixture {
    fn new(bytes: &[u8]) -> Self {
        let directory = crate::scratch_dir::ScratchDir::new();
        let path = directory.path().join("input.xml");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(bytes).unwrap();
        Self {
            path,
            _directory: directory,
        }
    }
}

#[test]
fn constructor_does_not_read_and_early_drop_leaves_input_unread() {
    let source = segments(b"<r/>invalid trailing input", 1);
    let reads = Rc::clone(&source.reads);
    let mut events: IoEventReader<_> = IoEventReader::from_reader(source);
    assert_eq!(reads.get(), 0);
    loop {
        if matches!(
            events.next_event().unwrap().unwrap().kind(),
            XmlEvent::EndElement { .. }
        ) {
            break;
        }
    }
    let before_drop = reads.get();
    assert_eq!(before_drop, b"<r/>".len());
    drop(events);
    assert_eq!(reads.get(), before_drop);
}

#[test]
fn explicit_snapshots_outlive_source() {
    let retained = {
        let input = String::from("<root a='value'>café<child/></root>");
        let mut events = IoEventReader::from_reader(segments(input.as_bytes(), 1));
        let mut retained = Vec::new();
        while let Some(event) = events.next_event() {
            let event = event.unwrap();
            if let XmlEvent::StartElement { name, .. } = event.kind() {
                assert!(["root", "child"].contains(&name.local));
            }
            retained.push(OwnedEvent::capture(&event));
        }
        assert!(events.next_event().is_none());
        assert!(events.next_event().is_none());
        OwnedEvents(retained)
    };
    let prepared = retained.prepare();
    let retained = prepared.events();
    let starts: Vec<_> = retained
        .iter()
        .filter_map(|event| match event.kind() {
            XmlEvent::StartElement { name, .. } => Some(display_name(name)),
            _ => None,
        })
        .collect();
    assert_eq!(starts, ["root", "child"]);
    let content: String = retained
        .iter()
        .filter_map(|event| match event.kind() {
            XmlEvent::Text(value) | XmlEvent::CData(value) => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(content, "café");
}

#[test]
fn split_encoded_input_decodes_including_utf16_and_utf8_boms() {
    let xml = "<?xml version='1.0'?><r>café 🌍</r>";
    let mut encodings = vec![
        xml.as_bytes().to_vec(),
        [b"\xef\xbb\xbf", xml.as_bytes()].concat(),
    ];
    for little in [true, false] {
        let mut bytes = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in xml.encode_utf16() {
            bytes.extend(if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        encodings.push(bytes);
    }
    for bytes in encodings {
        for size in [1, 2, 3, 7, 4096] {
            assert_eq!(
                text(IoEventReader::from_reader(segments(&bytes, size))),
                "café 🌍"
            );
        }
    }
}

#[test]
fn interrupted_read_is_retried() {
    let mut source = segments(b"<r>text</r>", 1);
    source.interrupted = true;
    let reads = Rc::clone(&source.reads);
    assert_eq!(text(IoEventReader::from_reader(source)), "text");
    assert_eq!(reads.get(), b"<r>text</r>".len() + 2);
}

#[test]
fn read_errors_preserve_category_and_original_source_once() {
    let mut source = segments(b"<r/>", 1);
    source.fail_at_end = true;
    let reads = Rc::clone(&source.reads);
    let mut events = IoEventReader::from_reader(source);
    let error = failure(&mut events);
    assert_eq!(error.category(), ErrorCategory::Io);
    let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(source.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(source.to_string(), "sentinel read error");
    let count = reads.get();
    assert!(events.next_event().is_none());
    assert_eq!(reads.get(), count);
}

#[test]
fn end_document_is_not_emitted_before_source_eof() {
    let source = segments(b"<r/>", 1);
    let reads = Rc::clone(&source.reads);
    let mut events = IoEventReader::from_reader(source);
    while let Some(event) = events.next_event() {
        if matches!(event.unwrap().kind(), XmlEvent::EndDocument) {
            assert_eq!(reads.get(), 5);
        }
    }
    assert_eq!(reads.get(), 5);
}

#[test]
fn dtd_validity_checks_run_at_document_completion() {
    let input =
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r ref IDREF #IMPLIED>]><r ref='missing'/>";
    failure(IoEventReader::from_reader_with_options(
        segments(input.as_bytes(), 1),
        &ReaderOptions::new().with_dtd(DtdPolicy::Validate),
    ));
}

#[test]
fn malformed_and_truncated_input_fail_once() {
    for input in MALFORMED_INPUTS {
        failure(IoEventReader::from_reader(segments(input.as_bytes(), 1)));
    }
    for bytes in [
        b"<r>\xc3".as_slice(),
        b"<r>\xff</r>",
        b"\xff\xfe<\0r\0/\0>\0\x00",
        b"\xff\xfe<\0r\0>\0\x00\xd8",
    ] {
        failure(IoEventReader::from_reader(segments(bytes, 1)));
    }
}

#[test]
fn external_resources_fail_without_a_handler_after_opt_in() {
    for input in EXTERNAL_INPUTS {
        for size in [1, 4096] {
            let error = failure(requesting_resources(IoEventReader::from_reader(segments(
                input.as_bytes(),
                size,
            ))));
            assert!(error.context().unwrap().contains("cannot supply one"));
        }
    }
}

#[test]
fn empty_entities_can_precede_split_markup() {
    let input = "<!DOCTYPE r [<!ENTITY e ''>]><r>&e;<child/></r>";
    assert_eq!(
        text(IoEventReader::from_reader(segments(input.as_bytes(), 1))),
        ""
    );
    {
        let mut reader = IoEventReader::from_reader(segments(input.as_bytes(), 1));
        let mut ended = false;
        while let Some(event) = reader.next_event() {
            ended |= matches!(event.unwrap().kind(), XmlEvent::EndDocument);
        }
        assert!(ended);
    }
}

#[test]
fn options_apply_limits_and_explicit_entity_events() {
    let input = "<!DOCTYPE r [<!ENTITY local 'expanded'><!ENTITY ext SYSTEM 'not-loaded.xml'>]><r>&local;&ext;</r>";
    let mut events = {
        let options = ReaderOptions::new().with_entity_references_as_events(true);
        IoEventReader::from_reader_with_options(segments(input.as_bytes(), 1), &options)
    };
    let mut references = Vec::new();
    while let Some(event) = events.next_event() {
        if let XmlEvent::EntityReference(name) = event.unwrap().kind() {
            references.push(name.to_owned());
        }
    }
    assert_eq!(references, ["local", "ext"]);
    for options in [
        ReaderOptions::new().with_max_document_size(3),
        ReaderOptions::new().with_max_depth(1),
        ReaderOptions::new().with_max_text_len(2),
    ] {
        assert_eq!(
            failure(IoEventReader::from_reader_with_options(
                segments(b"<r><child>long</child></r>", 1),
                &options
            ))
            .category(),
            ErrorCategory::ResourceLimit
        );
    }
    assert!(
        failure(IoEventReader::from_reader_with_options(
            input.as_bytes(),
            &ReaderOptions::hardened()
        ))
        .is_dtd_prohibited()
    );
    assert_eq!(
        text(IoEventReader::from_reader_with_options(
            b"<p:r/>".as_slice(),
            &ReaderOptions::new().with_namespaces(false)
        )),
        ""
    );
}

#[test]
fn metadata_uses_the_matching_interner() {
    assert_metadata!(IoEventReader::from_reader(segments(
        METADATA_INPUT.as_bytes(),
        1
    )));
}

#[test]
fn large_text_segments_preserve_content_across_buffer_compaction() {
    let expected = "café 🌍".repeat(20_000);
    let input = format!("<r>{expected}</r>");
    assert_eq!(
        text(IoEventReader::from_reader(segments(input.as_bytes(), 1024))),
        expected
    );
}

#[test]
fn file_open_errors_are_immediate_and_parse_errors_are_lazy() {
    let fixture = Fixture::new(b"<r/>trailing");
    let events: IoEventReader<io::BufReader<fs::File>> =
        IoEventReader::from_file(&fixture.path).unwrap();
    failure(events);
    let missing = fixture.path.with_extension("absent");
    let error = IoEventReader::from_file(&missing).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
    assert_eq!(
        error
            .source()
            .unwrap()
            .downcast_ref::<io::Error>()
            .unwrap()
            .kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn file_event_snapshots_survive_reader_and_file_drop() {
    let retained = {
        let fixture = Fixture::new(b"\xef\xbb\xbf<root>owned</root>");
        let mut events = IoEventReader::from_file(&fixture.path).unwrap();
        let mut retained = Vec::new();
        while let Some(event) = events.next_event() {
            retained.push(OwnedEvent::capture(&event.unwrap()));
        }
        OwnedEvents(retained)
    };
    let prepared = retained.prepare();
    let retained = prepared.events();
    let XmlEvent::StartElement { name, .. } = retained[1].kind() else {
        panic!("expected root");
    };
    assert_eq!(display_name(name), "root");
    let content: String = retained
        .iter()
        .filter_map(|event| match event.kind() {
            XmlEvent::Text(value) | XmlEvent::CData(value) => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(content, "owned");
}

#[test]
fn file_constructor_only_opens_and_decodes_utf16_during_iteration() {
    let fixture = Fixture::new(b"<old/>");
    let mut events = IoEventReader::from_file(&fixture.path).unwrap();
    let mut bytes = vec![0xff, 0xfe];
    for unit in "<new>café 🌍</new>".encode_utf16() {
        bytes.extend(unit.to_le_bytes());
    }
    fs::write(&fixture.path, bytes).unwrap();
    let mut content = String::new();
    let mut root = None;
    while let Some(event) = events.next_event() {
        match event.unwrap().kind() {
            XmlEvent::StartElement { name, .. } => {
                root = Some(display_name(name));
            }
            XmlEvent::Text(value) => content.push_str(value),
            _ => {}
        }
    }
    assert_eq!(root.as_deref(), Some("new"));
    assert_eq!(content, "café 🌍");
}

#[test]
fn file_options_and_external_requests_use_the_reader_policy() {
    let fixture = Fixture::new(b"<r><child/></r>");
    let events = {
        let options = ReaderOptions::new().with_max_depth(1);
        IoEventReader::from_file_with_options(&fixture.path, &options).unwrap()
    };
    assert!(failure(events).is_depth_limit_exceeded());
    for input in EXTERNAL_INPUTS {
        let fixture = Fixture::new(input.as_bytes());
        drain(IoEventReader::from_file(&fixture.path).unwrap());
        let error = failure(requesting_resources(
            IoEventReader::from_file_with_options(&fixture.path, &ReaderOptions::default())
                .unwrap(),
        ));
        assert!(error.context().unwrap().contains("cannot supply one"));
    }
}

#[test]
fn constructor_retries_interrupted_without_requesting_external_resources() {
    for input in EXTERNAL_INPUTS {
        let mut source = segments(input.as_bytes(), 1);
        source.interrupted = true;
        let mut reader = IoEventReader::from_reader(source);
        let mut ended = false;
        while let Some(event) = reader.next_event() {
            ended |= matches!(event.unwrap().kind(), XmlEvent::EndDocument);
        }
        assert!(ended);
    }
}

fn assert_depth_limit<'a>(reader: &mut impl EventReader<'a>) {
    loop {
        match reader
            .next_event()
            .expect("configured depth limit must fail")
        {
            Ok(_) => {}
            Err(error) => {
                assert!(error.is_depth_limit_exceeded(), "{error}");
                break;
            }
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn constructors_copy_short_lived_options() {
    use exemel::stream::adapters::IoEventReader;

    let mut source = {
        let options = ReaderOptions::new().with_max_depth(1);
        IoEventReader::from_reader_with_options(b"<r><child/></r>".as_slice(), &options)
    };
    assert_depth_limit(&mut source);

    let mut file = {
        let options = ReaderOptions::new().with_max_depth(1);
        IoEventReader::from_file_with_options(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/reader/data/corpus/valid-basic.xml"
            ),
            &options,
        )
        .expect("reader fixture opens")
    };
    assert_depth_limit(&mut file);
}

#[cfg(feature = "std")]
#[test]
fn next_event_detects_encoding_and_lends_events() {
    use exemel::stream::adapters::IoEventReader;

    let mut reader = IoEventReader::from_reader(b"\xff\xfe<\0r\0/\0>\0".as_slice());
    let first = reader
        .next_event()
        .expect("document")
        .expect("UTF-16 decodes");
    assert!(matches!(first.kind(), EventKind::StartDocument { .. }));
    drop(first);
    assert!(matches!(
        EventReader::next_event(&mut reader)
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartElement { empty: true, .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndElement { .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndDocument)
    ));
    assert!(reader.next_event().is_none());
    drop(reader);
}

#[test]
fn io_reader_named_constructors_match_file_constructor_configuration() {
    use crate::io_input::Input;
    use exemel::stream::ReaderOptions;

    use exemel::stream::adapters::IoEventReader;
    let mut source = Input::new("<r>text</r>");
    let mut reader = IoEventReader::from_reader(&mut source);
    let mut count = 0;
    while let Some(event) = reader.next_event() {
        event.unwrap();
        count += 1;
    }
    assert_eq!(count, 5);
    let mut reader = IoEventReader::from_reader_with_options(
        Input::new("<r><child/></r>"),
        &ReaderOptions::default().with_max_depth(1),
    );
    let mut failed = false;
    while let Some(event) = reader.next_event() {
        failed |= event.is_err();
    }
    assert!(failed);
}
