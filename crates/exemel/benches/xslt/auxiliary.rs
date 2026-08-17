//! Bounded auxiliary-workspace measurements through the public request/iterator path.

use crate::alloc::{self, Stats};
use std::env;

use bytesbuf::mem::GlobalPool;
use exemel::Error;
use exemel::Position;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

struct Run {
    output: Vec<u8>,
    requests: Vec<String>,
    messages: Vec<String>,
    request_effects: Vec<bool>,
    work: u64,
    suspended: Stats,
}

fn drive(
    sheet: &Stylesheet,
    source: &Document,
    limit: usize,
    load: impl Fn(&str) -> Document,
) -> Run {
    let memory = GlobalPool::new();
    let remaining = AtomicU64::new(100_000_000_u64);
    let meter = |units| {
        let next = remaining
            .load(Ordering::Relaxed)
            .checked_sub(units)
            .ok_or_else(|| {
                Error::depth_limit_exceeded(Position::START)
                    .with_context("bounded auxiliary benchmark work limit")
            })?;
        remaining.store(next, Ordering::Relaxed);
        Ok(())
    };
    let options = TransformationOptions::new()
        .with_max_secondary_documents(limit)
        .with_work_meter(&meter);
    let mut run = Run {
        output: Vec::new(),
        requests: Vec::new(),
        messages: Vec::new(),
        request_effects: Vec::new(),
        work: 0,
        suspended: Stats::default(),
    };
    for item in sheet.transform_with_options(source, options, &memory) {
        match item.unwrap() {
            TransformationItem::Output(mut bytes) => {
                bytes.consume_all_slices(|slice| run.output.extend_from_slice(slice));
            }
            TransformationItem::Document(request) => {
                run.request_effects.push(true);
                run.requests.push(request.location().to_owned());
                let document = load(request.location());
                request.provide(document).unwrap();
            }
            TransformationItem::Message(message) => {
                run.request_effects.push(false);
                if message == "checkpoint" {
                    // The iterator is suspended with its auxiliary arena still alive.
                    run.suspended = alloc::snapshot();
                }
                run.messages.push(message);
            }
        }
    }
    run.work = 100_000_000 - remaining.load(Ordering::Relaxed);
    run
}

fn compiled(xml: &str) -> Stylesheet {
    Stylesheet::compile(Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

fn fingerprint<'a>(parts: impl IntoIterator<Item = &'a str>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for part in parts {
        for byte in part.bytes().chain([0]) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn report(label: &str, input_hash: u64, nanos: u128, stats: Stats, run: &Run) {
    println!(
        "XSLT_HEAP {label} input_fnv={input_hash:016x} ns={nanos} allocations={} total={} peak={} suspended_live={} suspended_peak={} completed_live={} bytes={} requests={} messages={} work={}",
        stats.allocations,
        stats.total,
        stats.peak,
        run.suspended.live,
        run.suspended.peak,
        stats.live,
        run.output.len(),
        run.requests.len(),
        run.messages.len(),
        run.work,
    );
}

fn documents() {
    let reference = env::var_os("EXEMEL_XSLT_REBUILD_ATOMS").is_some_and(|value| value == "1");
    let sheet_xml = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="document('index')/r/i"><xsl:message><xsl:value-of select="."/></xsl:message><xsl:for-each select="document(string(.))/r/*"><xsl:value-of select="local-name()"/>|<xsl:value-of select="namespace-uri()"/>|<xsl:value-of select="@id"/>|<xsl:value-of select="."/>|<xsl:value-of select="generate-id(.) = generate-id(.)"/>;</xsl:for-each></xsl:for-each><xsl:message>checkpoint</xsl:message></xsl:template></xsl:stylesheet>"#;
    let sheet = compiled(sheet_xml);
    for width in [1, 100] {
        let source_xml = format!("<r>{}</r>", "<source/>".repeat(width));
        let source = Document::parse(StringEventReader::from_str(&source_xml)).unwrap();
        for count in [1, 10, 100, 1000] {
            for fresh in [0, 1, 8, 32] {
                let mut index = String::from("<r>");
                let mut expected = String::new();
                let mut inputs = Vec::new();
                let mut requests = vec!["index".to_owned()];
                let mut messages = Vec::new();
                let mut effects = vec![true];
                for i in 0..count {
                    write!(index, "<i>d{i}</i>").unwrap();
                    requests.push(format!("d{i}"));
                    messages.push(format!("d{i}"));
                    effects.extend([false, true]);
                    let mut xml = String::from("<r>");
                    for j in 0..fresh.max(1) {
                        let name = if fresh == 0 {
                            "fixed".to_owned()
                        } else {
                            format!("n{i}_{j}")
                        };
                        write!(
                            xml,
                            "<p:{name} xmlns:p='urn:{name}' id='{i}_{j}'>v</p:{name}>"
                        )
                        .unwrap();
                        write!(expected, "{name}|urn:{name}|{i}_{j}|v|true;").unwrap();
                    }
                    xml.push_str("</r>");
                    inputs.push(xml);
                }
                index.push_str("</r>");
                messages.push("checkpoint".to_owned());
                effects.push(false);
                let input_hash = fingerprint(
                    [sheet_xml, source_xml.as_str(), index.as_str()]
                        .into_iter()
                        .chain(inputs.iter().map(String::as_str)),
                );
                let load = |location: &str| {
                    let xml = if location == "index" {
                        &index
                    } else {
                        &inputs[location
                            .strip_prefix('d')
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()]
                    };
                    Document::parse(StringEventReader::from_str(xml)).unwrap()
                };
                drop(drive(&sheet, &source, count + 1, load));
                let ((run, nanos), stats) = alloc::measure(|| {
                    let start = Instant::now();
                    let run = drive(&sheet, &source, count + 1, load);
                    (run, start.elapsed().as_nanos())
                });
                assert_eq!(run.output, expected.as_bytes());
                assert_eq!(run.requests, requests);
                assert_eq!(run.messages, messages);
                assert_eq!(run.request_effects, effects);
                assert_eq!(
                    source
                        .document_element()
                        .unwrap()
                        .as_node()
                        .child_elements()
                        .count(),
                    width
                );
                report(
                    &format!(
                        "kind=documents reference={reference} source={width} appends={count} fresh={fresh}"
                    ),
                    input_hash,
                    nanos,
                    stats,
                    &run,
                );
                black_box(run);
            }
        }
    }
}

fn fragments() {
    let eager = env::var_os("EXEMEL_XSLT_EAGER_FRAGMENTS").is_some_and(|value| value == "1");
    for count in [1, 10, 100, 1000] {
        let source_xml = format!("<r>{}</r>", "<i/>".repeat(count));
        let source = Document::parse(StringEventReader::from_str(&source_xml)).unwrap();
        for demand in ["string", "all", "mixed", "late"] {
            let select = if demand == "all" {
                "e:node-set($v)/*"
            } else {
                "$v"
            };
            let tail = match demand {
                "mixed" => {
                    r#"<xsl:choose><xsl:when test="position() mod 2 = 0"><xsl:value-of select="e:node-set($v)/*"/></xsl:when><xsl:otherwise><xsl:value-of select="$v"/></xsl:otherwise></xsl:choose>"#
                }
                "late" => r#"<xsl:value-of select="e:node-set($v)/*"/>"#,
                _ => r#"<xsl:value-of select="$v"/>"#,
            };
            let sheet_xml = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="http://exslt.org/common"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="r/i"><xsl:variable name="v"><xsl:message>capture</xsl:message><xsl:element name="n{{position()}}" namespace="urn:{{position()}}"><xsl:value-of select="document('lookup')/r"/></xsl:element></xsl:variable><xsl:value-of select="{select}"/><xsl:value-of select="{select}"/><xsl:value-of select="{select}"/><xsl:value-of select="{select}"/>{tail}</xsl:for-each><xsl:message>checkpoint</xsl:message></xsl:template></xsl:stylesheet>"#,
            );
            let sheet = compiled(&sheet_xml);
            let input_hash = fingerprint([sheet_xml.as_str(), source_xml.as_str(), "<r>v</r>"]);
            let load = |location: &str| {
                assert_eq!(location, "lookup");
                Document::parse(StringEventReader::from_str("<r>v</r>")).unwrap()
            };
            drop(drive(&sheet, &source, 1, load));
            let ((run, nanos), stats) = alloc::measure(|| {
                let start = Instant::now();
                let run = drive(&sheet, &source, 1, load);
                (run, start.elapsed().as_nanos())
            });
            assert_eq!(run.output, b"v".repeat(count * 5));
            assert_eq!(run.requests, ["lookup"]);
            assert_eq!(run.messages.len(), count + 1);
            assert!(
                run.messages[..count]
                    .iter()
                    .all(|message| message == "capture")
            );
            assert_eq!(run.messages[count], "checkpoint");
            let mut effects = vec![false; count + 2];
            effects[1] = true;
            assert_eq!(run.request_effects, effects);
            report(
                &format!("kind=fragments count={count} demand={demand} eager={eager}"),
                input_hash,
                nanos,
                stats,
                &run,
            );
            black_box(run);
        }
    }
}

pub(crate) fn run() {
    match env::var("EXEMEL_XSLT_AUXILIARY_CASE").as_deref() {
        Ok("documents") => documents(),
        Ok("fragments") => fragments(),
        Err(_) => {
            documents();
            fragments();
        }
        Ok(other) => panic!("unknown auxiliary benchmark case: {other}"),
    }
}
