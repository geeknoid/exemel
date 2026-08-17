//! Report-only `DSig` navigator costs with explicit caller and allocation boundaries.
#![expect(
    dead_code,
    unsafe_code,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::too_many_lines,
    reason = "standalone measurement harness and existing tracking allocator"
)]
#![expect(
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    reason = "benchmark rate estimates and explicit measurement dimensions"
)]

use std::env;
use std::fmt::Write as _;

use std::hint::black_box;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytesbuf::mem::{GlobalPool, Memory};
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::Verification;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions, VerificationOptions,
};
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, Position};
use serde_json::json;
use sha1::{Digest, Sha1};

#[path = "../support/alloc.rs"]
mod alloc;

#[path = "support/navigator.rs"]
mod supplement;

#[path = "support/saml.rs"]
mod saml;

#[global_allocator]
static ALLOCATOR: alloc::Tracking = alloc::Tracking;

const DIGEST: &str = "urn:exemel:benchmark:digest";
const SIGNATURE: &str = "urn:exemel:benchmark:signature";

enum IncrementalHash {
    Fnv(u64),
    Sha1(Sha1),
}

impl IncrementalHash {
    fn new(sha1: bool) -> Self {
        if sha1 {
            Self::Sha1(Sha1::new())
        } else {
            Self::Fnv(0xcbf2_9ce4_8422_2325)
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha1(hash) => hash.update(bytes),
            Self::Fnv(hash) => {
                for byte in bytes {
                    *hash ^= u64::from(*byte);
                    *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    fn finish(self) -> Vec<u8> {
        match self {
            Self::Sha1(hash) => hash.finalize().to_vec(),
            Self::Fnv(hash) => hash.to_be_bytes().to_vec(),
        }
    }
}

fn hash(bytes: &[u8], sha1: bool) -> Vec<u8> {
    if sha1 {
        return Sha1::digest(bytes).to_vec();
    }
    let mut value = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        value ^= u64::from(*byte);
        value = value.wrapping_mul(0x0000_0100_0000_01b3);
    }
    value.to_be_bytes().to_vec()
}

#[derive(Default)]
struct ResumeLatency {
    count: usize,
    total: u128,
    maximum: u128,
    bins: [usize; 32],
}

impl ResumeLatency {
    fn record(&mut self, nanos: u128) {
        self.count += 1;
        self.total += nanos;
        self.maximum = self.maximum.max(nanos);
        let bin = nanos.max(1).ilog2().min(31) as usize;
        self.bins[bin] += 1;
    }

    fn percentile_upper_bound(&self, percentile: usize) -> u128 {
        let target = (self.count * percentile).div_ceil(100);
        if target == 0 {
            return 0;
        }
        let mut seen = 0;
        for (bin, &count) in self.bins.iter().enumerate() {
            seen += count;
            if seen >= target {
                return if bin == 31 {
                    self.maximum.max(1 << 32)
                } else {
                    1 << (bin + 1)
                };
            }
        }
        self.maximum
    }
}

#[derive(Default)]
struct Caller {
    requests: usize,
    updates: usize,
    bytes: usize,
    crypto_ns: u128,
    pending_peak: usize,
    sha1: bool,
    context: Option<(usize, IncrementalHash)>,
    resume: ResumeLatency,
    construction_ns: u128,
    serialization_ns: u128,
    result_drop_ns: u128,
}

impl Caller {
    fn run<'a, T>(&mut self, build: impl FnOnce() -> exemel::Result<SignatureStep<'a, T>>) -> T {
        let start = Instant::now();
        let step = build().unwrap();
        self.construction_ns += start.elapsed().as_nanos();
        self.drive(step)
    }

    fn resume<'a, T>(
        &mut self,
        answer: impl FnOnce() -> exemel::Result<SignatureStep<'a, T>>,
    ) -> SignatureStep<'a, T> {
        let start = Instant::now();
        let result = answer().unwrap();
        self.resume.record(start.elapsed().as_nanos());
        result
    }

    fn drive<T>(&mut self, step: SignatureStep<'_, T>) -> T {
        self.drive_checked(step, None)
    }

    fn drive_checked<T>(
        &mut self,
        mut step: SignatureStep<'_, T>,
        octets: Option<(&[u8], &[u8])>,
    ) -> T {
        let mut offset = 0;
        loop {
            step = match step {
                SignatureStep::Complete(value) => {
                    if let Some((reference, _)) = octets {
                        assert_eq!(offset, reference.len());
                    }
                    return value;
                }
                SignatureStep::Crypto(request) => {
                    self.pending_peak = self.pending_peak.max(alloc::snapshot().live);
                    self.requests += 1;
                    match request {
                        CryptoRequest::Digest(request) => {
                            assert_eq!(request.algorithm(), DIGEST);
                            if let Some((reference, _)) = octets {
                                assert_eq!(request.data(), reference);
                                offset = reference.len();
                            }
                            self.bytes += request.data().len();
                            let start = Instant::now();
                            let answer = hash(request.data(), self.sha1);
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(answer))
                        }
                        CryptoRequest::Sign(request) => {
                            assert!(octets.is_none(), "verification must not request signing");
                            assert_eq!(request.algorithm(), SIGNATURE);
                            self.bytes += request.data().len();
                            let start = Instant::now();
                            let answer = hash(request.data(), self.sha1);
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(answer))
                        }
                        CryptoRequest::Verify(request) => {
                            assert_eq!(request.algorithm(), SIGNATURE);
                            if let Some((_, info)) = octets {
                                assert_eq!(request.data(), info);
                            }
                            self.bytes += request.data().len();
                            let start = Instant::now();
                            let valid = hash(request.data(), self.sha1) == request.signature();
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(valid))
                        }
                        CryptoRequest::DigestStart(request) => {
                            assert_eq!(request.algorithm(), DIGEST);
                            let start = Instant::now();
                            assert!(
                                self.context
                                    .replace((request.id(), IncrementalHash::new(self.sha1)))
                                    .is_none()
                            );
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(()))
                        }
                        CryptoRequest::DigestUpdate(request) => {
                            self.updates += 1;
                            assert!(
                                request.data().len()
                                    <= VerificationOptions::default().output_chunk_size().get()
                            );
                            if let Some((reference, _)) = octets {
                                let end = offset + request.data().len();
                                assert_eq!(request.data(), &reference[offset..end]);
                                offset = end;
                            }
                            self.bytes += request.data().len();
                            let start = Instant::now();
                            let (id, hash) = self.context.as_mut().unwrap();
                            assert_eq!(*id, request.id());
                            hash.update(request.data());
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(()))
                        }
                        CryptoRequest::DigestFinish(request) => {
                            let start = Instant::now();
                            let (id, hash) = self.context.take().unwrap();
                            assert_eq!(id, request.id());
                            let answer = hash.finish();
                            self.crypto_ns += start.elapsed().as_nanos();
                            self.resume(|| request.provide(answer))
                        }
                    }
                }
            };
        }
    }
}

fn source(nodes: usize, text: usize) -> String {
    let mut xml = format!("<doc><payload Id=\"p\">{}</payload>", "x".repeat(text));
    for index in 0..nodes {
        write!(xml, "<other Id=\"n{index}\">value</other>").unwrap();
    }
    xml.push_str("</doc>");
    xml
}

fn options(references: usize, whole: bool) -> SigningOptions {
    SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(SIGNATURE),
    )
    .with_detached_signature()
    .with_references((0..references).map(|_| {
        SignReference::new(
            if whole { "" } else { "#p" },
            DigestMethod::from_uri(DIGEST),
        )
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
    }))
}

fn signed(xml: &str, options: &SigningOptions, signatures: usize, sha1: bool) -> Document {
    let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let mut caller = Caller {
        sha1,
        ..Caller::default()
    };
    let signature = caller.drive(dsig::sign(&source, options.clone()).unwrap());
    assert_eq!(signature.references().len(), options.references().len());
    let fragment = signature.to_xml();
    let end = xml.rfind("</doc>").unwrap();
    let mut result = format!("{}{}</doc>", &xml[..end], fragment.repeat(signatures));
    if env::var_os("EXEMEL_DSIG_BENCH_INVALID").is_some() {
        result = result.replace(">xxx", ">yxx");
    }
    Document::parse(StringEventReader::from_str(&result)).unwrap()
}

fn manifest(xml: &str, references: usize, sha1: bool) -> Document {
    let payload_start = xml.find("<payload").unwrap();
    let payload_end = xml.find("</payload>").unwrap() + "</payload>".len();
    let digest = STANDARD.encode(hash(&xml.as_bytes()[payload_start..payload_end], sha1));
    let reference = format!(
        "<ds:Reference URI=\"#p\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/></ds:Transforms><ds:DigestMethod Algorithm=\"{DIGEST}\"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>"
    );
    let end = xml.rfind("</doc>").unwrap();
    let xml = format!(
        "{}<ds:Manifest xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" Id=\"manifest\">{}</ds:Manifest></doc>",
        &xml[..end],
        reference.repeat(references)
    );
    let options = SigningOptions::new(
        CanonicalizationMethod::Exclusive,
        SignatureMethod::from_uri(SIGNATURE),
    )
    .with_detached_signature()
    .with_references(vec![
        SignReference::new("#manifest", DigestMethod::from_uri(DIGEST))
            .with_canonicalization_method(CanonicalizationMethod::Exclusive),
    ]);
    signed(&xml, &options, 1, sha1)
}

fn sample(
    operation: &str,
    nodes: usize,
    text: usize,
    references: usize,
    signatures: usize,
    whole: bool,
    sha1: bool,
    repetition: usize,
    incremental: bool,
) {
    let xml = source(nodes, text);
    let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = options(references, whole);
    let options = if operation == "insert" {
        options.with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
    } else {
        options
    };
    let expected = if whole {
        xml.clone()
    } else {
        format!("<payload Id=\"p\">{}</payload>", "x".repeat(text))
    };
    let expected_digest = hash(expected.as_bytes(), sha1);
    match dsig::sign(&doc, options.clone()).unwrap() {
        SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
            assert_eq!(request.algorithm(), DIGEST);
            assert_eq!(request.data(), expected.as_bytes());
        }
        _ => panic!("signing must first request the expected reference digest"),
    }
    let signed_doc = match operation {
        "verify-one" | "verify-all" => Some(signed(&xml, &options, signatures, sha1)),
        "manifest" | "core-manifest" => Some(manifest(&xml, references, sha1)),
        _ => None,
    };
    let mut preparation = Caller {
        sha1,
        ..Caller::default()
    };
    let prepared_signature = (operation == "serialize")
        .then(|| preparation.drive(dsig::sign(&doc, options.clone()).unwrap()));
    let manifest_verification = (operation == "manifest")
        .then(|| preparation.drive(dsig::verify_first(signed_doc.as_ref().unwrap()).unwrap()));
    let mut caller = Caller {
        sha1,
        ..Caller::default()
    };
    let (timing, stats) = alloc::measure(|| {
        let start = Instant::now();
        let provider = (incremental && !matches!(operation, "serialize" | "caller-hash"))
            .then(GlobalPool::new);
        let memory = provider
            .as_ref()
            .map(|memory| memory as &(dyn Memory + Sync));
        let retained;
        match operation {
            "sign-raw" | "sign-xml" => {
                let signature = caller.run(|| {
                    if let Some(memory) = memory {
                        dsig::sign_incremental(black_box(&doc), options, memory)
                    } else {
                        dsig::sign(black_box(&doc), options)
                    }
                });
                assert_eq!(signature.references().len(), references);
                assert!(
                    signature
                        .references()
                        .iter()
                        .all(|reference| reference.digest_value() == expected_digest)
                );
                let output = (operation == "sign-xml").then(|| {
                    let start = Instant::now();
                    let output = signature.to_xml();
                    caller.serialization_ns += start.elapsed().as_nanos();
                    output
                });
                retained = alloc::snapshot().live;
                black_box((&signature, &output));
                let start = Instant::now();
                drop(output);
                drop(signature);
                caller.result_drop_ns += start.elapsed().as_nanos();
            }
            "verify-one" => {
                let doc = black_box(signed_doc.as_ref().unwrap());
                let result = caller.run(|| {
                    if let Some(memory) = memory {
                        dsig::verify_first_incremental(doc, memory)
                    } else {
                        dsig::verify_first(doc)
                    }
                });
                assert!(result.is_valid(), "invalid benchmark fixture");
                assert_eq!(result.references().len(), references);
                retained = alloc::snapshot().live;
                black_box(&result);
                let start = Instant::now();
                drop(result);
                caller.result_drop_ns += start.elapsed().as_nanos();
            }
            "verify-all" => {
                let doc = black_box(signed_doc.as_ref().unwrap());
                let result = caller.run(|| {
                    if let Some(memory) = memory {
                        dsig::verify_all_incremental(doc, memory)
                    } else {
                        dsig::verify_all(doc)
                    }
                });
                assert_eq!(result.len(), signatures);
                assert!(result.iter().all(Verification::is_valid));
                retained = alloc::snapshot().live;
                black_box(&result);
                let start = Instant::now();
                drop(result);
                caller.result_drop_ns += start.elapsed().as_nanos();
            }
            "manifest" | "core-manifest" => {
                let doc = signed_doc.as_ref().unwrap();
                let node = doc
                    .root()
                    .as_node()
                    .descendants()
                    .find(|&node| {
                        node.as_element()
                            .and_then(|element| element.attribute("Id"))
                            .as_deref()
                            == Some("manifest")
                    })
                    .unwrap();
                let core = (operation == "core-manifest").then(|| {
                    caller.run(|| {
                        if let Some(memory) = memory {
                            dsig::verify_first_incremental(doc, memory)
                        } else {
                            dsig::verify_first(doc)
                        }
                    })
                });
                let verification = core.as_ref().or(manifest_verification.as_ref()).unwrap();
                assert!(verification.is_valid());
                let result = caller.run(|| {
                    if let Some(memory) = memory {
                        verification.verify_manifest_incremental(node, memory)
                    } else {
                        verification.verify_manifest(node)
                    }
                });
                assert!(result.all_matched());
                assert_eq!(result.references().len(), references);
                retained = alloc::snapshot().live;
                black_box(&result);
                let start = Instant::now();
                drop(result);
                drop(core);
                caller.result_drop_ns += start.elapsed().as_nanos();
            }
            "insert" => {
                let parent = doc
                    .document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap();
                let node = caller.run(|| {
                    if let Some(memory) = memory {
                        dsig::sign_and_insert_incremental(&mut doc, parent, options, memory)
                    } else {
                        dsig::sign_and_insert(&mut doc, parent, options)
                    }
                });
                assert_eq!(doc.resolve(node).unwrap().local_name(), Some("Signature"));
                retained = alloc::snapshot().live;
                black_box(node);
                doc.edit(node).unwrap().detach().unwrap();
            }
            "serialize" => {
                let start = Instant::now();
                let output = prepared_signature.as_ref().unwrap().to_xml();
                caller.serialization_ns += start.elapsed().as_nanos();
                assert!(output.contains("SignatureValue"));
                retained = alloc::snapshot().live;
                black_box(&output);
                let start = Instant::now();
                drop(output);
                caller.result_drop_ns += start.elapsed().as_nanos();
            }
            "failure" | "cancel" => {
                let start = Instant::now();
                let mut step = if let Some(memory) = memory {
                    dsig::sign_incremental(black_box(&doc), options, memory).unwrap()
                } else {
                    dsig::sign(black_box(&doc), options).unwrap()
                };
                caller.construction_ns += start.elapsed().as_nanos();
                if let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = step {
                    caller.requests += 1;
                    assert!(
                        caller
                            .context
                            .replace((request.id(), IncrementalHash::new(sha1)))
                            .is_none()
                    );
                    step = caller.resume(|| request.provide(()));
                }
                let error = Error::well_formedness(Position::START)
                    .with_context("benchmark caller failure");
                macro_rules! stop {
                    ($request:ident) => {{
                        caller.requests += 1;
                        caller.bytes += $request.data().len();
                        caller.pending_peak = alloc::snapshot().live;
                        let pending = alloc::snapshot().live;
                        let stopped = Instant::now();
                        if operation == "failure" {
                            assert_eq!($request.fail(error.clone()).unwrap_err(), error);
                        } else {
                            drop($request);
                        }
                        caller.result_drop_ns += stopped.elapsed().as_nanos();
                        if operation == "failure" {
                            alloc::snapshot().live
                        } else {
                            pending
                        }
                    }};
                }
                retained = match step {
                    SignatureStep::Crypto(CryptoRequest::Digest(request)) => stop!(request),
                    SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => stop!(request),
                    _ => panic!("expected first reference bytes"),
                };
                caller.context = None;
            }
            "caller-hash" => {
                let crypto_start = Instant::now();
                let answer = hash(black_box(expected.as_bytes()), sha1);
                caller.crypto_ns = crypto_start.elapsed().as_nanos();
                caller.bytes = expected.len();
                retained = alloc::snapshot().live;
                black_box(&answer);
                drop(answer);
            }
            _ => panic!("unknown benchmark operation"),
        }
        assert!(caller.context.is_none());
        let drop_start = Instant::now();
        drop(provider);
        let memory_drop_ns = drop_start.elapsed().as_nanos();
        (start.elapsed().as_nanos(), retained, memory_drop_ns)
    });
    println!(
        "{}",
        json!({
            "variant": if incremental { "incremental" } else { "collected" },
            "operation": operation, "nodes": nodes, "text_bytes": text,
            "references": references, "signatures": signatures, "whole": whole,
            "caller": if sha1 { "sha1" } else { "fnv" }, "repetition": repetition,
            "elapsed_ns": timing.0, "caller_crypto_ns": caller.crypto_ns,
            "construction_ns": caller.construction_ns,
            "serialization_ns": caller.serialization_ns,
            "result_drop_ns": caller.result_drop_ns,
            "memory_drop_ns": timing.2,
            "resume_count": caller.resume.count,
            "resume_total_ns": caller.resume.total,
            "resume_mean_ns": caller.resume.total / (caller.resume.count.max(1) as u128),
            "resume_max_ns": caller.resume.maximum,
            "resume_p50_upper_ns": caller.resume.percentile_upper_bound(50),
            "resume_p95_upper_ns": caller.resume.percentile_upper_bound(95),
            "resume_histogram": "fixed stack-resident log2 nanosecond buckets; no recording allocations",
            "requested_bytes_per_second": caller.bytes as f64 * 1_000_000_000.0 / timing.0.max(1) as f64,
            "requests": caller.requests, "requested_bytes": caller.bytes,
            "allocations": stats.allocations, "allocated_bytes": stats.total,
            "peak_bytes": stats.peak, "pending_bytes": caller.pending_peak,
            "result_bytes": timing.1, "after_drop_bytes": stats.live,
            "suspension_boundary": if matches!(operation, "failure" | "cancel") {
                if incremental { "first DigestUpdate prefix" } else { "first Digest complete reference" }
            } else { "complete operation" },
            "memory_initialization": "one-time pool setup measured separately; per-operation pool construction/drop included",
            "boundary": "borrowed prebuilt input; operation construction through result and caller Memory drop; caller CPU included and separately timed",
        })
    );
}

fn main() {
    let mut arguments = env::args().skip(1).filter(|argument| argument != "--bench");
    let repeats = arguments
        .next()
        .map_or(3, |value| value.parse::<usize>().unwrap());
    assert!((1..=20).contains(&repeats));
    let only = arguments.next().filter(|value| value != "all");
    let variants: &[bool] = match arguments.next().as_deref() {
        None | Some("collected") => &[false],
        Some("incremental") => &[true],
        Some("both") => &[false, true],
        _ => panic!("variant must be collected, incremental, or both"),
    };
    if variants.contains(&true) {
        let doc = Document::parse(StringEventReader::from_str("<warmup/>")).unwrap();
        let engine = CanonicalizationEngine::builder().build();
        let start = Instant::now();
        let ((), stats) = alloc::measure(|| {
            let memory = GlobalPool::new();
            for chunk in engine.canonicalize(&doc, &memory) {
                drop(chunk.unwrap());
            }
        });
        eprintln!(
            "{}",
            json!({
                "kind": "cold_memory_provider_canonicalization",
                "elapsed_ns": start.elapsed().as_nanos(),
                "allocations": stats.allocations,
                "allocated_bytes": stats.total,
                "peak_bytes": stats.peak,
                "after_drop_bytes": stats.live,
            })
        );
    }
    if only.as_deref() == Some("supplement-xmlid") {
        supplement::xml_id_probe();
        return;
    }
    if only.as_deref() == Some("saml") {
        saml::run(repeats, variants);
        return;
    }
    if matches!(only.as_deref(), Some("supplement" | "supplement-xslt")) {
        supplement::run(
            repeats,
            variants,
            only.as_deref() == Some("supplement-xslt"),
        );
        return;
    }
    let operations = [
        "sign-raw",
        "sign-xml",
        "serialize",
        "insert",
        "verify-one",
        "verify-all",
        "manifest",
        "core-manifest",
        "failure",
        "cancel",
        "caller-hash",
    ];
    assert!(
        only.as_ref()
            .is_none_or(|value| operations.contains(&value.as_str()))
    );
    for repetition in 0..repeats {
        for sha1 in [false, true] {
            for (nodes, text, references, signatures) in [
                (100, 1024, 1, 1),
                (1000, 1024, 1, 1),
                (10000, 1024, 1, 1),
                (100, 1024 * 1024, 1, 1),
                (100, 1024, 5, 1),
                (100, 1024, 50, 1),
                (100, 1024, 500, 1),
                (1000, 1024, 1, 8),
                (1000, 1024, 1, 64),
            ] {
                for operation in operations {
                    if only.as_ref().is_some_and(|selected| selected != operation) {
                        continue;
                    }
                    for &incremental in variants {
                        sample(
                            operation,
                            nodes,
                            text,
                            references,
                            signatures,
                            false,
                            sha1,
                            repetition,
                            incremental,
                        );
                    }
                }
            }
            if only.as_ref().is_none_or(|selected| selected == "sign-raw") {
                for nodes in [100, 1000, 10000] {
                    for &incremental in variants {
                        sample(
                            "sign-raw",
                            nodes,
                            1024,
                            1,
                            1,
                            true,
                            sha1,
                            repetition,
                            incremental,
                        );
                    }
                }
            }
        }
    }
}
