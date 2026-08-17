//! Synthetic lifecycle measurements. Compilation and fixtures are outside measurements.

use super::alloc;
use std::env;

use super::fixture::indexed;
use bytesbuf::BytesView;
use bytesbuf::mem::GlobalPool;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::schematron::ValidationReport;
use exemel::schematron::{Schematron, SchematronForStreaming, SvrlSerializer, ValidationItem};
use exemel::stream::{WriterOptions, adapters::StringEventReader};
use exemel::xsd::SchemaForStreaming;
use exemel::xslt::{Stylesheet, StylesheetForStreaming, TransformationItem};
use std::fmt::Debug;
use std::fmt::Write as _;
use std::time::Instant;

#[path = "incremental_lifecycle.rs"]
mod lifecycle;

struct Sample<'a> {
    expected: &'a [u8],
    offset: usize,
    next_ns: Vec<u128>,
    push_ns: Vec<u128>,
    first_ns: Option<u128>,
    first_output_ns: Option<u128>,
    start: Instant,
    max_chunk: usize,
    chunk_limit: usize,
    live_between_pushes: usize,
    live_while_paused: usize,
    live_after_cancel: usize,
    live_retained_messages: usize,
    live_after_message_release: usize,
    retained_message_text_bytes: usize,
    excluded_caller_message_slots_bytes: usize,
    requests: usize,
    resume_ns: Vec<u128>,
    live_while_request: usize,
    messages: usize,
    expected_messages: Vec<String>,
    retained: Vec<BytesView>,
    retain: bool,
}

impl<'a> Sample<'a> {
    fn new(expected: &'a [u8], capacity: usize, retain: bool, records: usize) -> Self {
        Self {
            expected,
            offset: 0,
            next_ns: Vec::with_capacity(capacity),
            push_ns: Vec::with_capacity(capacity),
            first_ns: None,
            first_output_ns: None,
            start: Instant::now(),
            max_chunk: 0,
            chunk_limit: WriterOptions::new().output_chunk_size().get(),
            live_between_pushes: 0,
            live_while_paused: 0,
            live_after_cancel: 0,
            live_retained_messages: 0,
            live_after_message_release: 0,
            retained_message_text_bytes: 0,
            excluded_caller_message_slots_bytes: 0,
            requests: 0,
            resume_ns: Vec::with_capacity(records + 32),
            live_while_request: 0,
            messages: 0,
            expected_messages: (0..records).map(|record| record.to_string()).collect(),
            retained: Vec::with_capacity(if retain { capacity } else { 0 }),
            retain,
        }
    }

    fn chunk(&mut self, bytes: BytesView) {
        self.first_output_ns
            .get_or_insert_with(|| self.start.elapsed().as_nanos());
        self.first_ns
            .get_or_insert_with(|| self.start.elapsed().as_nanos());
        self.max_chunk = self.max_chunk.max(bytes.len());
        assert!(bytes.len() <= self.chunk_limit);
        let mut cursor = bytes.clone();
        cursor.consume_all_slices(|slice| {
            assert_eq!(
                slice,
                &self.expected[self.offset..self.offset + slice.len()]
            );
            self.offset += slice.len();
        });
        if self.retain {
            self.retained.push(bytes);
        }
    }

    fn chunks<E: Debug>(&mut self, chunks: impl Iterator<Item = Result<BytesView, E>>) {
        self.drain(chunks, Sample::chunk);
    }

    fn drain<T, E: Debug>(
        &mut self,
        mut items: impl Iterator<Item = Result<T, E>>,
        mut consume: impl FnMut(&mut Self, T),
    ) {
        loop {
            let start = Instant::now();
            let item = items.next();
            self.next_ns.push(start.elapsed().as_nanos());
            self.sample_paused();
            let Some(item) = item else { break };
            self.first_ns
                .get_or_insert_with(|| self.start.elapsed().as_nanos());
            consume(self, item.unwrap());
        }
        self.sample_live();
    }

    fn sample_live(&mut self) {
        self.live_between_pushes = self.live_between_pushes.max(alloc::snapshot().live);
    }

    fn sample_paused(&mut self) {
        self.live_while_paused = self.live_while_paused.max(alloc::snapshot().live);
    }

    fn transform(&mut self, items: impl Iterator<Item = exemel::Result<TransformationItem>>) {
        self.drain(items, |sample, item| match item {
            TransformationItem::Output(bytes) => sample.chunk(bytes),
            TransformationItem::Message(message) => {
                assert_eq!(message, sample.expected_messages[sample.messages]);
                sample.messages += 1;
            }
            TransformationItem::Document(_) => panic!("unexpected document request"),
        });
    }
}

fn percentile(values: &mut [u128], fraction: usize, denominator: usize) -> u128 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[(values.len() * fraction)
        .div_ceil(denominator)
        .saturating_sub(1)]
}

fn measure(
    name: &str,
    input_bytes: usize,
    expected: &[u8],
    records: usize,
    retain: bool,
    operation: impl FnOnce(&mut Sample<'_>),
) {
    // Telemetry and caller-retention vectors are provisioned before allocator reset.
    let mut sample = Sample::new(
        expected,
        input_bytes * 2 + records * 8 + 32,
        retain,
        records,
    );
    sample.start = Instant::now();
    let ((), stats) = alloc::measure(|| operation(&mut sample));
    let elapsed = sample.start.elapsed().as_nanos();
    assert_eq!(sample.offset, expected.len());
    let next_count = sample.next_ns.len();
    let push_count = sample.push_ns.len();
    let next_p50 = percentile(&mut sample.next_ns, 50, 100);
    let next_p99 = percentile(&mut sample.next_ns, 99, 100);
    let next_p999 = percentile(&mut sample.next_ns, 999, 1000);
    let next_max = sample.next_ns.last().copied().unwrap_or(0);
    let push_p50 = percentile(&mut sample.push_ns, 50, 100);
    let push_p99 = percentile(&mut sample.push_ns, 99, 100);
    let push_p999 = percentile(&mut sample.push_ns, 999, 1000);
    let resume_p99 = percentile(&mut sample.resume_ns, 99, 100);
    println!(
        "incremental case={name} records={records} input_bytes={input_bytes} retain={retain} \
         elapsed_ns={elapsed} first_ns={} next_calls={next_count} next_p50_ns={next_p50} \
         next_p99_ns={next_p99} next_p999_ns={next_p999} next_max_ns={next_max} push_calls={push_count} \
         push_p50_ns={push_p50} push_p99_ns={push_p99} push_p999_ns={push_p999} output_bytes={} messages={} max_chunk={} output_chunk_limit={} \
         allocations={} total_bytes={} peak_bytes={} retained_bytes={} live_between_pushes_bytes={} \
         live_while_paused_bytes={} live_after_cancel_bytes={} \
         first_output_ns={} requests={} resume_p99_ns={resume_p99} live_while_request_bytes={} \
         live_retained_messages_bytes={} live_after_message_release_bytes={} \
         retained_message_text_bytes={} excluded_caller_message_slots_bytes={} oracle=pass",
        sample.first_ns.unwrap_or(0),
        sample.offset,
        sample.messages,
        sample.max_chunk,
        sample.chunk_limit,
        stats.allocations,
        stats.total,
        stats.peak,
        stats.live,
        sample.live_between_pushes,
        sample.live_while_paused,
        sample.live_after_cancel,
        sample.first_output_ns.unwrap_or(0),
        sample.requests,
        sample.live_while_request,
        sample.live_retained_messages,
        sample.live_after_message_release,
        sample.retained_message_text_bytes,
        sample.excluded_caller_message_slots_bytes,
    );
}

pub(super) fn run() {
    let records =
        env::var("EXEMEL_INCREMENTAL_RECORDS").map_or(100, |value| value.parse::<usize>().unwrap());
    run_with_records(records);
}

#[expect(
    clippy::too_many_lines,
    reason = "the benchmark matrix keeps lifecycle boundaries and related oracles together"
)]
pub(super) fn run_with_records(records: usize) {
    #[expect(
        clippy::too_many_lines,
        reason = "each edge fixture retains its complete lifecycle and oracle"
    )]
    fn run_edges(records: usize) {
        let xml = format!(
            "<r>{}</r>",
            indexed(records, |xml, i| write!(xml, "<item id='{i}'/>"))
        );
        for (density, test, count) in [("zero", "true()", 0), ("sparse", "@id != '0'", 1)] {
            let source = format!(
                "<schema><pattern><rule context='item'><assert test=\"{test}\">finding</assert></rule></pattern></schema>"
            );
            let schema = SchematronForStreaming::compile(
                Document::parse(StringEventReader::from_str(&source)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap();
            measure(
                &format!("schematron/{density}"),
                xml.len(),
                &[],
                records,
                false,
                |sample| {
                    let mut session = schema.byte_validator();
                    for bytes in xml.as_bytes().chunks(4096) {
                        let start = Instant::now();
                        let messages = session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.drain(messages, |sample, message| {
                            assert_eq!(message.text(), "finding");
                            sample.messages += 1;
                        });
                    }
                    sample.drain(session.finish().unwrap(), |_, _| {
                        panic!("unexpected final finding")
                    });
                    assert_eq!(sample.messages, count);
                },
            );
            let general =
                Schematron::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                    .unwrap()
                    .into_result()
                    .unwrap();
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let report: ValidationReport = general
                .validate(&document)
                .map(|item| match item.unwrap() {
                    ValidationItem::Message(message) => message,
                    ValidationItem::Document(_) => {
                        panic!("unexpected reference")
                    }
                })
                .collect();
            let expected = report.to_svrl().unwrap();
            measure(
                &format!("svrl/streamed-{density}"),
                xml.len(),
                expected.as_bytes(),
                records,
                false,
                |sample| {
                    let memory = GlobalPool::new();
                    let mut serializer = SvrlSerializer::new(&memory);
                    let mut session = schema.byte_validator();
                    for bytes in xml.as_bytes().chunks(4096) {
                        let start = Instant::now();
                        let messages = session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.drain(messages, |sample, message| {
                            assert_eq!(message.text(), "finding");
                            sample.messages += 1;
                            sample.chunks(serializer.push(&message).unwrap());
                        });
                    }
                    sample.drain(session.finish().unwrap(), |_, _| {
                        panic!("unexpected final finding")
                    });
                    sample.chunks(serializer.finish().unwrap());
                    assert_eq!(sample.messages, count);
                },
            );
        }
        for (density, messages) in [("zero", 0), ("sparse", 1)] {
            let message = if messages == 0 {
                ""
            } else {
                r#"<xsl:if test="@id = '0'"><xsl:message><xsl:value-of select="@id"/></xsl:message></xsl:if>"#
            };
            let source = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                                    <xsl:output method="xml" omit-xml-declaration="yes"/>
                                    <xsl:template match="/"><out><xsl:apply-templates select="r/item"/></out></xsl:template>
                                    <xsl:template match="item">{message}
                                    <v><xsl:value-of select="@id"/></v></xsl:template></xsl:stylesheet>"#
            );
            let expected = format!(
                "<out>{}</out>",
                indexed(records, |xml, i| write!(xml, "<v>{i}</v>"))
            );
            if messages == 1 {
                let error = StylesheetForStreaming::compile(
                    Document::parse(StringEventReader::from_str(&source)).unwrap(),
                )
                .unwrap_err();
                assert!(error.to_string().contains("unsupported XSLT instruction"));
                let stylesheet = Stylesheet::compile(
                    Document::parse(StringEventReader::from_str(&source)).unwrap(),
                )
                .unwrap()
                .into_result()
                .unwrap();
                let sparse_records = records.min(10_000);
                let sparse_input = format!(
                    "<r>{}</r>",
                    indexed(sparse_records, |xml, i| write!(xml, "<item id='{i}'/>"))
                );
                let expected = format!(
                    "<out>{}</out>",
                    indexed(sparse_records, |xml, i| write!(xml, "<v>{i}</v>"))
                );
                let document = Document::parse(StringEventReader::from_str(&sparse_input)).unwrap();
                measure(
                    "xslt/general-messages-sparse",
                    sparse_input.len(),
                    expected.as_bytes(),
                    sparse_records,
                    false,
                    |sample| {
                        let memory = GlobalPool::new();
                        sample.transform(stylesheet.transform(&document, &memory));
                        assert_eq!(sample.messages, 1);
                    },
                );
                continue;
            }
            let schema = StylesheetForStreaming::compile(
                Document::parse(StringEventReader::from_str(&source)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap();
            measure(
                &format!("xslt/messages-{density}"),
                xml.len(),
                expected.as_bytes(),
                records,
                false,
                |sample| {
                    let memory = GlobalPool::new();
                    let mut session = schema.transform_bytes(&memory).unwrap();
                    for bytes in xml.as_bytes().chunks(4096) {
                        let start = Instant::now();
                        let items = session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.transform(items);
                    }
                    sample.transform(session.finish().unwrap());
                    assert_eq!(sample.messages, messages);
                },
            );
        }
        for identity in [false, true] {
            let key = if identity {
                "<xs:key name='ids'><xs:selector xpath='item'/><xs:field xpath='@id'/></xs:key>"
            } else {
                ""
            };
            let source = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='item' maxOccurs='unbounded'><xs:complexType><xs:attribute name='id' type='xs:int' use='required'/></xs:complexType></xs:element></xs:sequence></xs:complexType>{key}</xs:element></xs:schema>"
            );
            let schema = SchemaForStreaming::compile(
                Document::parse(StringEventReader::from_str(&source)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap();
            if identity {
                let mut control = schema.byte_validator();
                control
                    .push(b"<r><item id='0'/><item id='1'/><item id='0'/></r>")
                    .unwrap();
                assert!(
                    !control.finish().unwrap().is_valid(),
                    "identity negative control accepted a duplicate"
                );
            }
            measure(
                &format!("xsd/identity={identity}"),
                xml.len(),
                &[],
                records,
                false,
                |sample| {
                    let mut session = schema.byte_validator();
                    for bytes in xml.as_bytes().chunks(4096) {
                        let start = Instant::now();
                        session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.sample_live();
                    }
                    session.finish().unwrap().into_result().unwrap();
                    sample.first_ns = Some(sample.start.elapsed().as_nanos());
                },
            );
        }
        let text = "é😀".repeat(10_923);
        let large = format!("<r payload='{}'>{text}</r>", "x".repeat(65_536));
        let canonical = large.replace('\'', "\"");
        let engine = CanonicalizationEngine::builder().build();
        for cancel in [false, true] {
            let memory = GlobalPool::new();
            // The first canonical chunk defines an exact prefix oracle outside measurement.
            let mut reference = engine.canonicalize_bytes(&memory);
            let mut chunks = reference.push(large.as_bytes()).unwrap();
            let mut first = Vec::new();
            chunks
                .next()
                .unwrap()
                .unwrap()
                .consume_all_slices(|bytes| first.extend_from_slice(bytes));
            assert_eq!(first, canonical.as_bytes()[..first.len()]);
            drop(chunks);
            drop(reference);
            let expected = if cancel {
                first.as_slice()
            } else {
                canonical.as_bytes()
            };
            measure(
                &format!("c14n/large-token/cancel={cancel}"),
                large.len(),
                expected,
                1,
                false,
                |sample| {
                    let memory = GlobalPool::new();
                    let mut session = engine.canonicalize_bytes(&memory);
                    if cancel {
                        let start = Instant::now();
                        let mut chunks = session.push(large.as_bytes()).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        let start = Instant::now();
                        let first = chunks.next().unwrap().unwrap();
                        sample.next_ns.push(start.elapsed().as_nanos());
                        sample.sample_paused();
                        sample.chunk(first);
                        drop(chunks);
                        drop(session);
                        sample.live_after_cancel = alloc::snapshot().live;
                    } else {
                        for bytes in large.as_bytes().chunks(4096) {
                            let start = Instant::now();
                            let chunks = session.push(bytes).unwrap();
                            sample.push_ns.push(start.elapsed().as_nanos());
                            sample.chunks(chunks);
                        }
                        sample.chunks(session.finish().unwrap());
                    }
                },
            );
        }
    }
    assert_eq!(percentile(&mut [1, 100], 99, 100), 100);
    assert_eq!(percentile(&mut [1, 100], 999, 1000), 100);
    assert!([100, 2000, 10_000, 100_000].contains(&records));
    match env::var("EXEMEL_INCREMENTAL_PROFILE").as_deref() {
        Ok("rendering") => {
            lifecycle::rendering(records);
            return;
        }
        Ok("lifecycle") => {
            assert_eq!(records, 100, "lifecycle controls intentionally stay small");
            lifecycle::run(records);
            return;
        }
        _ => {}
    }
    if env::var("EXEMEL_INCREMENTAL_PROFILE").as_deref() == Ok("edges") {
        run_edges(records);
        return;
    }
    let feeds: Vec<usize> = env::var("EXEMEL_INCREMENTAL_FEEDS")
        .unwrap_or_else(|_| "1,7,4095,4096,4097,65536".into())
        .split(',')
        .map(|value| value.parse().unwrap())
        .collect();
    assert_ne!(feeds, [] as [usize; 0]);
    assert!(
        feeds
            .iter()
            .all(|feed| [1, 7, 4095, 4096, 4097, 65536].contains(feed))
    );
    let xml = format!(
        "<r>{}</r>",
        indexed(records, |xml, record| write!(
            xml,
            "<item id='{record}'><value>é😀</value></item>"
        ))
    );
    let canonical = format!(
        "<r>{}</r>",
        indexed(records, |xml, record| write!(
            xml,
            "<item id=\"{record}\"><value>é😀</value></item>"
        ))
    );
    let transformed = format!("<out>{}</out>", "<value>é😀</value>".repeat(records));
    let c14n = CanonicalizationEngine::builder().build();
    let xsd = SchemaForStreaming::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
        <xs:sequence><xs:element name="value" type="xs:string"/></xs:sequence>
        <xs:attribute name="id" type="xs:int" use="required"/>
        </xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let sch_source = r#"<schema><pattern><rule context="item">
        <assert test="@id = 'missing'">finding</assert></rule></pattern></schema>"#;
    let sch = SchematronForStreaming::compile(
        Document::parse(StringEventReader::from_str(sch_source)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let xslt = StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="r/item"/></out></xsl:template>
        <xsl:template match="item"><xsl:message><xsl:value-of select="@id"/></xsl:message>
        <value><xsl:value-of select="value"/></value></xsl:template></xsl:stylesheet>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    for (encoding, input) in [
        ("utf8", xml.as_bytes().to_vec()),
        (
            "utf16le",
            [
                vec![0xff, 0xfe],
                xml.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ]
            .concat(),
        ),
    ] {
        for feed in &feeds {
            for retain in [false, true] {
                measure(
                    &format!("c14n/{encoding}/{feed}"),
                    input.len(),
                    canonical.as_bytes(),
                    records,
                    retain,
                    |sample| {
                        let memory = GlobalPool::new();
                        let mut session = c14n.canonicalize_bytes(&memory);
                        for bytes in input.chunks(*feed) {
                            let start = Instant::now();
                            let chunks = session.push(bytes).unwrap();
                            sample.push_ns.push(start.elapsed().as_nanos());
                            sample.chunks(chunks);
                        }
                        sample.chunks(session.finish().unwrap());
                    },
                );
                measure(
                    &format!("xslt/{encoding}/{feed}"),
                    input.len(),
                    transformed.as_bytes(),
                    records,
                    retain,
                    |sample| {
                        let memory = GlobalPool::new();
                        let mut session = xslt.transform_bytes(&memory).unwrap();
                        for bytes in input.chunks(*feed) {
                            let start = Instant::now();
                            let items = session.push(bytes).unwrap();
                            sample.push_ns.push(start.elapsed().as_nanos());
                            sample.transform(items);
                        }
                        sample.transform(session.finish().unwrap());
                        assert_eq!(sample.messages, records);
                    },
                );
            }
            measure(
                &format!("xsd/{encoding}/{feed}"),
                input.len(),
                &[],
                records,
                false,
                |sample| {
                    let mut session = xsd.byte_validator();
                    for bytes in input.chunks(*feed) {
                        let start = Instant::now();
                        session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.sample_live();
                    }
                    let start = Instant::now();
                    session.finish().unwrap().into_result().unwrap();
                    sample.next_ns.push(start.elapsed().as_nanos());
                    sample.first_ns = Some(sample.start.elapsed().as_nanos());
                },
            );
            measure(
                &format!("schematron/{encoding}/{feed}"),
                input.len(),
                &[],
                records,
                false,
                |sample| {
                    let mut session = sch.byte_validator();
                    for bytes in input.chunks(*feed) {
                        let start = Instant::now();
                        let messages = session.push(bytes).unwrap();
                        sample.push_ns.push(start.elapsed().as_nanos());
                        sample.drain(messages, |sample, message| {
                            assert_eq!(message.text(), "finding");
                            sample.messages += 1;
                        });
                    }
                    sample.drain(session.finish().unwrap(), |_, _| {
                        panic!("unexpected final finding")
                    });
                    assert_eq!(sample.messages, records);
                },
            );
        }
    }
    measure(
        "c14n/events-with-reader",
        xml.len(),
        canonical.as_bytes(),
        records,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut session = c14n.canonicalize_events(&memory);
            let mut reader = StringEventReader::from_str(&xml);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let start = Instant::now();
                let chunks = session.push(&event).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.chunks(chunks);
            }
            session.finish().unwrap();
        },
    );
    measure(
        "xsd/events-with-reader",
        xml.len(),
        &[],
        records,
        false,
        |sample| {
            let mut session = xsd.validate_events();
            let mut reader = StringEventReader::from_str(&xml);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let start = Instant::now();
                session.push(&event).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.sample_live();
            }
            session.finish().unwrap().into_result().unwrap();
            sample.first_ns = Some(sample.start.elapsed().as_nanos());
        },
    );
    measure(
        "schematron/events-with-reader",
        xml.len(),
        &[],
        records,
        false,
        |sample| {
            let mut session = sch.validate_events();
            let mut reader = StringEventReader::from_str(&xml);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let start = Instant::now();
                let messages = session.push(&event).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.drain(messages, |sample, message| {
                    assert_eq!(message.text(), "finding");
                    sample.messages += 1;
                });
            }
            session.finish().unwrap();
            assert_eq!(sample.messages, records);
        },
    );
    measure(
        "xslt/events-with-reader",
        xml.len(),
        transformed.as_bytes(),
        records,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut session = xslt.transform_events(&memory).unwrap();
            let mut reader = StringEventReader::from_str(&xml);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let start = Instant::now();
                let items = session.push(&event).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.transform(items);
            }
            session.finish().unwrap();
            assert_eq!(sample.messages, records);
        },
    );
    let general =
        Schematron::compile(Document::parse(StringEventReader::from_str(sch_source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let report: ValidationReport = general
        .validate(&doc)
        .map(|item| match item.unwrap() {
            ValidationItem::Message(message) => message,
            ValidationItem::Document(_) => panic!("unexpected reference"),
        })
        .collect();
    let expected = report.to_svrl().unwrap();
    measure(
        "svrl/prebuilt-findings",
        xml.len(),
        expected.as_bytes(),
        records,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut serializer = SvrlSerializer::new(&memory);
            for message in &report {
                let start = Instant::now();
                let chunks = serializer.push(message).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.chunks(chunks);
            }
            sample.chunks(serializer.finish().unwrap());
        },
    );
}
