fn document() -> String {
    doc_n(500)
}

/// Deeply-nested document (recursion / depth tracking).
fn nested_document() -> String {
    let mut s = String::new();
    for _ in 0..64 {
        s.push_str("<a>");
    }
    s.push_str("leaf");
    for _ in 0..64 {
        s.push_str("</a>");
    }
    s
}

/// Messy input parsed in recovery mode: stray/unbalanced end tags and unclosed elements.
fn messy_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!("<item>{i}</wrong></item><stray>"));
    }
    s.push_str("</root>");
    s
}

/// CDATA-section-heavy document (the CDATA scan/copy path, distinct from plain text).
fn cdata_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!(
            "<item><![CDATA[raw <<>> data {i} & stuff]]></item>"
        ));
    }
    s.push_str("</root>");
    s
}

/// Comment- and processing-instruction-heavy document.
fn comment_pi_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!(
            "<!-- comment number {i} with some text --><?target data-{i}?><item>{i}</item>"
        ));
    }
    s.push_str("</root>");
    s
}

/// A flat document identical in shape to `doc_n`, but with namespace processing turned off, to
/// contrast the namespace-naive vs. namespace-aware cost of the cooked `StringEventReader`.
fn ns_naive_document() -> String {
    ns_document()
}

/// Keep a substantial open stack while parsing many complete events from each source chunk.
fn streaming_snapshot_document(depth: usize, leaves: usize) -> String {
    let mut s = String::new();
    for _ in 0..depth {
        s.push_str("<level xmlns:p=\"urn:p\">");
    }
    for _ in 0..leaves {
        s.push_str("<p:leaf/>");
    }
    for _ in 0..depth {
        s.push_str("</level>");
    }
    s
}

fn name_scan_document(name_bytes: usize, unicode: bool) -> String {
    let name = if unicode {
        "é".repeat(name_bytes / 2)
    } else {
        "n".repeat(name_bytes)
    };
    format!("<{name} {name}=\"v\"></{name}>")
}

consuming_benchmark!(
    PARSE_SHAPES,
    register_case_parse_shapes,
    READER_GROUP,
    "parse_shapes",
    [
        flat(document()),
        nested(nested_document()),
        namespaces(ns_document()),
        entities(entity_document()),
        attributes(attribute_document()),
    ],
    fn parse_shapes(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

consuming_benchmark!(
    PARSE_COUNT,
    register_case_parse_count,
    READER_GROUP,
    "parse_count",
    [doc(document()),],
    fn parse_count(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

consuming_benchmark!(
    PARSE_RESULT_PROPAGATION,
    register_case_parse_result_propagation,
    READER_GROUP,
    "parse_result_propagation",
    [empty_elements(doc_n(4_096)),],
    fn parse_result_propagation(xml: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&xml));
        let mut events = 0;
        while let Some(event) = reader.next_event() {
            black_box(event.unwrap());
            events += 1;
        }
        events
    }
);

consuming_benchmark!(
    PARSE_NAME_LENGTH,
    register_case_parse_name_length,
    READER_GROUP,
    "parse_name_length",
    [
        ascii_4(name_scan_document(4, false)),
        ascii_16(name_scan_document(16, false)),
        ascii_64(name_scan_document(64, false)),
        ascii_256(name_scan_document(256, false)),
        unicode_4(name_scan_document(4, true)),
        unicode_16(name_scan_document(16, true)),
        unicode_64(name_scan_document(64, true)),
        unicode_256(name_scan_document(256, true)),
    ],
    fn parse_name_length(xml: String) -> usize {
        let mut reader = StringEventReader::from_str(black_box(&xml));
        let mut events = 0;
        while let Some(event) = reader.next_event() {
            black_box(event.unwrap());
            events += 1;
        }
        events
    }
);

// CDATA-section scan/copy path.
consuming_benchmark!(
    PARSE_CDATA,
    register_case_parse_cdata,
    READER_GROUP,
    "parse_cdata",
    [cdata(cdata_document()),],
    fn parse_cdata(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::CData(_)) {
                n += 1;
            }
        }
        n
    }
);

// Comment and processing-instruction scan paths.
consuming_benchmark!(
    PARSE_COMMENTS_AND_PIS,
    register_case_parse_comments_and_pis,
    READER_GROUP,
    "parse_comments_and_pis",
    [comments_and_pis(comment_pi_document()),],
    fn parse_comments_and_pis(xml: String) -> usize {
        let mut r = StringEventReader::from_str(black_box(&xml));
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(
                ev.unwrap().kind(),
                XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. }
            ) {
                n += 1;
            }
        }
        n
    }
);

impl io::Read for ChunkedSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = (self.bytes.len() - self.offset)
            .min(self.chunk)
            .min(buf.len());
        buf[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

consuming_benchmark!(
    RAW_COUNT,
    register_case_raw_count,
    READER_GROUP,
    "raw_count",
    [doc(document()),],
    fn raw_count(xml: String) -> usize {
        bench_reader::raw_start_count(black_box(&xml))
    }
);
