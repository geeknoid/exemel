fn utf16(le: bool) -> Vec<u8> {
    let s = document();
    let bom: [u8; 2] = if le { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
    let mut out = bom.to_vec();
    for unit in s.encode_utf16() {
        out.extend_from_slice(&if le {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        });
    }
    out
}

// A document whose content includes bytes in the 0x80..=0xFF range, encoded as single bytes in the
// declared legacy encoding.
fn legacy_single_byte(declared: &str) -> Vec<u8> {
    let mut s = format!("<?xml version=\"1.0\" encoding=\"{declared}\"?><root>");
    for i in 0..500u32 {
        // U+00E9 (é), U+00FC (ü): representable in one byte in Latin-1 / Windows-1252.
        s.push_str(&format!("<item>caf\u{e9} m\u{fc}ller {i}</item>"));
    }
    s.push_str("</root>");
    s.chars().map(|c| c as u8).collect()
}

// A document declared US-ASCII, which takes the reader's own ASCII decoder.
fn ascii_document() -> Vec<u8> {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"US-ASCII\"?><root>");
    for i in 0..500 {
        s.push_str(&format!("<item>cafe muller {i}</item>"));
    }
    s.push_str("</root>");
    s.into_bytes()
}

// A document encoded through `encoding_rs`'s general (non-fast-path) decoder, distinct from the
// built-in Latin-1/Windows-1252 fast decoders: Shift_JIS, entirely ASCII-range content so every
// declared encoding round-trips losslessly.
fn shift_jis_document() -> Vec<u8> {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"Shift_JIS\"?><root>");
    for i in 0..500 {
        s.push_str(&format!("<item>value {i}</item>"));
    }
    s.push_str("</root>");
    let (bytes, _, had_errors) = SHIFT_JIS.encode(&s);
    assert!(!had_errors, "ASCII-only content must round-trip losslessly");
    bytes.into_owned()
}

// Decode and parse each non-UTF-8 input family through the production `ByteReader` decoder.
consuming_benchmark!(
    TRANSCODE_AND_PARSE,
    register_case_transcode_and_parse,
    READER_GROUP,
    "transcode_and_parse",
    [
        utf16le(utf16(true)),
        utf16be(utf16(false)),
        latin1(legacy_single_byte("ISO-8859-1")),
        us_ascii(ascii_document()),
        windows1252(legacy_single_byte("windows-1252")),
        shift_jis(shift_jis_document()),
    ],
    fn transcode_and_parse(bytes: Vec<u8>) -> usize {
        fn count<B: AsRef<[u8]>>(mut items: ReaderItems<'_, B>, n: &mut usize) {
            while let Some(item) = items.next_item() {
                match item.unwrap() {
                    ReaderItem::Event(event) => {
                        if matches!(event.kind(), XmlEvent::StartElement { .. }) {
                            *n += 1;
                        }
                    }
                    ReaderItem::Resource(request) => request.unavailable(),
                }
            }
        }
        let mut reader = ByteReader::new();
        let mut n = 0;
        count(reader.push(black_box(&bytes)).unwrap(), &mut n);
        count(reader.finish().unwrap(), &mut n);
        n
    }
);
