use super::*;
use core::array;
use sha1::{Digest, Sha1};

const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";

struct Cpu {
    states: [Option<Sha1>; 64],
    caller_ns: u128,
    resume_ns: u128,
    bytes: usize,
    updates: usize,
}

impl Cpu {
    fn new() -> Self {
        Self {
            states: array::from_fn(|_| None),
            caller_ns: 0,
            resume_ns: 0,
            bytes: 0,
            updates: 0,
        }
    }
    fn drive<'a, T: 'a>(&mut self, mut step: SignatureStep<'a, T>) -> T {
        loop {
            let begin = Instant::now();
            step = match step {
                SignatureStep::Complete(value) => return value,
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    assert_eq!(request.algorithm(), SHA1);
                    assert!(self.states[request.id()].replace(Sha1::new()).is_none());
                    self.caller_ns += begin.elapsed().as_nanos();
                    let resume = Instant::now();
                    let next = request.provide(()).unwrap();
                    self.resume_ns += resume.elapsed().as_nanos();
                    next
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    self.states[request.id()]
                        .as_mut()
                        .unwrap()
                        .update(request.data());
                    self.bytes += request.data().len();
                    self.updates += 1;
                    self.caller_ns += begin.elapsed().as_nanos();
                    let resume = Instant::now();
                    let next = request.provide(()).unwrap();
                    self.resume_ns += resume.elapsed().as_nanos();
                    next
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    let bytes = self.states[request.id()]
                        .take()
                        .unwrap()
                        .finalize()
                        .to_vec();
                    self.caller_ns += begin.elapsed().as_nanos();
                    let resume = Instant::now();
                    let next = request.provide(bytes).unwrap();
                    self.resume_ns += resume.elapsed().as_nanos();
                    next
                }
                SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                    let bytes = hash(request.data());
                    self.caller_ns += begin.elapsed().as_nanos();
                    let resume = Instant::now();
                    let next = request.provide(bytes).unwrap();
                    self.resume_ns += resume.elapsed().as_nanos();
                    next
                }
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    assert_eq!(hash(request.data()), request.signature());
                    self.caller_ns += begin.elapsed().as_nanos();
                    let resume = Instant::now();
                    let next = request.provide(true).unwrap();
                    self.resume_ns += resume.elapsed().as_nanos();
                    next
                }
                SignatureStep::Crypto(_) => panic!("incremental benchmark request"),
            }
        }
    }
}

pub(super) fn run_samples() {
    for bytes in [1024, 1024 * 1024] {
        for references in [1, 8, 64] {
            let fixture = Fixture::new("identical", bytes, 4096, references, 1, 0);
            let config =
                fixture
                    .options
                    .clone()
                    .with_references(fixture.options.references().iter().map(|reference| {
                        SignReference::new(reference.uri(), DigestMethod::from_uri(SHA1))
                            .with_canonicalization_method(C14n::Exclusive)
                    }));
            let memory = GlobalPool::new();
            let mut cpu = Cpu::new();
            let mut signer = dsig::sign_events(config.clone(), &memory).unwrap();
            fixture.feed(|event| cpu.drive(signer.push(event).unwrap()));
            let signature = cpu.drive(signer.finish().unwrap());
            let metadata = SignatureForStreaming::compile(
                Document::parse(StringEventReader::from_str(&(signature.to_xml()))).unwrap(),
            )
            .unwrap();
            let mock = preflight(&fixture);
            let events = fixture.events();
            for _ in 0..3 {
                for verify in [false, true] {
                    run(&fixture, &mock, verify, 0);
                    let begin = Instant::now();
                    let ((caller_ns, resume_ns, canonical_bytes, updates), stats) =
                        alloc::measure(|| {
                            let memory = GlobalPool::new();
                            let mut cpu = Cpu::new();
                            if verify {
                                let mut verifier =
                                    cpu.drive(metadata.verify_events(&memory).unwrap());
                                fixture.feed_prepared(&events, |event| {
                                    cpu.drive(verifier.push(event).unwrap());
                                });
                                let result = cpu.drive(verifier.finish().unwrap());
                                assert!(result.is_valid());
                                assert_eq!(result.references().len(), references);
                            } else {
                                let mut signer =
                                    dsig::sign_events(config.clone(), &memory).unwrap();
                                fixture.feed_prepared(&events, |event| {
                                    cpu.drive(signer.push(event).unwrap());
                                });
                                drop(cpu.drive(signer.finish().unwrap()));
                            }
                            assert!(cpu.states.iter().all(Option::is_none));
                            drop(memory);
                            (cpu.caller_ns, cpu.resume_ns, cpu.bytes, cpu.updates)
                        });
                    assert_eq!(stats.live, 0);
                    println!(
                        "{{\"cell\":\"{}\",\"probe\":\"real-incremental-digest-caller\",\"digest\":\"SHA-1\",\"signature_control\":\"FNV; not production signature crypto\",\"verify\":{},\"elapsed_ns\":{},\"caller_ns\":{},\"resume_ns\":{},\"canonical_bytes\":{},\"updates\":{},\"caller_state_stack_bytes\":{},\"peak_heap\":{},\"after_drop_heap\":{},\"allocations\":{},\"allocated_bytes\":{}}}",
                        fixture.label,
                        verify,
                        begin.elapsed().as_nanos(),
                        caller_ns,
                        resume_ns,
                        canonical_bytes,
                        updates,
                        mem::size_of::<[Option<Sha1>; 64]>(),
                        stats.peak,
                        stats.live,
                        stats.allocations,
                        stats.total,
                    );
                }
            }
        }
    }
}
