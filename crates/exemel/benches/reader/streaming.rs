fn pushed(
    document: StreamDocument,
    encoding: StreamEncoding,
    chunk: usize,
) -> (Vec<u8>, usize) {
    (encoded(document, encoding), chunk)
}

fn drain_items<B: AsRef<[u8]>>(mut operation: ReaderItems<'_, B>, consumer: &mut EventCounter) {
    while let Some(item) = operation.next_item() {
        match item.unwrap() {
            ReaderItem::Event(event) => consumer.push(&event),
            ReaderItem::Resource(request) => request.unavailable(),
        }
    }
}

/// Push `bytes` in `chunk`-sized slices, finish, and consume every event.
fn push_byte_reader(input: (Vec<u8>, usize)) -> usize {
    push_bytes(ByteReader::new(), input)
}

fn push_bytes(mut reader: ByteReader, input: (Vec<u8>, usize)) -> usize {
    let (bytes, chunk) = input;
    let bytes = black_box(bytes);
    let mut consumer = EventCounter::default();
    for piece in bytes.chunks(chunk) {
        drain_items(reader.push(piece).unwrap(), &mut consumer);
    }
    drain_items(reader.finish().unwrap(), &mut consumer);
    consumer.0
}

macro_rules! byte_reader_benchmark {
    ($identity:ident, $register:ident, $name:literal, $function:ident, $encoding:expr) => {
        consuming_benchmark!(
            $identity,
            $register,
            READER_GROUP,
            $name,
            [
                attributes_4k(pushed(StreamDocument::Attributes, $encoding, CHUNK_4K)),
                attributes_64k(pushed(StreamDocument::Attributes, $encoding, CHUNK_64K)),
                attributes_slice(pushed(StreamDocument::Attributes, $encoding, ONE_SLICE)),
                forwarding_4k(pushed(StreamDocument::Forwarding, $encoding, CHUNK_4K)),
                forwarding_64k(pushed(StreamDocument::Forwarding, $encoding, CHUNK_64K)),
                forwarding_slice(pushed(StreamDocument::Forwarding, $encoding, ONE_SLICE)),
                wide_4k(pushed(StreamDocument::Wide, $encoding, CHUNK_4K)),
                wide_64k(pushed(StreamDocument::Wide, $encoding, CHUNK_64K)),
                wide_slice(pushed(StreamDocument::Wide, $encoding, ONE_SLICE)),
                deep_4k(pushed(StreamDocument::Deep, $encoding, CHUNK_4K)),
                deep_64k(pushed(StreamDocument::Deep, $encoding, CHUNK_64K)),
                deep_slice(pushed(StreamDocument::Deep, $encoding, ONE_SLICE)),
                text_4k(pushed(StreamDocument::Text, $encoding, CHUNK_4K)),
                text_64k(pushed(StreamDocument::Text, $encoding, CHUNK_64K)),
                text_slice(pushed(StreamDocument::Text, $encoding, ONE_SLICE)),
                namespaces_4k(pushed(StreamDocument::Namespaces, $encoding, CHUNK_4K)),
                namespaces_64k(pushed(StreamDocument::Namespaces, $encoding, CHUNK_64K)),
                namespaces_slice(pushed(StreamDocument::Namespaces, $encoding, ONE_SLICE)),
            ],
            fn $function(input: (Vec<u8>, usize)) -> usize {
                push_byte_reader(input)
            }
        );
    };
}

byte_reader_benchmark!(
    PUSH_BYTE_READER_UTF8,
    register_case_push_byte_reader_utf8,
    "push_byte_reader_utf8",
    push_byte_reader_utf8,
    StreamEncoding::Utf8
);
byte_reader_benchmark!(
    PUSH_BYTE_READER_UTF16LE,
    register_case_push_byte_reader_utf16le,
    "push_byte_reader_utf16le",
    push_byte_reader_utf16le,
    StreamEncoding::Utf16Le
);
byte_reader_benchmark!(
    PUSH_BYTE_READER_LATIN1,
    register_case_push_byte_reader_latin1,
    "push_byte_reader_latin1",
    push_byte_reader_latin1,
    StreamEncoding::Latin1
);

// The decoded-text baseline for the byte-reader rows: UTF-8 and UTF-16LE decode to the same text.
consuming_benchmark!(
    READ_DECODED_TEXT,
    register_case_read_decoded_text,
    READER_GROUP,
    "read_decoded_text",
    [
        attributes_unicode(decoded_text(StreamDocument::Attributes, StreamEncoding::Utf8)),
        attributes_latin1(decoded_text(StreamDocument::Attributes, StreamEncoding::Latin1)),
        forwarding_unicode(decoded_text(StreamDocument::Forwarding, StreamEncoding::Utf8)),
        forwarding_latin1(decoded_text(StreamDocument::Forwarding, StreamEncoding::Latin1)),
        wide_unicode(decoded_text(StreamDocument::Wide, StreamEncoding::Utf8)),
        wide_latin1(decoded_text(StreamDocument::Wide, StreamEncoding::Latin1)),
        deep_unicode(decoded_text(StreamDocument::Deep, StreamEncoding::Utf8)),
        deep_latin1(decoded_text(StreamDocument::Deep, StreamEncoding::Latin1)),
        text_unicode(decoded_text(StreamDocument::Text, StreamEncoding::Utf8)),
        text_latin1(decoded_text(StreamDocument::Text, StreamEncoding::Latin1)),
        namespaces_unicode(decoded_text(StreamDocument::Namespaces, StreamEncoding::Utf8)),
        namespaces_latin1(decoded_text(StreamDocument::Namespaces, StreamEncoding::Latin1)),
    ],
    fn read_decoded_text(xml: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&xml));
        let mut consumer = EventCounter::default();
        while let Some(event) = reader.next_event() {
            consumer.push(&event.unwrap());
        }
        consumer.0
    }
);

consuming_benchmark!(
    READ_FILE,
    register_case_read_file,
    READER_GROUP,
    "read_file",
    [mib1(wide_file(1 << 20)), mib64(wide_file(64 << 20)),],
    fn read_file(path: PathBuf) -> usize {
        let mut reader = IoEventReader::from_file(black_box(&path)).unwrap();
        let mut consumer = EventCounter::default();
        while let Some(event) = reader.next_event() {
            consumer.push(&event.unwrap());
        }
        consumer.0
    }
);

// Recover mode on incremental input, paired with the same document read as complete text.
consuming_benchmark!(
    PUSH_BYTE_READER_RECOVER,
    register_case_push_byte_reader_recover,
    READER_GROUP,
    "push_byte_reader_recover",
    [wide_errors_64k((recover_document().into_bytes(), CHUNK_64K)),],
    fn push_byte_reader_recover(input: (Vec<u8>, usize)) -> usize {
        push_bytes(
            ByteReader::with_options(&ReaderOptions::default().with_recover(true)),
            input,
        )
    }
);

consuming_benchmark!(
    READ_RECOVER_TEXT,
    register_case_read_recover_text,
    READER_GROUP,
    "read_recover_text",
    [wide_errors(recover_document()),],
    fn read_recover_text(xml: String) -> usize {
        let mut reader = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_recover(true),
        );
        let mut consumer = EventCounter::default();
        while let Some(event) = reader.next_event() {
            consumer.push(&event.unwrap());
        }
        consumer.0
    }
);
