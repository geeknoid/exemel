//! Report-only checked-event scaling probes. Inputs and compiled metadata outlive each interval.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark preflight assertions"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "events/preflight.rs"]
mod exact_preflight;
#[path = "events/lifecycle.rs"]
mod lifecycle;
#[path = "support/sha1.rs"]
mod sha1_caller;

use bytesbuf::mem::GlobalPool;
use std::env;
use std::hint;

use core::mem;
use exemel::Error;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, DigestMethod, SignReference, Signature,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::stream::DtdPolicy;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::{
    bench_reader::Corpus,
    model::{EventKind, XmlEvent},
};
use std::fmt::Write as _;
use std::time::Instant;

fn fixture_reader_options() -> ReaderOptions {
    // The measured API consumes events, not a reader. Only the independent fixture
    // adapter needs to admit the largest lexical spelling and name-budget probes.
    ReaderOptions::default()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_text_len(128 * 1024 * 1024)
        .with_max_name_len(4 * 1024 * 1024)
}

#[global_allocator]
static ALLOCATOR: alloc::Tracking = alloc::Tracking;

#[derive(Clone, Copy, Default)]
struct Histogram {
    bins: [u64; 32],
    count: u64,
    total_ns: u128,
}

impl Histogram {
    fn add(&mut self, nanos: u128) {
        let nanos = u64::try_from(nanos).unwrap_or(u64::MAX);
        let bucket = (64 - nanos.leading_zeros()).min(31) as usize;
        self.bins[bucket] += 1;
        self.count += 1;
        self.total_ns += u128::from(nanos);
    }
    fn percentile(&self, percent: u64) -> u64 {
        let target = (self.count * percent).div_ceil(100);
        let mut count = 0;
        for (index, population) in self.bins.iter().enumerate() {
            count += population;
            if count >= target {
                return 1 << index;
            }
        }
        0
    }
}

struct Caller {
    states: [u64; 64],
    live: [bool; 64],
    starts: usize,
    updates: usize,
    finishes: usize,
    bytes: usize,
    min_update: usize,
    max_update: usize,
    peak_pending: usize,
    update_pending_bytes: usize,
    update_lifetime: Histogram,
    resume: Histogram,
    resume_allocations: usize,
    crypto_ns: u128,
    rounds: usize,
    refuse: bool,
}

impl Default for Caller {
    fn default() -> Self {
        Self {
            states: [0; 64],
            live: [false; 64],
            starts: 0,
            updates: 0,
            finishes: 0,
            bytes: 0,
            min_update: 0,
            max_update: 0,
            peak_pending: 0,
            update_pending_bytes: 0,
            update_lifetime: Histogram::default(),
            resume: Histogram::default(),
            resume_allocations: 0,
            crypto_ns: 0,
            rounds: 0,
            refuse: false,
        }
    }
}

const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
fn update(hash: &mut u64, data: &[u8]) {
    for byte in data {
        *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
}
fn hash(data: &[u8]) -> Vec<u8> {
    let mut value = OFFSET;
    update(&mut value, data);
    value.to_be_bytes().to_vec()
}

impl Caller {
    fn resume<'a, T: 'a>(
        &mut self,
        provide: impl FnOnce() -> exemel::Result<SignatureStep<'a, T>>,
    ) -> exemel::Result<SignatureStep<'a, T>> {
        let allocations = alloc::snapshot().allocations;
        let begin = Instant::now();
        let result = provide();
        self.resume.add(begin.elapsed().as_nanos());
        self.resume_allocations += alloc::snapshot().allocations - allocations;
        result
    }

    fn drive<'a, T: 'a>(&mut self, mut step: SignatureStep<'a, T>) -> exemel::Result<T> {
        loop {
            if let SignatureStep::Complete(value) = step {
                return Ok(value);
            }
            self.peak_pending = self.peak_pending.max(alloc::snapshot().live);
            let SignatureStep::Crypto(request) = step else {
                unreachable!()
            };
            let pending_at = Instant::now();
            if self.refuse {
                return if let CryptoRequest::DigestUpdate(request) = request {
                    request
                        .fail(
                            Error::well_formedness(Position::START)
                                .with_context("benchmark provider refusal"),
                        )
                        .map(|_| unreachable!())
                } else {
                    self.refuse = false;
                    panic!("failure probe must suspend on update")
                };
            }
            step = match request {
                CryptoRequest::DigestStart(request) => {
                    assert_eq!(request.algorithm(), DigestMethod::Sha256.as_str());
                    assert!(!self.live[request.id()]);
                    self.live[request.id()] = true;
                    self.states[request.id()] = OFFSET;
                    self.starts += 1;
                    self.resume(|| request.provide(()))?
                }
                CryptoRequest::DigestUpdate(request) => {
                    assert!(self.live[request.id()]);
                    let len = request.data().len();
                    self.min_update = if self.updates == 0 {
                        len
                    } else {
                        self.min_update.min(len)
                    };
                    self.max_update = self.max_update.max(len);
                    assert!(len <= 4096);
                    self.updates += 1;
                    self.bytes += len;
                    self.update_pending_bytes += len;
                    let begin = Instant::now();
                    update(&mut self.states[request.id()], request.data());
                    // Extra caller-only passes preserve the output but model nontrivial CPU.
                    for _ in 0..self.rounds {
                        let mut extra = OFFSET;
                        update(&mut extra, request.data());
                        hint::black_box(extra);
                    }
                    self.crypto_ns += begin.elapsed().as_nanos();
                    self.update_lifetime.add(pending_at.elapsed().as_nanos());
                    self.resume(|| request.provide(()))?
                }
                CryptoRequest::DigestFinish(request) => {
                    let begin = Instant::now();
                    assert!(self.live[request.id()]);
                    self.live[request.id()] = false;
                    self.finishes += 1;
                    let answer = self.states[request.id()].to_be_bytes().to_vec();
                    self.crypto_ns += begin.elapsed().as_nanos();
                    self.resume(|| request.provide(answer))?
                }
                CryptoRequest::Sign(request) => {
                    let begin = Instant::now();
                    let answer = hash(request.data());
                    self.crypto_ns += begin.elapsed().as_nanos();
                    self.resume(|| request.provide(answer))?
                }
                CryptoRequest::Verify(request) => {
                    let begin = Instant::now();
                    let valid = hash(request.data()) == request.signature();
                    assert!(valid);
                    self.crypto_ns += begin.elapsed().as_nanos();
                    self.resume(|| request.provide(valid))?
                }
                CryptoRequest::Digest(_) => panic!("incremental only"),
            };
        }
    }
}

struct Fixture {
    label: String,
    xml: String,
    options: SigningOptions,
    text: String,
    partition: usize,
}

impl Fixture {
    fn new(
        kind: &str,
        bytes: usize,
        partition: usize,
        refs: usize,
        depth: usize,
        width: usize,
    ) -> Self {
        let mut declarations = String::new();
        for i in 0..width {
            write!(declarations, " xmlns:p{i}='urn:p{i}'").unwrap();
        }
        let mut xml = format!("<r Id='root'{declarations}>");
        for _ in 1..depth {
            xml.push_str("<n>");
        }
        let mut uris = Vec::new();
        for id in 0..refs {
            match kind {
                "identical" => uris.push("#root".to_owned()),
                "whole" => uris.push(String::new()),
                "disjoint" => {
                    write!(xml, "<x Id='i{id}'>marker</x>").unwrap();
                    uris.push(format!("#i{id}"));
                }
                "nested" => {
                    write!(xml, "<x Id='i{id}'>").unwrap();
                    uris.push(format!("#i{id}"));
                }
                _ => unreachable!(),
            }
        }
        if kind != "disjoint" {
            xml.push_str("marker");
        }
        if kind == "nested" {
            xml.push_str(&"</x>".repeat(refs));
        }
        for _ in 1..depth {
            xml.push_str("</n>");
        }
        xml.push_str("</r>");
        let options = SigningOptions::new(C14n::Exclusive, SignatureMethod::RsaSha256)
            .with_detached_signature()
            .with_references(uris.iter().map(|uri| {
                SignReference::new(uri, DigestMethod::Sha256)
                    .with_canonicalization_method(C14n::Exclusive)
            }));
        // Six bytes, with escaped ASCII and a complete two-byte UTF-8 character.
        let mut text = "a&<é!".repeat(bytes / 6);
        text.push_str(&"x".repeat(bytes % 6));
        Self {
            label: format!("{kind}-bytes{bytes}-part{partition}-refs{refs}-depth{depth}-ns{width}"),
            xml,
            options,
            text,
            partition,
        }
    }

    fn events(&self) -> Corpus<'_> {
        Corpus::parse_with_options(&self.xml, &fixture_reader_options()).unwrap()
    }

    fn feed_prepared(&self, events: &Corpus<'_>, mut push: impl FnMut(&XmlEvent<'_, '_>)) {
        for event in events.iter() {
            if matches!(event.kind(), EventKind::Text(_)) {
                let mut start = 0;
                while start < self.text.len() {
                    let mut end = (start + self.partition).min(self.text.len());
                    while !self.text.is_char_boundary(end) {
                        end += 1;
                    }
                    push(&events.text(&self.text[start..end]));
                    start = end;
                }
            } else {
                push(&event);
            }
        }
    }

    fn feed(&self, push: impl FnMut(&XmlEvent<'_, '_>)) {
        let events = self.events();
        self.feed_prepared(&events, push);
    }
}

fn sign(fixture: &Fixture) -> Signature {
    let memory = GlobalPool::new();
    let mut caller = Caller::default();
    let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
    fixture.feed(|event| caller.drive(signer.push(event).unwrap()).unwrap());
    caller.drive(signer.finish().unwrap()).unwrap()
}

fn preflight(fixture: &Fixture) -> SignatureForStreaming {
    let signature = sign(fixture);
    let normalized = fixture.xml.replace(
        "marker",
        &fixture.text.replace('&', "&amp;").replace('<', "&lt;"),
    );
    let document = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(fixture_reader_options()));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &normalized,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    let mut step = dsig::sign(&document, fixture.options.clone()).unwrap();
    let general = loop {
        step = match step {
            SignatureStep::Complete(signature) => break signature,
            SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                assert_eq!(request.algorithm(), DigestMethod::Sha256.as_str());
                let answer = hash(request.data());
                request.provide(answer).unwrap()
            }
            SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                let answer = hash(request.data());
                request.provide(answer).unwrap()
            }
            SignatureStep::Crypto(_) => panic!("navigator preflight"),
        }
    };
    assert_eq!(signature.to_xml(), general.to_xml());
    let metadata = SignatureForStreaming::compile(
        Document::parse(StringEventReader::from_str(&(signature.to_xml()))).unwrap(),
    )
    .unwrap();
    exact_preflight::check(fixture, &document, &signature, &metadata);
    metadata
}

fn run(fixture: &Fixture, metadata: &SignatureForStreaming, verify: bool, rounds: usize) {
    let events = fixture.events();
    let mut push_time = Histogram::default();
    let mut push_allocations = 0usize;
    let mut caller = Caller {
        rounds,
        ..Caller::default()
    };
    let began = Instant::now();
    let ((finished_live, result_dropped_live, pool_dropped_live), stats) = alloc::measure(|| {
        let memory = GlobalPool::new();
        let retained = if verify {
            let mut verifier = caller
                .drive(metadata.verify_events(&memory).unwrap())
                .unwrap();
            fixture.feed_prepared(&events, |event| {
                let before = alloc::snapshot().allocations;
                let push_started = Instant::now();
                let step = verifier.push(event).unwrap();
                push_time.add(push_started.elapsed().as_nanos());
                push_allocations += alloc::snapshot().allocations - before;
                caller.drive(step).unwrap();
            });
            let result = caller.drive(verifier.finish().unwrap()).unwrap();
            assert!(result.is_valid());
            assert_eq!(
                result.references().len(),
                fixture.options.references().len()
            );
            let live = alloc::snapshot().live;
            drop(result);
            live
        } else {
            let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
            fixture.feed_prepared(&events, |event| {
                let before = alloc::snapshot().allocations;
                let push_started = Instant::now();
                let step = signer.push(event).unwrap();
                push_time.add(push_started.elapsed().as_nanos());
                push_allocations += alloc::snapshot().allocations - before;
                caller.drive(step).unwrap();
            });
            let result = caller.drive(signer.finish().unwrap()).unwrap();
            let live = alloc::snapshot().live;
            drop(result);
            live
        };
        let dropped = alloc::snapshot().live;
        drop(memory);
        (retained, dropped, alloc::snapshot().live)
    });
    let nanos = began.elapsed().as_nanos();
    assert!(!caller.live.iter().any(|live| *live));
    println!(
        "{{\"probe\":\"synthetic-report-only\",\"cell\":\"{}\",\"verify\":{},\"caller_extra_passes\":{},\"elapsed_ns\":{},\"events\":{},\"canonical_bytes\":{},\"updates\":{},\"min_update\":{},\"max_update\":{},\"allocations\":{},\"allocated_bytes\":{},\"peak_heap\":{},\"pending_peak_heap\":{},\"finished_heap\":{},\"result_dropped_heap\":{},\"pool_dropped_heap\":{},\"push_allocations\":{},\"push_ns\":{},\"push_p50_upper_ns\":{},\"push_p95_upper_ns\":{},\"push_p99_upper_ns\":{},\"resume_samples\":{},\"resume_ns\":{},\"resume_p95_upper_ns\":{},\"caller_ns\":{},\"update_buffer_instances\":{},\"update_buffer_bytes\":{},\"observed_pending_lifetime_samples\":{},\"observed_pending_lifetime_p95_upper_ns\":{},\"caller_context_stack_bytes\":{},\"capacity_accounting\":\"actual pending aggregate heap; individual Vec spare capacity not attributed\"}}",
        fixture.label,
        verify,
        rounds,
        nanos,
        push_time.count,
        caller.bytes,
        caller.updates,
        caller.min_update,
        caller.max_update,
        stats.allocations,
        stats.total,
        stats.peak,
        caller.peak_pending,
        finished_live,
        result_dropped_live,
        pool_dropped_live,
        push_allocations,
        push_time.total_ns,
        push_time.percentile(50),
        push_time.percentile(95),
        push_time.percentile(99),
        caller.resume.count,
        caller.resume.total_ns,
        caller.resume.percentile(95),
        caller.crypto_ns,
        caller.updates,
        caller.update_pending_bytes,
        caller.update_lifetime.count,
        caller.update_lifetime.percentile(95),
        mem::size_of::<([u64; 64], [bool; 64])>(),
    );
    println!(
        "{{\"cell\":\"{}\",\"phase\":\"allocation-attribution\",\"verify\":{},\"caller_extra_passes\":{},\"push_allocations\":{},\"resume_allocations\":{},\"caller_digest_answer_allocations\":{},\"caller_signature_answer_allocations\":{}}}",
        fixture.label,
        verify,
        rounds,
        push_allocations,
        caller.resume_allocations,
        caller.finishes,
        usize::from(!verify),
    );
}

fn cancellation(fixture: &Fixture, refuse: bool) {
    let events = fixture.events();
    let ((), stats) = alloc::measure(|| {
        let memory = GlobalPool::new();
        let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
        let mut caller = Caller::default();
        caller
            .drive(signer.push(&events.get(0).unwrap()).unwrap())
            .unwrap();
        let pending = {
            let event = events.get(1).unwrap();
            let step = signer.push(&event).unwrap();
            let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = step else {
                panic!("subtree starts")
            };
            let step = request.provide(()).unwrap();
            let SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) = step else {
                panic!("update")
            };
            let pending = alloc::snapshot();
            if refuse {
                let error = Error::well_formedness(Position::START)
                    .with_context("benchmark provider refusal");
                request.fail(error).unwrap_err();
            } else {
                drop(request);
            }
            pending
        };
        signer.finish().unwrap_err();
        drop(memory);
        println!(
            "{{\"cell\":\"{}\",\"lifecycle\":\"{}\",\"pending_live\":{},\"after_session_and_pool_drop\":{}}}",
            fixture.label,
            if refuse {
                "provider-failure"
            } else {
                "cancellation"
            },
            pending.live,
            alloc::snapshot().live
        );
    });
    hint::black_box(stats);
}

#[expect(
    clippy::too_many_lines,
    reason = "independent benchmark fixture matrix and dispatch"
)]
fn main() {
    if env::var_os("DSIG_REAL_SHA1_ONLY").is_some() {
        sha1_caller::run_samples();
        return;
    }
    let full = env::args().any(|arg| arg == "--full");
    let filter = env::var("DSIG_FILTER").unwrap_or_default();
    let repetitions: usize = env::var("DSIG_REPETITIONS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let mut fixtures = Vec::new();
    for bytes in if full {
        vec![1024, 1024 * 1024, 16 * 1024 * 1024]
    } else {
        vec![1024, 1024 * 1024]
    } {
        for partition in if full {
            vec![1, 64, 4096, usize::MAX]
        } else {
            vec![64, 4096, usize::MAX]
        } {
            fixtures.push(Fixture::new("whole", bytes, partition, 1, 1, 0));
        }
    }
    for refs in [1, 8, 64] {
        for kind in ["disjoint", "nested", "identical"] {
            fixtures.push(Fixture::new(kind, 1024, 64, refs, 1, 0));
        }
    }
    for depth in [16, 32, 64] {
        for width in [0, 8, 64] {
            fixtures.push(Fixture::new("identical", 1024, 64, 1, depth, width));
        }
    }
    if full {
        fixtures.push(lifecycle::metadata_boundary_fixture());
        for count in [1, 1000, 65_536] {
            let mut fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
            fixture.label = format!("id-cardinality-{count}");
            let mut children = String::new();
            for id in 1..count {
                write!(children, "<x Id='id{id}'/>").unwrap();
            }
            fixture.xml = fixture.xml.replace("marker", &format!("{children}marker"));
            fixtures.push(fixture);

            let mut fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
            fixture.xml = fixture.xml.replace(" Id='root'", "");
            let names = fixture.events().name_count();
            let total = if count == 1 { names } else { count };
            fixture.label = format!("name-cardinality-total{total}-dynamic-probe{count}");
            let mut children = String::new();
            for id in names..total {
                write!(children, "<n{id}/>").unwrap();
            }
            fixture.xml = fixture.xml.replace("marker", &format!("{children}marker"));
            assert_eq!(fixture.events().name_count(), total);
            fixtures.push(fixture);
        }
        for namespaces in [false, true] {
            let mut fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
            fixture.label = if namespaces {
                "namespace-count-4096"
            } else {
                "attribute-count-4096"
            }
            .into();
            let mut attributes = String::new();
            for id in 0..if namespaces { 4096 } else { 4095 } {
                if namespaces {
                    write!(attributes, " xmlns:p{id}='urn:x'").unwrap();
                } else {
                    write!(attributes, " a{id}=''").unwrap();
                }
            }
            fixture.xml = fixture
                .xml
                .replace("<r Id='root'>", &format!("<r Id='root'{attributes}>"));
            fixtures.push(fixture);
        }
        let mut context = Fixture::new("whole", 1024, 4096, 1, 1, 0);
        context.label = "open-context-bytes-4194304".into();
        context.xml = context.xml.replace(
            "<r Id='root'>",
            &format!(
                "<r Id='root' xml:lang='{}'>",
                "x".repeat(4 * 1024 * 1024 - 132)
            ),
        );
        fixtures.push(context);
        let mut ids = Fixture::new("whole", 1024, 4096, 1, 1, 0);
        ids.label = "id-bytes-4194304".into();
        ids.xml = ids.xml.replace(
            "marker",
            &format!(
                "<x Id='{}'/><x Id='{}'/>marker",
                "a".repeat(2 * 1024 * 1024),
                "b".repeat(2 * 1024 * 1024 - 4)
            ),
        );
        fixtures.push(ids);
        let mut names = Fixture::new("whole", 1024, 4096, 1, 1, 0);
        names.label = "name-bytes-4194304".into();
        names.xml = names.xml.replace(
            "marker",
            &format!("<{}/>marker", "n".repeat(4 * 1024 * 1024 - 3)),
        );
        fixtures.push(names);
    }
    for fixture in &fixtures {
        if !fixture.label.contains(&filter) {
            continue;
        }
        let metadata = preflight(fixture);
        lifecycle::plan_lifecycle(fixture);
        lifecycle::verify_with_compilation(fixture);
        for _ in 0..repetitions {
            for verify in [false, true] {
                for rounds in [0, 8] {
                    run(fixture, &metadata, verify, rounds);
                }
            }
        }
    }
    cancellation(&Fixture::new("identical", 1024, 64, 1, 1, 0), false);
    cancellation(&Fixture::new("identical", 1024, 64, 1, 1, 0), true);
    lifecycle::caller_wait();
    if full {
        lifecycle::response_boundaries();
    }
}
