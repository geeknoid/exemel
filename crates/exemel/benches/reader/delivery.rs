/// An owned source that forces the synchronous reader to cross source and code-unit boundaries.
struct ChunkedSource {
    bytes: Vec<u8>,
    offset: usize,
    chunk: usize,
}

impl ChunkedSource {
    fn new(bytes: Vec<u8>, chunk: usize) -> Self {
        Self {
            bytes,
            offset: 0,
            chunk,
        }
    }
}

fn count_read_reader_events(bytes: Vec<u8>, chunk: usize, max_depth: usize) -> usize {
    let mut reader = IoEventReader::from_reader_with_options(
        ChunkedSource::new(black_box(bytes), chunk),
        &ReaderOptions::default().with_max_depth(max_depth),
    );
    let mut count = 0;
    while let Some(event) = reader.next_event() {
        black_box(event.unwrap());
        count += 1;
    }
    count
}

consuming_benchmark!(
    READ_READER_SNAPSHOT_DELIVERY,
    register_case_read_reader_snapshot_delivery,
    READER_GROUP,
    "read_reader_snapshot_delivery",
    [
        shallow_7((document().into_bytes(), 7, 256)),
        shallow_4k((document().into_bytes(), 4_096, 256)),
        deep_4k((
            streaming_snapshot_document(64, 1_000).into_bytes(),
            4_096,
            256
        )),
    ],
    fn read_reader_snapshot_delivery(input: (Vec<u8>, usize, usize)) -> usize {
        let (bytes, chunk, max_depth) = input;
        count_read_reader_events(bytes, chunk, max_depth)
    }
);

fn resource_request_document(records: usize) -> String {
    let mut document = String::from("<!DOCTYPE root SYSTEM \"external.dtd\"><root>&greeting;");
    for _ in 0..records {
        document.push_str("<item/>");
    }
    document.push_str("</root>");
    document
}

consuming_benchmark!(
    PUSH_READER_RESOURCE_SUSPENSION,
    register_case_push_reader_resource_suspension,
    READER_GROUP,
    "push_reader_resource_suspension",
    [external_subset(resource_request_document(500)),],
    fn push_reader_resource_suspension(document: String) -> usize {
        bench_reader::resource_event_count(black_box(&document), "<!ENTITY greeting \"hello\">")
            .unwrap()
    }
);

// Source chunks deliberately split UTF-8 code points, UTF-16 units, and a legacy declaration.
// These are independent Callgrind shapes: their delivery must remain incremental rather than
// collapsing to the former decode-at-EOF path.
consuming_benchmark!(
    READ_READER_CHUNKED_UTF8_DELIVERY,
    register_case_read_reader_chunked_utf8_delivery,
    READER_GROUP,
    "read_reader_chunked_utf8_delivery",
    gungraun_config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().hard_limits([(EventKind::Ir, 14_505_100)])),
    [utf8(document().into_bytes()),],
    fn read_reader_chunked_utf8_delivery(bytes: Vec<u8>) -> usize {
        count_read_reader_events(bytes, 7, 256)
    }
);

consuming_benchmark!(
    READ_READER_CHUNKED_UTF16_DELIVERY,
    register_case_read_reader_chunked_utf16_delivery,
    READER_GROUP,
    "read_reader_chunked_utf16_delivery",
    gungraun_config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().hard_limits([(EventKind::Ir, 27_838_000)])),
    [utf16le(utf16(true)),],
    fn read_reader_chunked_utf16_delivery(bytes: Vec<u8>) -> usize {
        count_read_reader_events(bytes, 7, 256)
    }
);

consuming_benchmark!(
    READ_READER_CHUNKED_LEGACY_DELIVERY,
    register_case_read_reader_chunked_legacy_delivery,
    READER_GROUP,
    "read_reader_chunked_legacy_delivery",
    gungraun_config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().hard_limits([(EventKind::Ir, 10_890_200)])),
    [shift_jis(shift_jis_document()),],
    fn read_reader_chunked_legacy_delivery(bytes: Vec<u8>) -> usize {
        count_read_reader_events(bytes, 7, 256)
    }
);

#[derive(Default)]
struct EventCounter(usize);

impl EventCounter {
    fn push(&mut self, event: &BorrowedEvent<'_, '_>) {
        self.0 += match event.kind() {
            XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            } => attributes.len() + namespaces.len() + 1,
            XmlEvent::Text(text) | XmlEvent::CData(text) | XmlEvent::Comment(text) => text.len(),
            XmlEvent::EntityReference(name) => name.len() + 2,
            XmlEvent::ProcessingInstruction { target, data } => target.len() + data.len(),
            _ => 0,
        };
    }
}

consuming_benchmark!(
    FORWARD_READER_TO_SINK,
    register_case_forward_reader_to_sink,
    READER_GROUP,
    "forward_reader_to_sink",
    gungraun_config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().hard_limits([(EventKind::Ir, 8_486_000)])),
    [
        records_100(forwarding_document(100)),
        records_1000(forwarding_document(1_000)),
    ],
    fn forward_reader_to_sink(xml: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&xml));
        let mut consumer = EventCounter::default();
        while let Some(event) = reader.next_event() {
            consumer.push(&event.unwrap());
        }
        consumer.0
    }
);

consuming_benchmark!(
    FORWARD_READ_READER_TO_SINK,
    register_case_forward_read_reader_to_sink,
    READER_GROUP,
    "forward_read_reader_to_sink",
    gungraun_config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().hard_limits([(EventKind::Ir, 120_237_000)])),
    [
        records_100(forwarding_document(100).into_bytes()),
        records_1000(forwarding_document(1_000).into_bytes()),
    ],
    fn forward_read_reader_to_sink(bytes: Vec<u8>) -> usize {
        let mut reader = IoEventReader::from_reader(ChunkedSource::new(black_box(bytes), 7));
        let mut consumer = EventCounter::default();
        while let Some(event) = reader.next_event() {
            consumer.push(&event.unwrap());
        }
        consumer.0
    }
);

// The resumable `RawReader::next_step` path driven incrementally: input is revealed in fixed-size
// chunks and each `NeedMore` extends the visible prefix, mirroring a streaming (fed) parser.
consuming_benchmark!(
    RAW_INCREMENTAL,
    register_case_raw_incremental,
    READER_GROUP,
    "raw_incremental",
    [incremental(document()),],
    fn raw_incremental(xml: String) -> usize {
        bench_reader::raw_incremental_start_count(black_box(&xml), 64)
    }
);

consuming_benchmark!(
    RAW_COUNT_READ_ID,
    register_case_raw_count_read_id,
    READER_GROUP,
    "raw_count_read_id",
    [doc(document()),],
    fn raw_count_read_id(xml: String) -> usize {
        // Materialize only the `id` attribute of each element — the "project a few fields" case.
        bench_reader::raw_start_with_attribute_count(black_box(&xml), "id")
    }
);
