#![expect(clippy::panic, reason = "benchmark fixture assertions")]
//! Reproducible local writer measurements; no performance assertions or CI gate.
#![expect(clippy::unwrap_used, reason = "standalone benchmark")]

#[cfg(feature = "xslt")]
#[path = "../../tests/xslt/support/collected.rs"]
mod xslt_collected;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::Instant;
#[cfg(feature = "xslt")]
use xslt_collected::CollectTransform as _;

#[cfg(feature = "catalog")]
use exemel::Catalog;
use exemel::bench_reader;
use exemel::schematron::Schematron;
#[path = "../serialization/support/events.rs"]
#[expect(dead_code, reason = "this benchmark does not reborrow fixture events")]
mod event_fixture;
use event_fixture::{element, qualified};
use exemel::compile::CompilationStep;
use exemel::dom::ElementHandle;
use exemel::dom::NodeHandle;
#[cfg(feature = "xslt")]
use exemel::dom::SourceDocument;
use exemel::model::EventKind;
use exemel::schematron::MessageKind;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
#[cfg(feature = "xslt")]
use exemel::xslt;
#[cfg(feature = "xslt")]
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use exemel::{model::XmlEvent, model::XmlName};
use exemel::{stream::WriterOptions, stream::adapters::IoEventWriter};
use std::str;
use {exemel::dom::Document, exemel::dom::Navigator, exemel::dom::ReadOnlyDocument};

#[path = "../support/alloc.rs"]
mod alloc;
#[cfg(feature = "xslt")]
#[path = "../xslt/auxiliary.rs"]
mod auxiliary;
#[cfg(feature = "xsd")]
#[path = "../xsd/compiler_phases.rs"]
mod compiler_phases;
#[cfg(feature = "xslt")]
#[path = "consumer_delivery.rs"]
mod consumer_seams;
#[expect(dead_code, reason = "shared pinned corpus has unrelated generators")]
#[path = "../support/corpus.rs"]
mod corpus;
#[path = "../dom/support/counting_navigator.rs"]
mod counting_nav;
#[cfg(any(feature = "xsd", feature = "xslt"))]
#[path = "../support/fixture.rs"]
mod fixture;
#[cfg(all(
    feature = "c14n",
    feature = "xsd",
    feature = "schematron",
    feature = "xslt"
))]
#[path = "incremental.rs"]
mod incremental;
#[path = "../support/translation.rs"]
mod translation;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn selected(group: &str, case: &str) -> bool {
    env::var("EXEMEL_PERF_CASE").map_or(true, |wanted| wanted == format!("{group}:{case}"))
}

#[cfg(feature = "catalog")]
#[expect(
    clippy::too_many_lines,
    reason = "benchmark cases share setup and reporting"
)]
fn catalog() {
    const NS: &str = "urn:oasis:names:tc:entity:xmlns:xml:catalog";
    for size in [4, 64, 512] {
        let mut xml = format!(r#"<catalog xmlns="{NS}">"#);
        for i in 0..size {
            for (tag, key) in [
                ("system", "systemId"),
                ("public", "publicId"),
                ("uri", "name"),
            ] {
                write!(xml, r#"<{tag} {key}="id{i}" uri="result{i}"/>"#)
                    .expect("writing to a String cannot fail");
            }
        }
        xml.push_str("</catalog>");
        let cat = Catalog::parse(&xml, |_| Ok(None)).unwrap();
        for (kind, resolve) in [
            (
                "system",
                (|c: &Catalog, k: &str| c.resolve_system(k))
                    as fn(&Catalog, &str) -> Option<String>,
            ),
            ("public", |c: &Catalog, k: &str| c.resolve_public(k)),
            ("uri", |c: &Catalog, k: &str| c.resolve_uri(k)),
        ] {
            for (case, key, expected) in [
                ("first", "id0".to_string(), Some("result0".to_string())),
                (
                    "late",
                    format!("id{}", size - 1),
                    Some(format!("result{}", size - 1)),
                ),
                ("miss", "absent".to_string(), None),
            ] {
                let label = format!("exact:{kind}:{size}:{case}");
                if selected("catalog", &label) {
                    measure_catalog(&label, &cat, &key, expected.as_deref(), resolve);
                }
            }
        }
    }

    for (kind, tag, key_attr, start_attr, resolve) in [
        (
            "system",
            "delegateSystem",
            "systemId",
            "systemIdStartString",
            (|c: &Catalog, k: &str| c.resolve_system(k)) as fn(&Catalog, &str) -> Option<String>,
        ),
        (
            "public",
            "delegatePublic",
            "publicId",
            "publicIdStartString",
            |c: &Catalog, k: &str| c.resolve_public(k),
        ),
        (
            "uri",
            "delegateURI",
            "name",
            "uriStartString",
            |c: &Catalog, k: &str| c.resolve_uri(k),
        ),
    ] {
        let exact_tag = if kind == "uri" { "uri" } else { kind };
        for size in [4, 16, 64] {
            let mut xml = format!(r#"<catalog xmlns="{NS}">"#);
            for i in 0..size {
                write!(xml, r#"<{tag} {start_attr}="urn:x:" catalog="d{i}.xml"/>"#)
                    .expect("writing to a String cannot fail");
            }
            write!(
                xml,
                r#"<{tag} {start_attr}="urn:x:specific:" catalog="specific.xml"/>"#
            )
            .expect("writing to a String cannot fail");
            xml.push_str("</catalog>");
            let load = |href: &str| {
                if href == "specific.xml" {
                    return Some(format!(
                        r#"<catalog xmlns="{NS}"><{exact_tag} {key_attr}="urn:x:specific:item" uri="specific"/></catalog>"#
                    ));
                }
                let i = href
                    .strip_prefix('d')?
                    .strip_suffix(".xml")?
                    .parse::<usize>()
                    .ok()?;
                let key = if i == size - 1 {
                    "urn:x:late".to_string()
                } else {
                    format!("urn:x:other{i}")
                };
                Some(format!(
                    r#"<catalog xmlns="{NS}"><{exact_tag} {key_attr}="{key}" uri="result{i}"/></catalog>"#
                ))
            };
            let cat = Catalog::parse(&xml, |href| Ok(load(href))).unwrap();
            for (case, key, expected) in [
                ("late", "urn:x:late", Some(format!("result{}", size - 1))),
                (
                    "overlap",
                    "urn:x:specific:item",
                    Some("specific".to_string()),
                ),
                ("miss", "urn:x:absent", None),
            ] {
                let label = format!("delegate:{kind}:{size}:{case}");
                if selected("catalog", &label) {
                    measure_catalog(&label, &cat, key, expected.as_deref(), resolve);
                }
            }
        }
    }
}

#[cfg(feature = "catalog")]
fn measure_catalog(
    label: &str,
    cat: &Catalog,
    key: &str,
    expected: Option<&str>,
    resolve: fn(&Catalog, &str) -> Option<String>,
) {
    let mut samples = Vec::with_capacity(7);
    for _ in 0..7 {
        let start = Instant::now();
        for _ in 0..1_000 {
            let result = black_box(resolve(black_box(cat), black_box(key)));
            assert_eq!(result.as_deref(), expected, "{label}");
        }
        samples.push(start.elapsed().as_secs_f64() * 1_000_000.);
    }
    samples.sort_by(f64::total_cmp);
    let (result, stats) = alloc::measure(|| resolve(black_box(cat), black_box(key)));
    assert_eq!(result.as_deref(), expected, "{label}");
    println!(
        "catalog {label} ns/lookup={:.1} range=[{:.1},{:.1}] alloc/lookup={} peak_bytes={}",
        samples[3], samples[0], samples[6], stats.allocations, stats.peak
    );
}

fn translation_allocations() {
    for (text, mapping) in [(64, 5), (64, 96), (4096, 5), (4096, 96)] {
        let (document, xpath, expected_len) = translation::translation_fixture(text, mapping);
        let (length, stats) = alloc::measure(|| {
            xpath
                .evaluate(black_box(&document).root().as_node())
                .unwrap()
                .into_string(&document)
                .len()
        });
        assert_eq!(length, expected_len);
        println!(
            "translate text={text} mapping={mapping} alloc/eval={} total_bytes={} peak_bytes={}",
            stats.allocations, stats.total, stats.peak
        );
    }
}

fn consumer_representations() {
    use corpus::Shape;

    let schema = Document::parse(StringEventReader::from_str(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
            <pattern><rule context="/*">
              <report test="true()">descendants=<value-of select="count(descendant::*)"/></report>
            </rule></pattern>
          </schema>"#,
    ))
    .map_err(exemel::schematron::CompilationError::from)
    .and_then(compile_schematron)
    .unwrap();
    for shape in Shape::ALL {
        for size in [4096, 131_072, corpus::DEFAULT_SIZE] {
            let input = corpus::document(shape, size);
            if !selected("consumer", &format!("{}:{size}", shape.name())) {
                continue;
            }
            if let Some(directory) = env::var_os("EXEMEL_CONSUMER_INPUT_OUTPUT") {
                let directory = PathBuf::from(directory);
                fs::create_dir_all(&directory).unwrap();
                fs::write(
                    directory.join(format!("{}-{size}.xml", shape.name())),
                    &input,
                )
                .unwrap();
            }
            let mutable = Document::parse(StringEventReader::from_str(&input)).unwrap();
            let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&input)).unwrap();
            let expected_report = schema.collect_validation(&mutable).unwrap();
            let mut reader = StringEventReader::from_str(&input);
            let mut elements = 0;
            while let Some(event) = reader.next_event() {
                if matches!(event.unwrap().kind(), EventKind::StartElement { .. }) {
                    elements += 1;
                }
            }
            assert_eq!(
                (&expected_report)
                    .into_iter()
                    .map(|message| message.text().to_owned())
                    .collect::<Vec<_>>(),
                [format!("descendants={}", elements - 1)]
            );
            assert_eq!(
                schema.collect_validation(&read_only).unwrap(),
                expected_report
            );
            for phase in [
                "parse_mutable",
                "parse_read_only",
                "convert",
                "consume_mutable",
                "consume_read_only",
            ] {
                let mut samples = Vec::with_capacity(3);
                let operation = || match phase {
                    "parse_mutable" => {
                        drop(black_box(
                            Document::parse(StringEventReader::from_str(&input)).unwrap(),
                        ));
                    }
                    "parse_read_only" => {
                        drop(black_box(
                            ReadOnlyDocument::parse(StringEventReader::from_str(&input)).unwrap(),
                        ));
                    }
                    "convert" => drop(black_box(
                        ReadOnlyDocument::from_document(&mutable).unwrap(),
                    )),
                    "consume_mutable" => {
                        drop(black_box(schema.collect_validation(&mutable).unwrap()));
                    }
                    _ => drop(black_box(schema.collect_validation(&read_only).unwrap())),
                };
                for _ in 0..3 {
                    let start = Instant::now();
                    operation();
                    samples.push(start.elapsed().as_nanos());
                }
                samples.sort_unstable();
                let ((), stats) = alloc::measure(operation);
                println!(
                    "consumer shape={} bytes={} phase={phase} median_ns={} min_ns={} max_ns={} alloc={} peak_bytes={} retained_bytes={}",
                    shape.name(),
                    input.len(),
                    samples[1],
                    samples[0],
                    samples[2],
                    stats.allocations,
                    stats.peak,
                    stats.live,
                );
            }
            let mut expected = None;
            for representation in ["mutable", "read_only", "mutable_then_read_only"] {
                let parse_and_validate = |xml: &str| {
                    if representation == "mutable" {
                        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
                        schema.collect_validation(&doc).unwrap()
                    } else if representation == "read_only" {
                        let doc =
                            ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
                        schema.collect_validation(&doc).unwrap()
                    } else {
                        let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
                        let doc = ReadOnlyDocument::from_document(&source).unwrap();
                        schema.collect_validation(&doc).unwrap()
                    }
                };
                let report = parse_and_validate(&input);
                assert!(
                    report.is_valid(),
                    "shape={shape:?} representation={representation}"
                );
                if let Some(other) = &expected {
                    assert_eq!(&report, other, "shape={shape:?}");
                } else {
                    expected = Some(report);
                }
                for documents in [1, 10] {
                    let mut samples = Vec::with_capacity(3);
                    let operation = || {
                        for _ in 0..documents {
                            drop(black_box(parse_and_validate(black_box(&input))));
                        }
                    };
                    for _ in 0..3 {
                        let start = Instant::now();
                        operation();
                        samples.push(start.elapsed().as_nanos());
                    }
                    samples.sort_unstable();
                    let ((), stats) = alloc::measure(operation);
                    println!(
                        "consumer shape={} bytes={} representation={representation} documents={documents} median_ns={} min_ns={} max_ns={} alloc={} total_bytes={} peak_bytes={} retained_bytes={} oracle=pass",
                        shape.name(),
                        input.len(),
                        samples[1],
                        samples[0],
                        samples[2],
                        stats.allocations,
                        stats.total,
                        stats.peak,
                        stats.live
                    );
                }
            }
        }
    }
}

fn write_tag(attrs: &[(XmlName<'_>, &str)]) -> exemel::Result<Vec<u8>> {
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::with_options(
        Vec::with_capacity(attrs.len() * 20 + 32),
        WriterOptions::default()
            .with_write_declaration(false)
            .with_fragments(true),
        &memory,
    );
    element!(
        root,
        end,
        XmlName::new("root"),
        attrs,
        &[(Some("a"), "urn:same"), (Some("b"), "urn:same")],
    );
    writer.push(&root)?;
    writer.push(&end)?;
    writer.finish()?;
    Ok(writer.into_inner().unwrap())
}

fn run(width: usize, duplicate: bool) {
    let names: Vec<String> = (0..width).map(|i| format!("attr{i}")).collect();
    let mut attrs: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            (
                qualified(name, "urn:same", if i % 2 == 0 { "a" } else { "b" }),
                "escaped & value",
            )
        })
        .collect();
    if duplicate {
        attrs[width - 1].0.local = &names[0];
        attrs[width - 1].0.prefix = Some("b");
    }
    let expected = write_tag(&attrs);
    if duplicate {
        assert!(
            expected.is_err(),
            "expanded names in the same URI must collide"
        );
    } else {
        let bytes = expected.as_ref().unwrap();
        let xml = str::from_utf8(bytes).unwrap();
        assert_eq!(xml.matches("=\"escaped &amp; value\"").count(), width);
    }
    if width > 32 {
        let previous = attrs[width - 1];
        attrs[width - 1].0 = XmlName::new(&names[0]);
        assert!(
            write_tag(&attrs).is_ok(),
            "namespaced and unprefixed attributes have different expanded names"
        );
        attrs[width - 1] = previous;
    }

    measure_tag(width, duplicate, &attrs);
}

fn writer_mixed() {
    let attrs = [
        (XmlName::new("id"), "42"),
        (XmlName::new("status"), "ok & ready"),
        (XmlName::new("label"), "a < b"),
    ];
    element!(root, root_end, XmlName::new("root"), &[], &[]);
    element!(item, item_end, XmlName::new("item"), &attrs, &[]);
    let emit = || {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::with_options(
            Vec::with_capacity(1_200_000),
            WriterOptions::default()
                .with_write_declaration(false)
                .with_fragments(true),
            &memory,
        );
        writer.push(&root).unwrap();
        for _ in 0..10_000 {
            writer.push(&item).unwrap();
            writer
                .push(&XmlEvent::text("The quick brown fox & the lazy dog."))
                .unwrap();
            writer.push(&item_end).unwrap();
        }
        writer.push(&root_end).unwrap();
        {
            writer.finish().unwrap();
            writer.into_inner().unwrap()
        }
    };
    let expected = emit();
    let xml = str::from_utf8(&expected).unwrap();
    let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(document.resolve(root).unwrap().children().count(), 10_000);
    assert_eq!(xml.matches("status=\"ok &amp; ready\"").count(), 10_000);
    let mut ms = Vec::with_capacity(7);
    for _ in 0..7 {
        let start = Instant::now();
        assert_eq!(black_box(emit()), expected);
        ms.push(start.elapsed().as_secs_f64() * 1_000.);
    }
    ms.sort_by(f64::total_cmp);
    let (_, stats) = alloc::measure(emit);
    println!(
        "writer mixed bytes={} tags=10000 ms={:.2} range=[{:.2},{:.2}] mib/s={:.1} alloc={} peak_bytes={}",
        expected.len(),
        ms[3],
        ms[0],
        ms[6],
        f64::from(u32::try_from(expected.len()).unwrap()) / 1_048_576. / (ms[3] / 1000.),
        stats.allocations,
        stats.peak
    );
}

fn measure_tag(width: usize, duplicate: bool, attrs: &[(XmlName<'_>, &str)]) {
    let samples = 7;
    let iterations = if width > 128 { 400 } else { 2_000 };
    let mut timings = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        for _ in 0..iterations {
            let output = write_tag(black_box(attrs));
            assert_eq!(output.is_ok(), !duplicate);
            let _ = black_box(output);
        }
        timings.push(start.elapsed().as_secs_f64() * 1_000_000_000. / f64::from(iterations));
    }
    timings.sort_by(f64::total_cmp);
    let (_, stats) = alloc::measure(|| black_box(write_tag(black_box(attrs))));
    println!(
        "writer width={width} duplicate={duplicate} ns/tag={:.1} range=[{:.1},{:.1}] alloc/tag={} peak_bytes={}",
        timings[samples / 2],
        timings[0],
        timings[samples - 1],
        stats.allocations,
        stats.peak
    );
}

fn reader() {
    use corpus::Shape;
    type ReaderPath = fn(&str) -> usize;

    let known = [
        [33_160, 143_575, 0],
        [44_508, 208_930, 0],
        [1, 0, 0],
        [29_641, 62_990, 148_205],
    ];
    let paths: [(&str, ReaderPath); 3] = [
        ("raw_count", bench_reader::raw_start_count),
        ("cooked_attributes", |xml| {
            bench_reader::raw_attribute_value_bytes(xml, true)
        }),
        (
            "resolved_namespaces",
            bench_reader::resolved_element_uri_bytes,
        ),
    ];
    for (shape_index, shape) in Shape::ALL.into_iter().enumerate() {
        let xml = corpus::default_document(shape);
        for (path_index, (name, path)) in paths.into_iter().enumerate() {
            let expected = path(&xml);
            assert_eq!(expected, known[shape_index][path_index]);
            let mut ns = Vec::with_capacity(7);
            for _ in 0..7 {
                let started = Instant::now();
                let result = black_box(path(black_box(&xml)));
                assert_eq!(result, expected);
                ns.push(started.elapsed().as_secs_f64() * 1_000_000_000.);
            }
            ns.sort_by(f64::total_cmp);
            let (actual, stats) = alloc::measure(|| path(black_box(&xml)));
            assert_eq!(actual, expected);
            println!(
                "reader shape={} bytes={} path={name} checksum={expected} us={:.1} range=[{:.1},{:.1}] mib/s={:.1} alloc={} peak_bytes={}",
                shape.name(),
                xml.len(),
                ns[3] / 1000.,
                ns[0] / 1000.,
                ns[6] / 1000.,
                f64::from(u32::try_from(xml.len()).unwrap()) * 1000. / ns[3] / 1_048_576.
                    * 1_000_000.,
                stats.allocations,
                stats.peak
            );
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "benchmark cases share setup and reporting"
)]
fn reverse_axes() {
    for size in [16, 64, 128, 256] {
        for (name, groups) in [("fully", 1), ("partly", 4), ("disjoint", size)] {
            if !selected("xpath", &format!("{name}:{size}")) {
                continue;
            }
            let mut xml = String::from("<root>");
            for group in 0..groups {
                xml.push_str("<group>");
                for i in 0..size / groups {
                    write!(xml, "<item id=\"{}\"/>", group * (size / groups) + i)
                        .expect("writing to a String cannot fail");
                }
                for _ in 0..size / groups {
                    xml.push_str("<tail/>");
                }
                xml.push_str("</group>");
            }
            xml.push_str("</root>");
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let query = XPath::compile("//tail/preceding-sibling::item").unwrap();
            let expected: Vec<_> = (0..size).map(|i| i.to_string()).collect();
            let check = |nodes: &[NodeHandle]| {
                let actual: Vec<_> = nodes
                    .iter()
                    .map(|&node| {
                        document
                            .resolve(node)
                            .unwrap()
                            .as_element()
                            .unwrap()
                            .attribute("id")
                            .unwrap()
                            .into_owned()
                    })
                    .collect();
                assert_eq!(actual, expected);
            };
            check(&query.select_nodes(document.root().as_node()).unwrap());
            let counting = counting_nav::CountingNav::adapt(&document);
            let counted = query.select_nodes(counting.root()).unwrap();
            check(&counted);
            let visits = counting.provider().visits();
            let mut timings = Vec::with_capacity(7);
            for _ in 0..7 {
                let started = Instant::now();
                let nodes = query
                    .select_nodes(black_box(&document).root().as_node())
                    .unwrap();
                check(black_box(&nodes));
                timings.push(started.elapsed().as_secs_f64() * 1_000_000.);
            }
            timings.sort_by(f64::total_cmp);
            let (nodes, stats) = alloc::measure(|| {
                query
                    .select_nodes(black_box(&document).root().as_node())
                    .unwrap()
            });
            check(&nodes);
            println!(
                "xpath shape={name} items={size} tails={size} us={:.1} range=[{:.1},{:.1}] visits={visits} alloc={} peak_bytes={}",
                timings[3], timings[0], timings[6], stats.allocations, stats.peak
            );

            let tails = XPath::compile("//tail").unwrap();
            let candidate = || {
                let mut last_per_parent = BTreeMap::new();
                let tails_found = tails.select_nodes(document.root().as_node()).unwrap();
                for &tail in &tails_found {
                    last_per_parent.insert(
                        document.resolve(tail).unwrap().parent().unwrap().handle(),
                        tail,
                    );
                }
                if tails_found.len() == last_per_parent.len() {
                    return (
                        query.select_nodes(document.root().as_node()).unwrap(),
                        0,
                        true,
                    );
                }
                let mut union = Vec::new();
                let mut visits = 0usize;
                for tail in last_per_parent.values() {
                    let mut prev = document.resolve(*tail).unwrap().prev_sibling();
                    while let Some(node) = prev {
                        visits += 1;
                        if node.local_name() == Some("item") {
                            union.push(node.handle());
                        }
                        prev = node.prev_sibling();
                    }
                }
                union.sort_by(|a, b| {
                    document
                        .resolve(*a)
                        .unwrap()
                        .document_order(document.resolve(*b).unwrap())
                        .unwrap()
                });
                (union, visits, false)
            };
            assert_eq!(candidate().0, nodes);
            let mut candidate_times = Vec::with_capacity(7);
            for _ in 0..7 {
                let started = Instant::now();
                let (ordered, _, _) = black_box(candidate());
                candidate_times.push(started.elapsed().as_secs_f64() * 1_000_000.);
                assert_eq!(ordered, nodes);
            }
            candidate_times.sort_by(f64::total_cmp);
            let ((ordered, candidate_visits, fallback), candidate_alloc) =
                alloc::measure(candidate);
            assert_eq!(ordered, nodes);
            println!(
                "xpath-union shape={name} items={size} us={:.1} range=[{:.1},{:.1}] visits={candidate_visits} fallback={fallback} alloc={} peak_bytes={}",
                candidate_times[3],
                candidate_times[0],
                candidate_times[6],
                candidate_alloc.allocations,
                candidate_alloc.peak
            );
        }
    }
}

fn schematron() {
    for nodes in [256, 2_048, 16_384] {
        let mut xml = String::from("<catalog>");
        for i in 0..nodes {
            write!(xml, "<item bucket=\"{}\"/>", i % 128).expect("writing to a String cannot fail");
        }
        xml.push_str("</catalog>");
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for rules in [8, 32, 128] {
            for selective in [false, true] {
                if !selected("schematron", &format!("{nodes}:{rules}:{selective}")) {
                    continue;
                }
                let mut schema = String::from(
                    r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#,
                );
                for i in 0..rules {
                    if selective {
                        write!(schema, r#"<rule context="item[@bucket='{i}']"><report id="r{i}" test="true()">hit</report></rule>"#).expect("writing to a String cannot fail");
                    } else {
                        write!(schema, r#"<rule context="item"><report id="r{i}" test="true()">hit</report></rule>"#).expect("writing to a String cannot fail");
                    }
                }
                schema.push_str("</pattern></schema>");
                let compiled = Document::parse(StringEventReader::from_str(&schema))
                    .map_err(exemel::schematron::CompilationError::from)
                    .and_then(compile_schematron)
                    .unwrap();
                let expected = if selective {
                    nodes * rules / 128
                } else {
                    nodes
                };
                let verify = |ids: &[&str]| {
                    assert_eq!(ids.len(), expected);
                    for (index, id) in ids.iter().enumerate() {
                        let expected_rule = if selective { index % rules } else { 0 };
                        assert_eq!(*id, format!("r{expected_rule}"));
                    }
                };
                let report = compiled.collect_validation(&source).unwrap();
                assert!(report.messages().all(|message| {
                    message.text() == "hit"
                        && message.test() == "true()"
                        && message.kind() == MessageKind::Report
                }));
                verify(
                    &report
                        .messages()
                        .map(|message| message.id().unwrap())
                        .collect::<Vec<_>>(),
                );
                let counting = counting_nav::CountingNav::adapt(&source);
                let counted = compiled.collect_validation(&counting).unwrap();
                assert!(counted.messages().eq(report.messages()));
                let visits_report = counting.provider().visits();
                let quiet = Document::parse(StringEventReader::from_str(
                    &(schema.replace("true()", "false()")),
                ))
                .map_err(exemel::schematron::CompilationError::from)
                .and_then(compile_schematron)
                .unwrap();
                let context_nav = counting_nav::CountingNav::adapt(&source);
                assert!(
                    quiet
                        .collect_validation(&context_nav)
                        .unwrap()
                        .messages()
                        .next()
                        .is_none()
                );
                let visits_context = context_nav.provider().visits();
                let mut times = Vec::with_capacity(3);
                for _ in 0..3 {
                    let started = Instant::now();
                    let report = compiled.collect_validation(black_box(&source)).unwrap();
                    times.push(started.elapsed().as_secs_f64() * 1_000.);
                    assert_eq!(report.messages().len(), expected);
                }
                times.sort_by(f64::total_cmp);
                let (_, stats) =
                    alloc::measure(|| compiled.collect_validation(black_box(&source)).unwrap());
                println!(
                    "schematron nodes={nodes} rules={rules} selective={selective} ms={:.2} range=[{:.2},{:.2}] visits_context={visits_context} visits_report={visits_report} alloc={} peak_bytes={}",
                    times[1], times[0], times[2], stats.allocations, stats.peak
                );
            }
        }
    }
}

fn packed_builder() {
    for unique in [false, true] {
        let children: Vec<_> = (0..4096)
            .map(|i| {
                (
                    if unique {
                        format!("item{i}")
                    } else {
                        "item".to_string()
                    },
                    format!("long fixed value {i:0248}"),
                )
            })
            .collect();
        let construct_mutable = || {
            let mut document = Document::new().unwrap();
            document
                .append_element_with("root", |root| {
                    for (name, value) in &children {
                        root.append_element_with(name, |child| child.set_text(value))?;
                    }
                    Ok(root)
                })
                .unwrap();
            document
        };
        let construct = || ReadOnlyDocument::from_document(&construct_mutable()).unwrap();
        let xml = construct_mutable().to_xml_string().unwrap();
        assert_eq!(xml, construct().to_xml_string().unwrap());
        let mut ms = Vec::with_capacity(5);
        for _ in 0..5 {
            let started = Instant::now();
            let built = black_box(construct());
            assert!(built.document_element_handle().is_some());
            ms.push(started.elapsed().as_secs_f64() * 1_000.);
        }
        ms.sort_by(f64::total_cmp);
        let (_, stats) = alloc::measure(construct);
        println!(
            "dom shape=wide unique={unique} xml_bytes={} route=fluent-convert ms={:.2} range=[{:.2},{:.2}] alloc={} peak_bytes={} retained_bytes={}",
            xml.len(),
            ms[2],
            ms[0],
            ms[4],
            stats.allocations,
            stats.peak,
            stats.live
        );
    }
}

fn packed_deep() {
    let block = "x".repeat(32 * 1024);
    for unique in [false, true] {
        let construct_mutable = || {
            let mut document = Document::new().unwrap();
            let mut parent = document.append_element("root").unwrap().handle();
            for depth in 0..32 {
                let name = if unique {
                    format!("n{depth}")
                } else {
                    "n".to_owned()
                };
                let mut node = document
                    .edit(parent.as_node())
                    .unwrap()
                    .into_element()
                    .unwrap();
                let mut child = node.append_element(name).unwrap();
                child.set_text(&block).unwrap();
                parent = child.handle();
            }
            document
                .edit(parent.as_node())
                .unwrap()
                .append_text(&block)
                .unwrap();
            document
        };
        let construct = || ReadOnlyDocument::from_document(&construct_mutable()).unwrap();
        let output = construct_mutable().to_xml_string().unwrap();
        assert_eq!(output, construct().to_xml_string().unwrap());
        let mut ms = Vec::with_capacity(7);
        for _ in 0..7 {
            let started = Instant::now();
            assert!(black_box(construct()).document_element_handle().is_some());
            ms.push(started.elapsed().as_secs_f64() * 1_000.);
        }
        ms.sort_by(f64::total_cmp);
        let (_, stats) = alloc::measure(construct);
        println!(
            "dom shape=deep unique={unique} xml_bytes={} route=fluent-convert ms={:.3} range=[{:.3},{:.3}] alloc={} peak_bytes={} retained_bytes={}",
            output.len(),
            ms[3],
            ms[0],
            ms[6],
            stats.allocations,
            stats.peak,
            stats.live
        );
    }
}

#[cfg(feature = "xslt")]
fn xslt_shared_index(
    source: &Document,
    counting: &SourceDocument<counting_nav::CountingNav<'_>>,
    templates: usize,
    selective: bool,
) -> (Vec<u32>, Vec<Vec<u32>>) {
    let mut slots = Vec::new();
    let mut lists = Vec::new();
    for node in counting.root().descendants() {
        if node.local_name() != Some("item") || node.namespace_uri().is_some() {
            continue;
        }
        let bucket = selective.then(|| {
            node.as_element()
                .unwrap()
                .attribute("bucket")
                .unwrap()
                .parse::<usize>()
                .unwrap()
        });
        if bucket.is_some_and(|bucket| bucket >= templates) {
            continue;
        }
        let ordinal = source.resolve(node.handle()).unwrap().node_ordinal();
        if ordinal >= slots.len() {
            slots.resize(ordinal + 1, u32::MAX);
        }
        slots[ordinal] = u32::try_from(lists.len()).unwrap();
        let mut candidates = Vec::new();
        if let Some(bucket) = bucket {
            candidates.push(u32::try_from(bucket).unwrap() + 1);
        } else {
            candidates.extend(1..=u32::try_from(templates).unwrap());
        }
        lists.push(candidates);
    }
    (slots, lists)
}

#[cfg(feature = "xslt")]
#[expect(
    clippy::too_many_lines,
    reason = "benchmark comparison shares one oracle and reporting setup"
)]
fn xslt_index_comparison(
    sheet: &str,
    source: &Document,
    output: &str,
    nodes: usize,
    templates: usize,
    selective: bool,
    complete: bool,
) {
    let sentinel = sheet.replace(
        "</xsl:stylesheet>",
        "<xsl:template match=\"__exemel_bench_sentinel__\"/></xsl:stylesheet>",
    );
    let compiled = Document::parse(StringEventReader::from_str(&sentinel))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
    let mut actual = Vec::with_capacity(7);
    let mut matcher_visits = None;
    for _ in 0..7 {
        let nav = counting_nav::CountingNav::adapt(source);
        let calls = AtomicUsize::new(0);
        let start = Mutex::new(None);
        let elapsed = Mutex::new(None);
        let first_visits = AtomicU64::new(0);
        let visits = AtomicU64::new(0);
        let meter = |_: u64| {
            let next = calls.fetch_add(1, Ordering::Relaxed) + 1;
            if next == 2 {
                *start.lock().unwrap() = Some(Instant::now());
                first_visits.store(nav.provider().visits(), Ordering::Relaxed);
            } else if next == templates + 2 {
                *elapsed.lock().unwrap() = Some(start.lock().unwrap().unwrap().elapsed());
                visits.store(
                    nav.provider().visits() - first_visits.load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
            }
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut driver = compiled.transform_with_options(&nav, options, &memory);
        let mut bytes = Vec::new();
        while let Some(TransformationItem::Output(mut chunk)) = driver.next().transpose().unwrap() {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, output.as_bytes());
        let duration = elapsed
            .lock()
            .unwrap()
            .expect("missing matcher-index meter boundary");
        let visits = visits.load(Ordering::Relaxed);
        assert_eq!(visits, *matcher_visits.get_or_insert(visits));
        actual.push(duration.as_secs_f64() * 1_000.);
    }
    actual.sort_by(f64::total_cmp);

    let mut predicted = String::from("<report>");
    if complete {
        for i in 0..nodes {
            let matched = if selective {
                (i % 128 < templates).then_some(i % 128)
            } else {
                Some(templates - 1)
            };
            if let Some(index) = matched {
                write!(predicted, "<row rule=\"{index}\"></row>")
                    .expect("writing to a String cannot fail");
            }
        }
    }
    predicted.push_str("</report>");
    assert_eq!(output, predicted);
    let mut candidate_times = Vec::with_capacity(7);
    let mut candidate_visits = None;
    for _ in 0..7 {
        let nav = counting_nav::CountingNav::adapt(source);
        let started = Instant::now();
        let (slots, lists) = xslt_shared_index(source, &nav, templates, selective);
        candidate_times.push(started.elapsed().as_secs_f64() * 1_000.);
        assert_eq!(
            nav.provider().visits(),
            *candidate_visits.get_or_insert_with(|| nav.provider().visits())
        );
        let mut matches = 0;
        let mut seen_nodes = 0;
        for node in source
            .root()
            .as_node()
            .descendants()
            .filter(|node| node.local_name() == Some("item"))
        {
            let i = seen_nodes;
            seen_nodes += 1;
            let ordinal = node.node_ordinal();
            let candidates = slots
                .get(ordinal)
                .filter(|&&slot| slot != u32::MAX)
                .map_or(&[][..], |&slot| lists[slot as usize].as_slice());
            if selective {
                if i % 128 < templates {
                    assert_eq!(candidates, &[u32::try_from(i).unwrap() % 128 + 1]);
                } else {
                    assert_eq!(candidates.len(), 0);
                }
            } else {
                assert_eq!(candidates.len(), templates);
                for (position, &index) in candidates.iter().enumerate() {
                    assert_eq!(index, u32::try_from(position).unwrap() + 1);
                }
            }
            matches += candidates.len();
        }
        assert_eq!(seen_nodes, nodes);
        assert_eq!(
            matches,
            if selective {
                nodes * templates / 128
            } else {
                nodes * templates
            }
        );
    }
    candidate_times.sort_by(f64::total_cmp);
    let nav = counting_nav::CountingNav::adapt(source);
    let ((_, lists), candidate_alloc) =
        alloc::measure(|| xslt_shared_index(source, &nav, templates, selective));
    assert_eq!(
        lists.iter().map(Vec::len).sum::<usize>(),
        if selective {
            nodes * templates / 128
        } else {
            nodes * templates
        }
    );
    println!(
        "xslt-index nodes={nodes} templates={templates} selective={selective} complete={complete} current_ms={:.3} current_range=[{:.3},{:.3}] current_visits={} shared_ms={:.3} shared_range=[{:.3},{:.3}] shared_visits={} shared_alloc={} shared_peak_bytes={}",
        actual[3],
        actual[0],
        actual[6],
        matcher_visits.unwrap(),
        candidate_times[3],
        candidate_times[0],
        candidate_times[6],
        candidate_visits.unwrap(),
        candidate_alloc.allocations,
        candidate_alloc.peak
    );
}

#[cfg(feature = "xslt")]
#[expect(
    clippy::too_many_lines,
    reason = "benchmark cases share setup and reporting"
)]
fn xslt_matching() {
    let options = TransformationOptions::new().without_work_limit();
    for nodes in [128, 2048, 16_384] {
        let mut xml = String::from("<root>");
        for i in 0..nodes {
            write!(xml, "<item bucket=\"{}\"/>", i % 128).expect("writing to a String cannot fail");
        }
        xml.push_str("</root>");
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for templates in [1, 16, 128] {
            for selective in [false, true] {
                for complete in [false, true] {
                    if !selected(
                        "xslt",
                        &format!("{nodes}:{templates}:{selective}:{complete}"),
                    ) {
                        continue;
                    }
                    let mut sheet = String::from(
                        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml" omit-xml-declaration="yes"/><xsl:template match="/"><report>"#,
                    );
                    if complete {
                        sheet.push_str(r#"<xsl:apply-templates select="root/item"/>"#);
                    }
                    sheet.push_str("</report></xsl:template>");
                    for i in 0..templates {
                        let pattern = if selective {
                            format!("item[@bucket='{i}']")
                        } else {
                            "item".to_string()
                        };
                        write!(
                            sheet,
                            r#"<xsl:template match="{pattern}"><row rule="{i}"/></xsl:template>"#
                        )
                        .expect("writing to a String cannot fail");
                    }
                    sheet.push_str("</xsl:stylesheet>");
                    let compiled = Document::parse(StringEventReader::from_str(&sheet))
                        .map_err(xslt::CompilationError::from)
                        .and_then(|document| Stylesheet::compile(document)?.into_result())
                        .unwrap();
                    let measure = || {
                        compiled
                            .collect_transform_with_options(&source, &options)
                            .unwrap()
                            .into_output()
                    };
                    let expected_rows = if !complete {
                        0
                    } else if selective {
                        // Nonmatching items are still handled by built-in templates.
                        nodes * templates / 128
                    } else {
                        nodes
                    };
                    let output = measure();
                    assert_eq!(output.matches("<row").count(), expected_rows);
                    assert!(output.starts_with("<report>") && output.ends_with("</report>"));
                    let mut ms = Vec::with_capacity(3);
                    for _ in 0..3 {
                        let started = Instant::now();
                        assert_eq!(black_box(measure()), output);
                        ms.push(started.elapsed().as_secs_f64() * 1_000.);
                    }
                    ms.sort_by(f64::total_cmp);
                    let (_, stats) = alloc::measure(measure);
                    println!(
                        "xslt nodes={nodes} templates={templates} selective={selective} complete={complete} ms={:.2} range=[{:.2},{:.2}] alloc={} peak_bytes={}",
                        ms[1], ms[0], ms[2], stats.allocations, stats.peak
                    );
                    let mut first_times = Vec::with_capacity(3);
                    let mut total_times = Vec::with_capacity(3);
                    for _ in 0..3 {
                        let counting = counting_nav::CountingNav::adapt(&source);
                        let memory = bytesbuf::mem::GlobalPool::new();
                        let mut driver =
                            compiled.transform_with_options(&counting, options.clone(), &memory);
                        let started = Instant::now();
                        let mut step = driver.next().transpose().unwrap();
                        first_times.push(started.elapsed().as_secs_f64() * 1_000.);
                        let visits_at_first = counting.provider().visits();
                        let mut bytes = Vec::new();
                        while let Some(TransformationItem::Output(mut chunk)) = step {
                            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
                            step = driver.next().transpose().unwrap();
                        }
                        total_times.push(started.elapsed().as_secs_f64() * 1_000.);
                        assert_eq!(bytes, output.as_bytes());
                        println!(
                            "xslt-match nodes={nodes} templates={templates} selective={selective} complete={complete} first_visits={visits_at_first} total_visits={}",
                            counting.provider().visits()
                        );
                    }
                    first_times.sort_by(f64::total_cmp);
                    total_times.sort_by(f64::total_cmp);
                    println!(
                        "xslt-phases nodes={nodes} templates={templates} selective={selective} complete={complete} first_ms={:.2} first_range=[{:.2},{:.2}] total_ms={:.2} total_range=[{:.2},{:.2}]",
                        first_times[1],
                        first_times[0],
                        first_times[2],
                        total_times[1],
                        total_times[0],
                        total_times[2]
                    );
                    xslt_index_comparison(
                        &sheet, &source, &output, nodes, templates, selective, complete,
                    );
                }
            }
        }
    }
}

fn main() {
    #[cfg(feature = "xslt")]
    if env::var("EXEMEL_PERF_GROUP").is_ok_and(|group| group == "xslt_auxiliary") {
        auxiliary::run();
        return;
    }
    let mut args = env::args().skip(1).filter(|arg| arg != "--bench");
    let Some(command) = args.next() else {
        eprintln!(
            "local benchmark: pass writer, reader, dom, xslt, schematron, xpath, catalog, consumer, or translate"
        );
        return;
    };
    #[cfg(all(
        feature = "c14n",
        feature = "xsd",
        feature = "schematron",
        feature = "xslt"
    ))]
    if command == "incremental" {
        incremental::run();
        return;
    }
    #[cfg(feature = "xsd")]
    if command == "compiler-phases" {
        compiler_phases::run();
        return;
    }
    if command == "reader" {
        reader();
        return;
    }
    if command == "consumer" {
        consumer_representations();
        return;
    }
    #[cfg(feature = "xslt")]
    if command == "consumer-seams" {
        consumer_seams::run();
        return;
    }
    if command == "translate" {
        translation_allocations();
        return;
    }
    #[cfg(feature = "catalog")]
    if command == "catalog" {
        catalog();
        return;
    }
    if command == "xpath" {
        reverse_axes();
        return;
    }
    if command == "schematron" {
        schematron();
        return;
    }
    if command == "dom" {
        packed_builder();
        packed_deep();
        return;
    }
    #[cfg(feature = "xslt")]
    if command == "xslt" {
        xslt_matching();
        return;
    }
    assert_eq!(command, "writer");
    for width in [3, 16, 128, 512] {
        for duplicate in [false, true] {
            run(width, duplicate);
        }
    }
    writer_mixed();
}

fn compile_schematron(doc: Document) -> Result<Schematron, exemel::schematron::CompilationError> {
    match Schematron::compile(doc)? {
        CompilationStep::Complete(schema) => Ok(schema),
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}

#[path = "../../tests/schematron/support/collected.rs"]
mod schematron_collected;
use schematron_collected::CollectValidation as _;
