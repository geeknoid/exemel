use bytesbuf::mem::GlobalPool;
use exemel::bench_reader::Corpus;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::c14n::CanonicalizerError;
use std::fmt::Write as _;

#[path = "canon_drain_stats.rs"]
mod canon_drain_stats;
pub(crate) use canon_drain_stats::DrainStats;

pub(crate) struct CanonEventInputs {
    xml: String,
    expected: String,
    events: Corpus<'static>,
    engine: CanonicalizationEngine,
    memory: GlobalPool,
    bytes: bool,
    partition: usize,
}

impl CanonEventInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let (path, shape) = detail.split_once('-').unwrap();
        let prefixes = shape == "prefixes32";
        let shape = if prefixes { "bindings32" } else { shape };
        let bytes = path.starts_with("bytes");
        assert!(path == "events" || bytes);
        let partition = if bytes && path != "bytes" {
            path.strip_prefix("bytes").unwrap().parse().unwrap()
        } else {
            usize::MAX
        };
        assert!(partition > 0);
        if matches!(
            shape,
            "records-inclusive" | "records-exclusive" | "deep-inclusive" | "deep-exclusive"
        ) {
            return Self::record_fixture(records, shape, bytes, partition);
        }
        assert!(matches!(
            shape,
            "attributes4"
                | "attributes64"
                | "attributes256"
                | "bindings32"
                | "escaped-attributes"
                | "escaped-text"
                | "siblings"
        ));
        let mut xml = String::from("<r>");
        let mut expected = String::from("<r>");
        for record in 0..records {
            xml.push_str("<i");
            expected.push_str("<i");
            let attributes = match shape {
                "attributes4" => 4,
                "attributes64" | "escaped-attributes" => 64,
                "attributes256" => 256,
                _ => 0,
            };
            let value = if shape == "escaped-attributes" {
                "&amp;&lt;&quot;&#xD;&#x9;&#xA;"
            } else {
                "value"
            };
            for attribute in (0..attributes).rev() {
                write!(xml, " a{attribute:03}='{value}'").unwrap();
            }
            for attribute in 0..attributes {
                write!(expected, " a{attribute:03}=\"{value}\"").unwrap();
            }
            if shape == "bindings32" {
                for binding in (0..32).rev() {
                    write!(
                        xml,
                        " xmlns:p{binding:03}='urn:canonical-event-{record}-{binding}'"
                    )
                    .unwrap();
                }
                for binding in 0..32 {
                    write!(
                        expected,
                        " xmlns:p{binding:03}=\"urn:canonical-event-{record}-{binding}\""
                    )
                    .unwrap();
                }
            }
            xml.push('>');
            expected.push('>');
            if shape == "escaped-text" {
                let text = "&amp;&lt;&gt;&#xD;".repeat(64);
                xml.push_str(&text);
                expected.push_str(&text);
            } else if shape != "siblings" {
                xml.push('v');
                expected.push('v');
            }
            xml.push_str("</i>");
            expected.push_str("</i>");
        }
        xml.push_str("</r>");
        expected.push_str("</r>");
        let engine = if prefixes {
            CanonicalizationEngine::builder()
                .mode(CanonicalizationMode::Exclusive)
                .inclusive_prefixes((0..32).map(|index| format!("p{index:03}")))
                .build()
        } else {
            CanonicalizationEngine::builder().build()
        };
        Self::prepared(xml, expected, engine, bytes, partition)
    }

    fn prepared(
        xml: String,
        expected: String,
        engine: CanonicalizationEngine,
        bytes: bool,
        partition: usize,
    ) -> Self {
        let events = Corpus::parse_owned(&xml).unwrap();
        Self {
            xml,
            expected,
            events,
            engine,
            memory: GlobalPool::new(),
            bytes,
            partition,
        }
    }

    fn record_fixture(records: usize, shape: &str, bytes: bool, partition: usize) -> Self {
        assert!(records > 0);
        let exclusive = shape.ends_with("-exclusive");
        let deep = shape.starts_with("deep-");
        let mut xml = String::from("<r xmlns:p='urn:stream'>");
        let mut expected = String::from(if exclusive {
            "<r>"
        } else {
            "<r xmlns:p=\"urn:stream\">"
        });
        for record in 0..records {
            write!(xml, "<p:i z='last' a='first'>{record}").unwrap();
            expected.push_str("<p:i");
            if exclusive && (!deep || record == 0) {
                expected.push_str(" xmlns:p=\"urn:stream\"");
            }
            write!(expected, " a=\"first\" z=\"last\">{record}").unwrap();
            if !deep {
                xml.push_str("</p:i>");
                expected.push_str("</p:i>");
            }
        }
        if deep {
            xml.push_str(&"</p:i>".repeat(records));
            expected.push_str(&"</p:i>".repeat(records));
        }
        xml.push_str("</r>");
        expected.push_str("</r>");
        let engine = CanonicalizationEngine::builder()
            .mode(if exclusive {
                CanonicalizationMode::Exclusive
            } else {
                CanonicalizationMode::InclusiveXml10
            })
            .build();
        let input = Self::prepared(xml, expected, engine, bytes, partition);
        input.run();
        input
    }

    pub(crate) fn scaled(bytes: usize, detail: &str) -> Self {
        assert!(bytes >= 7);
        let mut fixture = Self::new(1, detail);
        let unit = &fixture.xml[3..fixture.xml.len() - 4];
        let expected_unit = &fixture.expected[3..fixture.expected.len() - 4];
        let records = (bytes - 7) / unit.len();
        let remainder = (bytes - 7) % unit.len();
        let mut xml = String::with_capacity(bytes);
        let mut expected = String::with_capacity(7 + records * expected_unit.len() + remainder);
        xml.push_str("<r>");
        expected.push_str("<r>");
        for _ in 0..records {
            xml.push_str(unit);
            expected.push_str(expected_unit);
        }
        let padding = "x".repeat(remainder);
        xml.push_str(&padding);
        expected.push_str(&padding);
        xml.push_str("</r>");
        expected.push_str("</r>");
        assert_eq!(xml.len(), bytes);
        fixture.events = Corpus::parse_owned(&xml).unwrap();
        fixture.xml = xml;
        fixture.expected = expected;
        fixture
    }

    pub(crate) fn run(&self) {
        self.verify(&self.output());
    }

    pub(crate) fn verify(&self, output: &[u8]) {
        assert_eq!(output, self.expected.as_bytes());
    }

    pub(crate) fn input_bytes(&self) -> usize {
        self.xml.len()
    }

    pub(crate) fn events(&self) -> usize {
        self.events.len()
    }

    pub(crate) fn verify_drain(&self, stats: &DrainStats) {
        assert_eq!(stats.bytes, self.expected.len());
        assert!(stats.views > 0);
        assert!(stats.max_view <= self.engine.output_chunk_size().get());
        assert!(stats.pushes > 0);
    }

    pub(crate) fn drain(&self) -> DrainStats {
        let mut stats = DrainStats::default();
        let mut record = |chunk: Result<bytesbuf::BytesView, CanonicalizerError>| {
            let chunk = chunk.unwrap();
            stats.bytes += chunk.len();
            stats.views += 1;
            stats.max_view = stats.max_view.max(chunk.len());
        };
        let pushes = if self.bytes {
            let mut operation = self.engine.canonicalize_bytes(&self.memory);
            let mut pushes = 0;
            for chunk in self.xml.as_bytes().chunks(self.partition) {
                pushes += 1;
                for view in operation.push(chunk).unwrap() {
                    record(view);
                }
            }
            for view in operation.finish().unwrap() {
                record(view);
            }
            pushes
        } else {
            let mut operation = self.engine.canonicalize_events(&self.memory);
            let mut pushes = 0;
            for event in self.events.iter() {
                pushes += 1;
                for view in operation.push(&event).unwrap() {
                    record(view);
                }
            }
            operation.finish().unwrap();
            pushes
        };
        stats.pushes = pushes;
        stats
    }

    pub(crate) fn output(&self) -> Vec<u8> {
        let mut output = Vec::new();
        if self.bytes {
            let mut operation = self.engine.canonicalize_bytes(&self.memory);
            for input in self.xml.as_bytes().chunks(self.partition) {
                for chunk in operation.push(input).unwrap() {
                    chunk
                        .unwrap()
                        .consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            }
            for chunk in operation.finish().unwrap() {
                chunk
                    .unwrap()
                    .consume_all_slices(|slice| output.extend_from_slice(slice));
            }
        } else {
            let mut operation = self.engine.canonicalize_events(&self.memory);
            for event in self.events.iter() {
                for chunk in operation.push(&event).unwrap() {
                    chunk
                        .unwrap()
                        .consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            }
            operation.finish().unwrap();
        }
        output
    }
}
