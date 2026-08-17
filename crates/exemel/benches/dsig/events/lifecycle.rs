use super::*;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use std::thread;
use std::time::Duration;

pub(super) fn response_boundaries() {
    let fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
    let metadata = preflight(&fixture);
    let events = fixture.events();
    for signature_answer in [false, true] {
        let ((pending, finished), stats) = alloc::measure(|| {
            let memory = GlobalPool::new();
            let mut caller = Caller::default();
            let observed = if signature_answer {
                let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
                fixture.feed_prepared(&events, |event| {
                    caller.drive(signer.push(event).unwrap()).unwrap();
                });
                let step = signer.finish().unwrap();
                let SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) = step else {
                    panic!("digest finish")
                };
                let step = request.provide(vec![1; 8]).unwrap();
                let SignatureStep::Crypto(CryptoRequest::Sign(request)) = step else {
                    panic!("sign")
                };
                let pending = alloc::snapshot().live;
                let SignatureStep::Complete(signature) =
                    request.provide(vec![1; 1024 * 1024]).unwrap()
                else {
                    panic!("complete")
                };
                assert_eq!(signature.signature_value().len(), 1024 * 1024);
                let finished = alloc::snapshot().live;
                drop(signature);
                (pending, finished)
            } else {
                let mut verifier = caller
                    .drive(metadata.verify_events(&memory).unwrap())
                    .unwrap();
                fixture.feed_prepared(&events, |event| {
                    caller.drive(verifier.push(event).unwrap()).unwrap();
                });
                let step = verifier.finish().unwrap();
                let SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) = step else {
                    panic!("digest finish")
                };
                let pending = alloc::snapshot().live;
                let SignatureStep::Complete(verdict) =
                    request.provide(vec![1; 1024 * 1024]).unwrap()
                else {
                    panic!("complete")
                };
                assert!(!verdict.is_valid());
                assert_eq!(verdict.references(), []);
                (pending, alloc::snapshot().live)
            };
            drop(memory);
            observed
        });
        assert_eq!(stats.live, 0);
        println!(
            "{{\"lifecycle\":\"{}\",\"caller_answer_bytes\":1048576,\"pending_heap\":{},\"finished_heap\":{},\"after_drop_heap\":{},\"peak_heap\":{},\"allocated_bytes\":{}}}",
            if signature_answer {
                "signature-answer-at-cap"
            } else {
                "aggregate-digest-answer-at-cap-expected-invalid"
            },
            pending,
            finished,
            stats.live,
            stats.peak,
            stats.total,
        );
    }
}

pub(super) fn caller_wait() {
    let fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
    let events = fixture.events();
    let ((wait_ns, pending_heap), stats) = alloc::measure(|| {
        let memory = GlobalPool::new();
        let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
        let mut caller = Caller::default();
        caller
            .drive(signer.push(&events.get(0).unwrap()).unwrap())
            .unwrap();
        let (wait_ns, pending) = {
            let event = events.get(1).unwrap();
            let step = signer.push(&event).unwrap();
            let SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) = step else {
                panic!("root update")
            };
            let pending = alloc::snapshot().live;
            let begin = Instant::now();
            thread::sleep(Duration::from_micros(100));
            let waited = begin.elapsed().as_nanos();
            caller
                .drive(SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)))
                .unwrap();
            (waited, pending)
        };
        // The remaining borrowed events are consumed only after the response.
        for event in events.iter().skip(2) {
            caller.drive(signer.push(&event).unwrap()).unwrap();
        }
        drop(caller.drive(signer.finish().unwrap()).unwrap());
        drop(memory);
        (wait_ns, pending)
    });
    assert_eq!(stats.live, 0);
    println!(
        "{{\"lifecycle\":\"synthetic-caller-wait\",\"requested_wait_us\":100,\"observed_wait_ns\":{},\"pending_heap\":{},\"after_drop_heap\":{},\"wait_in_library_timing\":false}}",
        wait_ns, pending_heap, stats.live,
    );
}

pub(super) fn metadata_boundary_fixture() -> Fixture {
    let mut fixture = Fixture::new("whole", 1024, 4096, 1, 1, 0);
    let xml = sign(&fixture).to_xml();
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let signed_info = document
        .root()
        .as_node()
        .descendants()
        .find(|node| node.local_name() == Some("SignedInfo"))
        .unwrap();
    let memory = GlobalPool::new();
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build();
    let base: usize = engine
        .canonicalize_subtree(signed_info, &memory)
        .map(|chunk| chunk.unwrap().len())
        .sum();
    let length = 1024 * 1024 - base + SignatureMethod::RsaSha256.as_str().len();
    let algorithm = format!("{}{}", "&".repeat(length / 5), "a".repeat(length % 5));
    fixture.options = fixture
        .options
        .with_signature_method(SignatureMethod::from_uri(algorithm));
    fixture.label = "signed-info-bytes-1048576".into();
    fixture
}

pub(super) fn plan_lifecycle(fixture: &Fixture) {
    let xml = sign(fixture).to_xml();
    // Warm the same parser/compiler caches without resetting any live accounting
    // inside the measured lifetime.
    drop(
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap(),
    );
    let ((compile_ns, first, cloned, one_dropped, last_dropped), stats) = alloc::measure(|| {
        let input = xml.clone();
        let begin = Instant::now();
        let plan = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&input)).unwrap(),
        )
        .unwrap();
        let compile_ns = begin.elapsed().as_nanos();
        drop(input);
        let first = alloc::snapshot();
        let another = plan.clone();
        let cloned = alloc::snapshot();
        drop(plan);
        let one_dropped = alloc::snapshot();
        drop(another);
        (compile_ns, first, cloned, one_dropped, alloc::snapshot())
    });
    assert_eq!(last_dropped.live, 0);
    println!(
        "{{\"cell\":\"{}\",\"lifecycle\":\"compiled-plan-full-owned-capacity\",\"plan_instances\":2,\"compile_ns\":{},\"compiled_owned_heap\":{},\"cloned_owned_heap\":{},\"one_plan_dropped_heap\":{},\"last_plan_owned_bytes\":{},\"after_last_plan_drop\":{},\"total_allocated_bytes\":{},\"allocations\":{},\"peak_heap\":{},\"capacity_method\":\"actual allocator-owned bytes, including spare capacity; no per-Vec attribution\"}}",
        fixture.label,
        compile_ns,
        first.live,
        cloned.live,
        one_dropped.live,
        one_dropped.live - last_dropped.live,
        last_dropped.live,
        stats.total,
        stats.allocations,
        stats.peak,
    );
}

pub(super) fn verify_with_compilation(fixture: &Fixture) {
    let xml = sign(fixture).to_xml();
    let events = fixture.events();
    let began = Instant::now();
    let ((events_count, bytes, updates, pending, finished), stats) = alloc::measure(|| {
        let plan = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&(xml.clone()))).unwrap(),
        )
        .unwrap();
        let memory = GlobalPool::new();
        let mut caller = Caller::default();
        let mut verifier = caller.drive(plan.verify_events(&memory).unwrap()).unwrap();
        let mut count = 0;
        fixture.feed_prepared(&events, |event| {
            count += 1;
            caller.drive(verifier.push(event).unwrap()).unwrap();
        });
        let result = caller.drive(verifier.finish().unwrap()).unwrap();
        assert!(result.is_valid());
        let finished = alloc::snapshot().live;
        drop(result);
        drop(plan);
        drop(memory);
        (
            count,
            caller.bytes,
            caller.updates,
            caller.peak_pending,
            finished,
        )
    });
    assert_eq!(stats.live, 0);
    println!(
        "{{\"cell\":\"{}\",\"lifecycle\":\"verify-including-compilation\",\"elapsed_ns\":{},\"events\":{},\"canonical_bytes\":{},\"updates\":{},\"peak_heap\":{},\"pending_peak_heap\":{},\"finished_heap\":{},\"after_drop_heap\":{},\"allocations\":{},\"allocated_bytes\":{}}}",
        fixture.label,
        began.elapsed().as_nanos(),
        events_count,
        bytes,
        updates,
        stats.peak,
        pending,
        finished,
        stats.live,
        stats.allocations,
        stats.total,
    );
}
