use exemel::dom::Document;
use exemel::schematron::{
    SchematronForStreaming, SchematronForStreamingOptions, ValidationMessage,
};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

pub(crate) struct SchematronStreamInputs {
    schema: SchematronForStreaming,
    input: String,
    events: Corpus<'static>,
    records: usize,
    patterns: usize,
    rules: usize,
    findings: bool,
}

impl SchematronStreamInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        const NS: &str = "urn:exemel:schematron:streaming:namespace-0123456789";
        let (patterns, rules) = match detail {
            "single" | "unique" => (1, 1),
            "rules32" => (64, 32),
            "rules8" | "paths" | "unions" | "findings" | "aliases" | "deep" => (8, 8),
            _ => panic!("unknown streaming Schematron fixture"),
        };
        let findings = matches!(detail, "findings" | "aliases");
        let mut source = format!("<schema><ns prefix='p' uri='{NS}'/>");
        for pattern in 0..patterns {
            source.push_str("<pattern>");
            for rule in 0..rules {
                let context = match detail {
                    "paths" => format!("p:parent{rule}/p:item"),
                    "unions" => format!("p:miss{rule}|p:parent{rule}/p:item"),
                    _ if rule + 1 == rules => "p:item".to_string(),
                    _ => format!("p:miss{rule}"),
                };
                let test = if findings { "@missing" } else { "@ok" };
                write!(source, "<rule context='{context}'><assert id='a{pattern}-{rule}' test='{test}'>item <name/> end</assert></rule>").unwrap();
            }
            source.push_str("</pattern>");
        }
        source.push_str("</schema>");
        let parsed = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let schema = SchematronForStreaming::compile_with_options(
            parsed,
            SchematronForStreamingOptions::new().with_max_work(1_000_000_000),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut input = format!("<p:root xmlns:p='{NS}' xmlns:a='{NS}' xmlns:b='{NS}'>");
        if matches!(detail, "paths" | "unions") {
            write!(input, "<p:parent{}>", rules - 1).unwrap();
        }
        if detail == "deep" {
            for depth in 0..16 {
                write!(input, "<p:g{depth}>").unwrap();
            }
        }
        for index in 0..records {
            let prefix = if detail == "aliases" {
                if index % 2 == 0 { "a" } else { "b" }
            } else {
                "p"
            };
            if detail == "unique" {
                // Keep the high-cardinality fixture within the 4096-name session limit.
                write!(input, "<p:u{} ok='yes'/>", index % 2048).unwrap();
            } else {
                write!(input, "<{prefix}:item ok='yes'/>").unwrap();
            }
        }
        if detail == "deep" {
            for depth in (0..16).rev() {
                write!(input, "</p:g{depth}>").unwrap();
            }
        }
        if matches!(detail, "paths" | "unions") {
            write!(input, "</p:parent{}>", rules - 1).unwrap();
        }
        input.push_str("</p:root>");
        Self {
            schema,
            events: Corpus::parse_owned(&input).unwrap(),
            input,
            records,
            patterns,
            rules,
            findings,
        }
    }

    pub(crate) fn run(&self) -> Vec<ValidationMessage> {
        self.run_bytes(usize::MAX)
    }

    pub(crate) fn run_bytes(&self, chunk_size: usize) -> Vec<ValidationMessage> {
        let mut session = self.schema.byte_validator();
        let mut messages = Vec::new();
        for chunk in self.input.as_bytes().chunks(chunk_size) {
            for finding in session.push(chunk).unwrap() {
                messages.push(finding.unwrap());
            }
        }
        for finding in session.finish().unwrap() {
            messages.push(finding.unwrap());
        }
        messages
    }

    pub(crate) fn run_events(&self) -> Vec<ValidationMessage> {
        let mut session = self.schema.validate_events();
        let messages = session
            .push_many(self.events.iter())
            .unwrap()
            .map(|finding| finding.unwrap())
            .collect();
        session.finish().unwrap();
        messages
    }

    pub(crate) fn verify(&self, detail: &str, messages: &[ValidationMessage]) {
        let expected = if self.findings {
            self.records * self.patterns
        } else {
            0
        };
        assert_eq!(messages.len(), expected);
        for (index, message) in messages.iter().enumerate() {
            let record = index / self.patterns;
            let pattern = index % self.patterns;
            assert_eq!(
                message.id(),
                Some(format!("a{pattern}-{}", self.rules - 1).as_str())
            );
            let prefix = if detail == "aliases" {
                if record.is_multiple_of(2) { "a" } else { "b" }
            } else {
                "p"
            };
            assert_eq!(message.text(), format!("item {prefix}:item end"));
            assert!(message.location().ends_with(&format!("[{}]", record + 1)));
        }
    }
}
use exemel::bench_reader::Corpus;
