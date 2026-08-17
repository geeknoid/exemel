//! Production per-tree composition, not a comparison against the test-only combined navigator.
//! Primary width excludes the URI list: that list lives in one schema fragment.
//! Every auxiliary has32 children; only the count of fresh expanded names changes.
//! Arc-backed input documents stay alive outside measurement. The timed operation includes
//! fragment materialization, request handling, size checks, mapping, name assertions and reports.
//! External-provider identity admission is included in each request's measured work.
//! Core navigator methods are forwarded; optional native lookup accelerators are not.
//! An untimed reporting schema verifies every matched child name and count before timing.

use super::{alloc, shared_document::SharedDocument};
use exemel::dom::Document;
use exemel::dom::SourceDocument;
use exemel::schematron::{Schematron, ValidationItem, ValidationOptions};
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

struct Fixture {
    schema: Schematron,
    oracle_schema: Schematron,
    primary: Document,
    documents: Vec<SharedDocument>,
    uris: Vec<String>,
    options: ValidationOptions,
    fresh: usize,
}

impl Fixture {
    fn new(primary_width: usize, appends: usize, fresh: usize) -> Self {
        let primary = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "<padding/>".repeat(primary_width))),
        ))
        .unwrap();
        let mut source = String::from("<schema><let name='uris'><list>");
        let mut documents = Vec::new();
        let mut uris = Vec::new();
        for append in 0..appends {
            let uri = format!("doc{append:04}");
            write!(source, "<u>{uri}</u>").unwrap();
            let mut xml = format!("<aux xmlns:n='urn:n' marker='{uri}'>");
            uris.push(uri);
            for child in 0..32 {
                let number = if child < fresh {
                    32 + append * 32 + child
                } else {
                    child
                };
                write!(xml, "<n:n{number:08} expected='n:n{number:08}'/>").unwrap();
            }
            xml.push_str("</aux>");
            documents.push(SharedDocument(Arc::new(
                Document::parse(StringEventReader::from_str(&xml)).unwrap(),
            )));
        }
        source.push_str(
            "</list></let><pattern documents='$uris/list/u'>
             <rule context='aux'><report id='progress' test='true()'><value-of select='@marker'/></report></rule>
             <rule context='aux/*'><assert test='name() = @expected'>incorrect translated name</assert></rule>
             </pattern></schema>",
        );
        let oracle_source = source.replace(
            "incorrect translated name</assert>",
            "incorrect translated name</assert><report id='name' test='true()'><name/></report>",
        );
        let oracle_schema = Schematron::compile(
            Document::parse(StringEventReader::from_str(&oracle_source)).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let schema =
            Schematron::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        Self {
            schema,
            oracle_schema,
            primary,
            documents,
            uris,
            options: ValidationOptions::default().with_max_referenced_documents(appends),
            fresh,
        }
    }

    fn run(&self, oracle: bool) -> (usize, usize, usize, usize) {
        let mut requests = 0;
        let mut reports = 0;
        let mut first_request_live = 0;
        let mut last_report_live = 0;
        let mut names = 0;
        let schema = if oracle {
            &self.oracle_schema
        } else {
            &self.schema
        };
        let mut validator = schema.validate_with_options(&self.primary, self.options.clone());
        for item in validator.by_ref() {
            match item.unwrap() {
                ValidationItem::Document(request) => {
                    assert_eq!(request.location(), self.uris[requests]);
                    assert_eq!(reports, requests);
                    if oracle {
                        assert_eq!(names, requests * 32);
                    }
                    if requests == 0 {
                        first_request_live = alloc::snapshot().live;
                    }
                    request
                        .provide(SourceDocument::new(self.documents[requests].clone()).unwrap())
                        .unwrap();
                    requests += 1;
                }
                ValidationItem::Message(message) => {
                    if message.id() == Some("name") {
                        assert!(oracle);
                        let append = names / 32;
                        let child = names % 32;
                        let number = if child < self.fresh {
                            32 + append * 32 + child
                        } else {
                            child
                        };
                        assert_eq!(message.text(), format!("n:n{number:08}"));
                        names += 1;
                        continue;
                    }
                    assert_eq!(message.id(), Some("progress"), "{message:?}");
                    assert_eq!(message.text(), self.uris[reports]);
                    assert_eq!(
                        message.location(),
                        "/*[local-name()='aux'][namespace-uri()=''][1]"
                    );
                    reports += 1;
                    assert_eq!(reports, requests);
                    last_report_live = alloc::snapshot().live;
                    black_box(message);
                }
            }
        }
        assert_eq!(requests, self.documents.len());
        assert_eq!(reports, self.documents.len());
        assert_eq!(names, if oracle { 32 * requests } else { 0 });
        assert!(validator.next().is_none());
        (requests, reports, first_request_live, last_report_live)
    }
}

pub(super) fn run() {
    for primary_width in [0, 4096] {
        for appends in [0, 1, 10, 100, 1000] {
            for fresh in [0, 1, 8, 32] {
                if appends == 0 && fresh != 0 {
                    continue;
                }
                let fixture = Fixture::new(primary_width, appends, fresh);
                fixture.run(true);
                fixture.run(false);
                let mut times = [0u128; 3];
                let mut previous = None;
                for time in &mut times {
                    let ((outcome, elapsed), stats) = alloc::measure(|| {
                        let start = Instant::now();
                        let outcome = fixture.run(false);
                        (outcome, start.elapsed().as_nanos())
                    });
                    assert_eq!(stats.live, 0, "prepared documents must outlive measurement");
                    if let Some(prior) = previous {
                        assert_eq!((outcome, stats), prior);
                    }
                    previous = Some((outcome, stats));
                    *time = elapsed;
                }
                times.sort_unstable();
                let ((requests, reports, first_live, last_live), stats) = previous.unwrap();
                println!(
                    "{{\"group\":\"auxiliary\",\"strategy\":\"production_per_tree\",\"primary_width\":{primary_width},\"auxiliary_width\":32,\"appends\":{appends},\"fresh_names_per_append\":{fresh},\"schema_fragments\":1,\"requests\":{requests},\"reports\":{reports},\"oracle_child_reports\":{},\"allocations\":{},\"allocated_bytes\":{},\"peak_bytes\":{},\"retained_bytes\":{},\"live_at_first_request\":{first_live},\"live_at_last_report\":{last_live},\"tracked_median_ns\":{},\"tracked_min_ns\":{},\"tracked_max_ns\":{},\"repetitions\":3,\"oracle\":\"pass\"}}",
                    32 * appends,
                    stats.allocations,
                    stats.total,
                    stats.peak,
                    stats.live,
                    times[1],
                    times[0],
                    times[2],
                );
            }
        }
    }
}
