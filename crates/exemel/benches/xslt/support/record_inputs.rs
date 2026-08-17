use bytesbuf::mem::GlobalPool;
use exemel::bench_reader::Corpus;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{
    OutputFormat, StreamingTransformationOptions, StylesheetForStreaming, TransformationItem,
    TransformationItems,
};
use std::fmt::Write as _;
use std::hint;
use std::num::NonZeroUsize;

#[path = "record_fixtures.rs"]
mod record_fixtures;

pub(crate) struct RecordInputs {
    sheet: StylesheetForStreaming,
    input: String,
    events: Corpus<'static>,
    output: Vec<u8>,
    messages: Vec<String>,
    driver: String,
    memory: GlobalPool,
}

#[derive(Default)]
pub(crate) struct RecordResult {
    output: Vec<u8>,
    messages: Vec<String>,
    largest_chunk: usize,
}

impl RecordResult {
    fn drain(&mut self, items: TransformationItems<'_>) {
        for item in items {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    let start = self.output.len();
                    chunk.consume_all_slices(|bytes| self.output.extend_from_slice(bytes));
                    self.largest_chunk = self.largest_chunk.max(self.output.len() - start);
                }
                TransformationItem::Message(message) => self.messages.push(message),
                TransformationItem::Document(_) => panic!("unexpected streaming document request"),
            }
        }
    }
}

impl RecordInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let parts: Vec<_> = detail.split('-').collect();
        assert_eq!(parts.len(), 3);
        let width: usize = parts[0].parse().unwrap();
        let kind = parts[1];
        let driver = parts[2];
        assert!(records > 0);
        let (mut stylesheet, mut input, mut expected) =
            record_fixtures::canonical(width, records, kind == "sparse");
        let mut messages = Vec::new();
        if !matches!(kind, "dense" | "sparse") {
            assert!(matches!(
                kind,
                "escaped" | "duplicates" | "alternating" | "attributes" | "messages"
            ));
            if kind == "attributes" {
                stylesheet =
                    stylesheet.replace("<row>", "<row><id><xsl:value-of select='@id'/></id>");
            }
            if kind == "messages" {
                stylesheet = stylesheet.replace(
                    "<row>",
                    "<xsl:message><xsl:value-of select='f0'/></xsl:message><row>",
                );
            }
            input = String::from("<r>");
            expected = String::from("<out>");
            for record in 0..records {
                if kind == "attributes" {
                    write!(input, "<item id='record-{record}'><f0/>").unwrap();
                    write!(expected, "<row><id>record-{record}</id><n></n>").unwrap();
                } else {
                    input.push_str("<item>");
                    expected.push_str("<row>");
                }
                for field in usize::from(kind == "attributes")..width {
                    if kind == "alternating" && record % 2 != 0 && field != 0 {
                        expected.push_str("<n></n>");
                        continue;
                    }
                    let value = format!("{record}:{field}");
                    if kind == "escaped" {
                        write!(input, "<f{field}>{value}&amp;<![CDATA[<\"é]]></f{field}>").unwrap();
                        write!(expected, "<n>{value}&amp;&lt;\"é</n>").unwrap();
                    } else {
                        write!(input, "<f{field}>{value}</f{field}>").unwrap();
                        write!(expected, "<n>{value}</n>").unwrap();
                    }
                    if kind == "duplicates" {
                        write!(input, "<f{field}>ignored</f{field}>").unwrap();
                    }
                }
                input.push_str("</item>");
                expected.push_str("</row>");
                if kind == "messages" {
                    messages.push(format!("{record}:0"));
                }
            }
            input.push_str("</r>");
            expected.push_str("</out>");
        }
        if driver == "html" {
            stylesheet = stylesheet.replace("method='xml'", "method='html'");
        }
        let sheet = StylesheetForStreaming::compile(
            Document::parse(StringEventReader::from_str(&stylesheet)).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        Self {
            sheet,
            events: Corpus::parse_owned(&input).unwrap(),
            input,
            output: expected.into_bytes(),
            messages,
            driver: driver.into(),
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn run(&self) -> RecordResult {
        let mut result = RecordResult::default();
        self.drive(|items| result.drain(items));
        result
    }

    pub(crate) fn run_streamed(&self) -> usize {
        let mut bytes = 0;
        self.drive(|items| {
            for item in items {
                match item.unwrap() {
                    TransformationItem::Output(mut chunk) => {
                        chunk.consume_all_slices(|slice| {
                            bytes += hint::black_box(slice).len();
                        });
                    }
                    TransformationItem::Message(_) => panic!("unexpected streaming message"),
                    TransformationItem::Document(_) => {
                        panic!("unexpected streaming document request")
                    }
                }
            }
        });
        assert_eq!(bytes, self.output.len());
        bytes
    }

    fn drive(&self, mut drain: impl FnMut(TransformationItems<'_>)) {
        let mut options = StreamingTransformationOptions::new();
        if self.driver == "events7" {
            options = options.with_output_chunk_size(NonZeroUsize::new(7).unwrap());
        } else if self.driver == "html" {
            options = options.with_output_format(OutputFormat::Html);
        }
        match self.driver.as_str() {
            "events" | "events7" | "events_many" | "html" => {
                let mut session = self
                    .sheet
                    .transform_events_with_options(&options, &self.memory)
                    .unwrap();
                if self.driver == "events_many" {
                    drain(session.push_many(self.events.iter()).unwrap());
                } else {
                    for event in self.events.iter() {
                        drain(session.push(&event).unwrap());
                    }
                }
                session.finish().unwrap();
            }
            driver if driver.starts_with("bytes") => {
                let size: usize = driver["bytes".len()..].parse().expect("byte chunk size");
                let mut session = self
                    .sheet
                    .transform_bytes_with_options(&options, &self.memory)
                    .unwrap();
                for chunk in self.input.as_bytes().chunks(size) {
                    drain(session.push(chunk).unwrap());
                }
                drain(session.finish().unwrap());
            }
            _ => panic!("unknown streaming record driver"),
        }
    }

    pub(crate) fn verify(&self, result: &RecordResult) {
        assert_eq!(result.output, self.output);
        assert_eq!(result.messages, self.messages);
        assert!(result.largest_chunk > 0);
        assert!(result.largest_chunk <= if self.driver == "events7" { 7 } else { 65_536 });
    }
}
