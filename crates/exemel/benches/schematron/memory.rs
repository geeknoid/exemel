//! Bounded, matched allocation measurements of Schematron validation and its failure locations.
//! Fixture construction and oracle checks are excluded.
//! Set `EXEMEL_PERF_LEGACY_SCHEMATRON_LOCATIONS` to 0 and 1 in separate runs.
//! Both values have the same lookup allocation cost. Matching is identical across strategies.
//! Peaks are live requested heap bytes during validation, not process RSS or allocator arena size.
//! Zero controls keep the same XML, rule matching and assertion shape, changing only a boolean.
//! Deltas against zero include all reporting, not just locations; peak deltas are not additive.
//! Deltas between strategies isolate location/cache work. Checked measurements also parse XML.
//! Three tracked timing samples are descriptive only, not confidence intervals or Criterion timings.

#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "standalone allocation benchmark and shared allocator"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "auxiliary_memory.rs"]
mod auxiliary_memory;
#[path = "counted_navigator.rs"]
mod counted_navigator;
#[path = "shared_document.rs"]
mod shared_document;

use std::env;
use std::fmt::Write as _;

use std::hint::black_box;
use std::time::Instant;

use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator};
use exemel::schematron::{Schematron, SchematronForStreaming, ValidationItem, ValidationMessage};
use exemel::stream::adapters::StringEventReader;
use std::sync::atomic;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    width: usize,
    assertions: usize,
    mixed: bool,
    depth: usize,
    characters: bool,
    sparse: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "small_a1",
        width: 128,
        assertions: 1,
        mixed: false,
        depth: 1,
        characters: false,
        sparse: false,
    },
    Case {
        name: "small_a8",
        width: 128,
        assertions: 8,
        mixed: false,
        depth: 1,
        characters: false,
        sparse: false,
    },
    Case {
        name: "mixed_a1",
        width: 2048,
        assertions: 1,
        mixed: true,
        depth: 1,
        characters: false,
        sparse: false,
    },
    Case {
        name: "mixed_a8",
        width: 2048,
        assertions: 8,
        mixed: true,
        depth: 1,
        characters: false,
        sparse: false,
    },
    Case {
        name: "mixed_sparse_a8",
        width: 2048,
        assertions: 8,
        mixed: true,
        depth: 1,
        characters: false,
        sparse: true,
    },
    Case {
        name: "wide_sparse_a1",
        width: 16384,
        assertions: 1,
        mixed: false,
        depth: 1,
        characters: false,
        sparse: true,
    },
    Case {
        name: "text_depth1_a1",
        width: 128,
        assertions: 1,
        mixed: false,
        depth: 1,
        characters: true,
        sparse: false,
    },
    Case {
        name: "text_depth16_a8",
        width: 128,
        assertions: 8,
        mixed: false,
        depth: 16,
        characters: true,
        sparse: false,
    },
];

impl Case {
    fn xml(self) -> String {
        let mut xml = String::from("<r xmlns:p='urn:p'>");
        for _ in 1..self.depth {
            xml.push_str("<r>");
        }
        for index in 0..self.width {
            if self.characters {
                xml.push_str("text<other/><![CDATA[cdata]]><other/>");
            } else {
                let name = if self.mixed && index % 2 == 1 {
                    "p:item"
                } else {
                    "item"
                };
                let attribute = if self.sparse && index % 128 == 127 {
                    " fail='yes'"
                } else {
                    ""
                };
                write!(xml, "<{name}{attribute}/>").unwrap();
            }
        }
        for _ in 0..self.depth {
            xml.push_str("</r>");
        }
        xml
    }

    fn schema(self, zero: bool) -> Document {
        let boolean = if zero { "true()" } else { "false()" };
        let test = if self.sparse {
            format!("not(@fail) or {boolean}")
        } else {
            boolean.into()
        };
        let context = if self.characters {
            "text()"
        } else {
            "item | p:item"
        };
        let mut xml =
            format!("<schema><ns prefix='p' uri='urn:p'/><pattern><rule context=\"{context}\">");
        for index in 0..self.assertions {
            write!(
                xml,
                "<assert id='a{index}' test=\"{test}\">finding</assert>"
            )
            .unwrap();
        }
        xml.push_str("</rule></pattern></schema>");
        Document::parse(StringEventReader::from_str(&xml)).unwrap()
    }

    const fn findings(self, zero: bool) -> usize {
        if zero {
            0
        } else if self.sparse {
            self.width / 128 * self.assertions
        } else if self.characters {
            self.width * 2 * self.assertions
        } else {
            self.width * self.assertions
        }
    }

    fn expected_location(self, message: usize) -> String {
        let selected = message / self.assertions;
        let index = if self.sparse {
            (selected + 1) * 128 - 1
        } else {
            selected
        };
        let mut location = "/*[local-name()='r'][namespace-uri()=''][1]".repeat(self.depth);
        if self.characters {
            write!(location, "/text()[{}]", index + 1).unwrap();
        } else {
            let namespace = if self.mixed && index % 2 == 1 {
                "urn:p"
            } else {
                ""
            };
            let ordinal = if self.mixed { index / 2 + 1 } else { index + 1 };
            write!(
                location,
                "/*[local-name()='item'][namespace-uri()='{namespace}'][{ordinal}]"
            )
            .unwrap();
        }
        location
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Digest {
    findings: usize,
    location_bytes: usize,
    hash: u64,
}

impl Default for Digest {
    fn default() -> Self {
        Self {
            findings: 0,
            location_bytes: 0,
            hash: 0xcbf2_9ce4_8422_2325,
        }
    }
}

impl Digest {
    fn record(&mut self, message: &ValidationMessage, case: Case, oracle: bool) {
        if oracle {
            assert_eq!(message.location(), case.expected_location(self.findings));
            assert_eq!(
                message.id(),
                Some(format!("a{}", self.findings % case.assertions).as_str())
            );
            assert_eq!(message.text(), "finding");
            assert_eq!(message.diagnostics(), []);
            assert_eq!(message.properties(), []);
        }
        self.findings += 1;
        self.location_bytes += message.location().len();
        for bytes in [
            message.location().as_bytes(),
            message.id().unwrap_or_default().as_bytes(),
            message.text().as_bytes(),
        ] {
            for &byte in bytes {
                self.hash = (self.hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            self.hash = (self.hash ^ 0xff).wrapping_mul(0x0000_0100_0000_01b3);
        }
        black_box(message);
    }
}

fn general(schema: &Schematron, doc: &dyn Navigator, case: Case, oracle: bool) -> Digest {
    let mut digest = Digest::default();
    for result in schema.validate(doc) {
        let ValidationItem::Message(message) = result.unwrap() else {
            panic!("standalone fixture must not request documents");
        };
        digest.record(&message, case, oracle);
    }
    digest
}

fn checked(schema: &SchematronForStreaming, xml: &str, case: Case, oracle: bool) -> Digest {
    let mut reader = StringEventReader::from_str(xml);
    let mut validation = schema.validate_events();
    let mut digest = Digest::default();
    while let Some(event) = reader.next_event() {
        for message in validation.push(&event.unwrap()).unwrap() {
            digest.record(&message.unwrap(), case, oracle);
        }
    }
    validation.finish().unwrap();
    digest
}

fn sample(
    case: Case,
    zero: bool,
    backend: &str,
    expected: Digest,
    zero_stats: Option<alloc::Stats>,
    mut run: impl FnMut() -> Digest,
) -> alloc::Stats {
    let mut times = [0u128; 3];
    let mut measured = None;
    for time in &mut times {
        let ((actual, elapsed), stats) = alloc::measure(|| {
            let start = Instant::now();
            let digest = run();
            (digest, start.elapsed().as_nanos())
        });
        assert_eq!(actual, expected);
        assert_eq!(
            stats.live, 0,
            "fixtures must outlive measurement; output must be drained"
        );
        if let Some(previous) = measured {
            assert_eq!(
                stats, previous,
                "allocation counts and peaks must reproduce"
            );
        }
        measured = Some(stats);
        *time = elapsed;
    }
    times.sort_unstable();
    let stats = measured.unwrap();
    let control = zero_stats.unwrap_or(stats);
    let strategy = if env::var_os("EXEMEL_PERF_LEGACY_SCHEMATRON_LOCATIONS")
        .is_some_and(|value| value == "1")
    {
        "legacy"
    } else {
        "cached"
    };
    let mode = if zero {
        "zero"
    } else if case.sparse {
        "sparse"
    } else {
        "all"
    };
    println!(
        "{{\"case\":\"{}\",\"strategy\":\"{strategy}\",\"backend\":\"{backend}\",\"mode\":\"{mode}\",\"findings\":{},\"location_bytes\":{},\"checksum\":{},\"allocations\":{},\"allocated_bytes\":{},\"peak_bytes\":{},\"retained_bytes\":{},\"allocation_delta_vs_zero\":{},\"bytes_delta_vs_zero\":{},\"peak_delta_vs_zero\":{},\"tracked_median_ns\":{},\"tracked_min_ns\":{},\"tracked_max_ns\":{},\"repetitions\":3,\"oracle\":\"pass\"}}",
        case.name,
        expected.findings,
        expected.location_bytes,
        expected.hash,
        stats.allocations,
        stats.total,
        stats.peak,
        stats.live,
        stats.allocations as i128 - control.allocations as i128,
        stats.total as i128 - control.total as i128,
        stats.peak as i128 - control.peak as i128,
        times[1],
        times[0],
        times[2],
    );
    stats
}

fn main() {
    if env::var("EXEMEL_SCHEMATRON_MEMORY_GROUP").as_deref() == Ok("auxiliary") {
        auxiliary_memory::run();
        return;
    }
    let filter = env::args()
        .skip(1)
        .find(|arg| !arg.starts_with("--"))
        .unwrap_or_default();
    for &case in CASES.iter().filter(|case| case.name.contains(&filter)) {
        let xml = case.xml();
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut controls = [None; 3];
        for zero in [true, false] {
            let CompilationStep::Complete(schema) = Schematron::compile(case.schema(zero)).unwrap()
            else {
                panic!("standalone fixture");
            };
            let expected = general(&schema, &document, case, true);
            assert_eq!(expected.findings, case.findings(zero));
            assert_eq!(general(&schema, &read_only, case, true), expected);
            let counted = counted_navigator::CountedNavigator::adapt(&document);
            assert_eq!(general(&schema, &counted, case, false), expected);
            eprintln!(
                "LOCATION_MEMORY_VISITS case={} zero={zero} predecessor={} successor={}",
                case.name,
                counted
                    .provider()
                    .predecessor_calls
                    .load(atomic::Ordering::Relaxed),
                counted
                    .provider()
                    .successor_calls
                    .load(atomic::Ordering::Relaxed)
            );
            let dom_stats = sample(case, zero, "dom", expected, controls[0], || {
                general(&schema, &document, case, false)
            });
            let ro_stats = sample(case, zero, "read_only", expected, controls[1], || {
                general(&schema, &read_only, case, false)
            });
            let checked_stats = if case.characters {
                None
            } else {
                let CompilationStep::Complete(checked_schema) =
                    SchematronForStreaming::compile(case.schema(zero)).unwrap()
                else {
                    panic!("standalone checked fixture");
                };
                assert_eq!(checked(&checked_schema, &xml, case, true), expected);
                Some(sample(
                    case,
                    zero,
                    "checked_parse_and_events",
                    expected,
                    controls[2],
                    || checked(&checked_schema, &xml, case, false),
                ))
            };
            if zero {
                controls = [Some(dom_stats), Some(ro_stats), checked_stats];
            }
        }
    }
}
