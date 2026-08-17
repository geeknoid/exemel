//! Construction-inclusive comparisons at owned stylesheet and auxiliary-input boundaries.

use super::alloc;
use std::env;
use std::fs;
use std::path::PathBuf;

use super::fixture::indexed;
use bytesbuf::mem::GlobalPool;
use exemel::dom::{Document, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;

#[path = "representations.rs"]
mod private;

struct Input {
    mutable: Option<Document>,
    read_only: Option<ReadOnlyDocument>,
}

fn prepare(representation: &str, xml: &str) -> Input {
    match representation {
        "mutable" => Input {
            mutable: Some(Document::parse(StringEventReader::from_str(xml)).unwrap()),
            read_only: None,
        },
        "read_only" => Input {
            mutable: None,
            read_only: Some(ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()),
        },
        "converted" => {
            let original = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let view = ReadOnlyDocument::from_document(&original).unwrap();
            Input {
                mutable: Some(original),
                read_only: Some(view),
            }
        }
        _ => unreachable!(),
    }
}

fn compile(input: Input) -> (Stylesheet, Option<Document>) {
    let (step, original) = if let Some(document) = input.read_only {
        (Stylesheet::compile(document), input.mutable)
    } else {
        (Stylesheet::compile(input.mutable.unwrap()), None)
    };
    (step.unwrap().into_result().unwrap(), original)
}

fn transform(
    sheet: &Stylesheet,
    primary: &Document,
    documents: usize,
    expected: &[u8],
    requests: usize,
    mut load: impl FnMut() -> Input,
) {
    for _ in 0..documents {
        let memory = GlobalPool::new();
        let mut original = None;
        let mut output = Vec::new();
        let mut count = 0;
        let mut iterator = sheet.transform(primary, &memory);
        for item in &mut iterator {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
                TransformationItem::Document(request) => {
                    assert_eq!(request.location(), "aux.xml");
                    count += 1;
                    let input = load();
                    if let Some(document) = input.read_only {
                        original = input.mutable;
                        request.provide(document).unwrap();
                    } else {
                        request.provide(input.mutable.unwrap()).unwrap();
                    }
                }
                TransformationItem::Message(_) => panic!("unexpected message"),
            }
        }
        assert_eq!(count, requests);
        assert_eq!(output, expected);
        drop(iterator);
        drop(original);
    }
}

fn measure<T>(label: &str, mut operation: impl FnMut() -> T) {
    let mut samples = [0; 3];
    for sample in &mut samples {
        let start = Instant::now();
        drop(black_box(operation()));
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    let (artifact, stats) = alloc::measure(|| black_box(operation()));
    drop(artifact);
    println!(
        "seam {label} median_ns={} min_ns={} max_ns={} allocations={} total_bytes={} peak_bytes={} retained_bytes={} oracle=pass",
        samples[1], samples[0], samples[2], stats.allocations, stats.total, stats.peak, stats.live
    );
}

fn measure_prepared<I, T>(
    label: &str,
    mut prepare: impl FnMut() -> I,
    mut operation: impl FnMut(I) -> T,
) {
    let mut samples = [0; 3];
    for sample in &mut samples {
        let input = prepare();
        let start = Instant::now();
        drop(black_box(operation(input)));
        *sample = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    let input = prepare();
    let (artifact, stats) = alloc::measure(|| black_box(operation(input)));
    drop(artifact);
    // Consuming a prebuilt input can free untracked allocations. Its net peak is not a heap peak.
    println!(
        "seam {label} median_ns={} min_ns={} max_ns={} allocations={} total_bytes={} heap_scope=new_allocations_only oracle=pass",
        samples[1], samples[0], samples[2], stats.allocations, stats.total,
    );
}

fn export(name: &str, xml: &str) {
    if let Some(directory) = env::var_os("EXEMEL_CONSUMER_SEAMS_OUTPUT") {
        let directory = PathBuf::from(directory);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(name), xml).unwrap();
    }
}

pub(super) fn run() {
    if env::var_os("EXEMEL_PRIVATE_REPRESENTATIONS").is_some() {
        private::run();
        return;
    }
    let primary = Document::parse(StringEventReader::from_str("<primary/>")).unwrap();
    export("primary.xml", "<primary/>");
    for components in [10, 100, 1000] {
        let templates = indexed(components, |xml, i| {
            write!(
                xml,
                "<xsl:template name='unused{i}'><v>{i}</v></xsl:template>"
            )
        });
        let expected = format!("source-{components}");
        let xml = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
             xmlns:m='urn:metadata' m:label='{expected}'><xsl:output method='text'/>\
             <xsl:template match='/'><xsl:value-of select=\"document('')/*/@m:label\"/>\
             <xsl:text>:</xsl:text><xsl:value-of select=\"count(document('')/*/xsl:template)\"/>\
             <xsl:text>:</xsl:text><xsl:value-of select=\"document('')/*/xsl:template[last()]/v\"/>\
             </xsl:template>{templates}</xsl:stylesheet>"
        );
        let expected = format!("{expected}:{}:{}", components + 1, components - 1);
        export(&format!("stylesheet-{components}.xsl"), &xml);
        for representation in ["mutable", "read_only", "converted"] {
            let prefix = format!(
                "kind=stylesheet components={components} input_bytes={} representation={representation}",
                xml.len()
            );
            measure(&format!("{prefix} documents=0 phase=parse"), || {
                prepare(representation, &xml)
            });
            measure_prepared(
                &format!("{prefix} documents=0 phase=compile_prebuilt"),
                || prepare(representation, &xml),
                compile,
            );
            let (sheet, original) = compile(prepare(representation, &xml));
            for documents in [1, 10] {
                let run = |sheet: &Stylesheet| {
                    transform(sheet, &primary, documents, expected.as_bytes(), 0, || {
                        panic!("unexpected self-document request")
                    });
                };
                run(&sheet);
                measure(
                    &format!("{prefix} documents={documents} phase=consume"),
                    || {
                        run(&sheet);
                    },
                );
                measure(
                    &format!("{prefix} documents={documents} phase=parse_compile_consume"),
                    || {
                        let (sheet, original) = compile(prepare(representation, &xml));
                        run(&sheet);
                        drop(sheet);
                        drop(original);
                    },
                );
            }
            drop(sheet);
            drop(original);
        }
    }
    let source = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
                  <xsl:output method='text'/><xsl:template match='/'>\
                  <xsl:for-each select=\"document('aux.xml')/r/item\">\
                  <xsl:value-of select='@id'/><xsl:text>;</xsl:text>\
                  </xsl:for-each></xsl:template></xsl:stylesheet>";
    export("auxiliary.xsl", source);
    let (sheet, _) = compile(prepare("mutable", source));
    for components in [100, 10_000] {
        let children = indexed(components, |xml, i| write!(xml, "<item id='{i}'/>"));
        let xml = format!("<r>{children}</r>");
        let expected = indexed(components, |xml, i| write!(xml, "{i};"));
        export(&format!("auxiliary-{components}.xml"), &xml);
        for representation in ["mutable", "read_only", "converted"] {
            let prefix = format!(
                "kind=auxiliary components={components} input_bytes={} representation={representation}",
                xml.len()
            );
            measure(&format!("{prefix} documents=0 phase=parse"), || {
                prepare(representation, &xml)
            });
            for documents in [1, 10] {
                measure_prepared(
                    &format!("{prefix} documents={documents} phase=consume_prebuilt"),
                    || {
                        (0..documents)
                            .map(|_| prepare(representation, &xml))
                            .collect::<Vec<_>>()
                    },
                    |mut inputs| {
                        transform(&sheet, &primary, documents, expected.as_bytes(), 1, || {
                            inputs.pop().unwrap()
                        });
                        assert!(inputs.is_empty());
                    },
                );
                measure(
                    &format!("{prefix} documents={documents} phase=parse_consume"),
                    || {
                        transform(&sheet, &primary, documents, expected.as_bytes(), 1, || {
                            prepare(representation, &xml)
                        });
                    },
                );
            }
        }
    }
}
