//! Event-stream helpers: a hashing crypto driver and signing and verification loops.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test helpers")]

use crate::owned_events::{OwnedEvent, OwnedEvents};

use crate::support::reader_options;
use bytesbuf::mem::GlobalPool;
use core::fmt;
use exemel::Error;
use exemel::Position;
use exemel::Result;
use exemel::dom::Document;
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct Hash(u64);

impl Hash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn update(&mut self, data: &[u8]) {
        for byte in data {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn finish(&self) -> Vec<u8> {
        self.0.to_be_bytes().to_vec()
    }

    fn for_algorithm(algorithm: &str) -> Result<Self> {
        let mut hash = Self::new();
        if algorithm == DigestMethod::Sha512.as_str() {
            hash.update(b"sha512-test-domain");
        } else if algorithm != DigestMethod::Sha256.as_str() {
            return Err(Error::well_formedness(Position::new(123, 7, 9))
                .with_context("test caller refused digest algorithm"));
        }
        Ok(hash)
    }
}

pub(crate) fn hash(data: &[u8]) -> Vec<u8> {
    let mut hash = Hash::new();
    hash.update(data);
    hash.finish()
}

#[derive(Default)]
pub(crate) struct Cpu {
    states: BTreeMap<usize, Hash>,
    pub(crate) starts: usize,
    pub(crate) updates: usize,
    pub(crate) finishes: usize,
    pub(crate) max_update: usize,
    pub(crate) max_live: usize,
    pub(crate) reject_signature: bool,
    pub(crate) corrupt_digest: bool,
    pub(crate) start_log: Vec<(usize, String)>,
    pub(crate) finish_log: Vec<(usize, Vec<u8>)>,
    pub(crate) payloads: BTreeMap<usize, Vec<u8>>,
    pub(crate) request_order: Vec<(&'static str, usize)>,
}

impl Cpu {
    pub(crate) fn drive<'a, T: 'a>(&mut self, mut step: SignatureStep<'a, T>) -> Result<T> {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return Ok(value),
                SignatureStep::Crypto(request) => match request {
                    CryptoRequest::Digest(request) => {
                        let mut hash = match Hash::for_algorithm(request.algorithm()) {
                            Ok(hash) => hash,
                            Err(error) => return request.fail(error).map(|_| unreachable!()),
                        };
                        hash.update(request.data());
                        let digest = hash.finish();
                        request.provide(digest)?
                    }
                    CryptoRequest::Sign(request) => {
                        let signature = hash(request.data());
                        request.provide(signature)?
                    }
                    CryptoRequest::Verify(request) => {
                        let valid =
                            !self.reject_signature && hash(request.data()) == request.signature();
                        request.provide(valid)?
                    }
                    CryptoRequest::DigestStart(request) => {
                        self.request_order.push(("start", request.id()));
                        let hash = match Hash::for_algorithm(request.algorithm()) {
                            Ok(hash) => hash,
                            Err(error) => return request.fail(error).map(|_| unreachable!()),
                        };
                        self.start_log
                            .push((request.id(), request.algorithm().into()));
                        assert!(self.states.insert(request.id(), hash).is_none());
                        assert!(self.payloads.insert(request.id(), Vec::new()).is_none());
                        self.starts += 1;
                        self.max_live = self.max_live.max(self.states.len());
                        request.provide(())?
                    }
                    CryptoRequest::DigestUpdate(request) => {
                        self.request_order.push(("update", request.id()));
                        self.payloads
                            .get_mut(&request.id())
                            .expect("started payload")
                            .extend_from_slice(request.data());
                        self.states
                            .get_mut(&request.id())
                            .expect("started digest")
                            .update(request.data());
                        self.max_update = self.max_update.max(request.data().len());
                        self.updates += 1;
                        request.provide(())?
                    }
                    CryptoRequest::DigestFinish(request) => {
                        self.request_order.push(("finish", request.id()));
                        let mut digest = self
                            .states
                            .remove(&request.id())
                            .expect("started digest")
                            .finish();
                        if self.corrupt_digest {
                            digest[0] ^= 1;
                        }
                        self.finishes += 1;
                        self.finish_log.push((request.id(), digest.clone()));
                        request.provide(digest)?
                    }
                },
            };
        }
    }
}

pub(crate) fn next_event<'a, 'input>(
    reader: &'a mut StringEventReader<'input>,
) -> Result<XmlEvent<'a, 'input>> {
    reader
        .next_event()
        .expect("XML fixture contains another event")
}

#[track_caller]
pub(crate) fn assert_error<T: fmt::Debug>(result: Result<T>, context: &str) {
    let error = result.expect_err(context);
    assert!(
        error
            .context()
            .is_some_and(|actual| actual.contains(context)),
        "expected error context containing {context:?}, got {error:?}"
    );
}

pub(crate) fn options(method: C14n, uris: &[&str]) -> SigningOptions {
    SigningOptions::new(method, SignatureMethod::RsaSha256)
        .with_detached_signature()
        .with_references(uris.iter().map(|uri| {
            SignReference::new(uri, DigestMethod::Sha256).with_canonicalization_method(method)
        }))
}

pub(crate) fn sign(input: &str, options: &SigningOptions) -> Result<(dsig::Signature, Cpu)> {
    let memory = GlobalPool::new();
    let mut cpu = Cpu::default();
    let mut signer = dsig::sign_events(options.clone(), &memory)?;
    let mut reader = StringEventReader::from_str_with_options(input, &reader_options());
    while let Some(event) = reader.next_event() {
        cpu.drive(signer.push(&event?)?)?;
    }
    let signature = cpu.drive(signer.finish()?)?;
    Ok((signature, cpu))
}

pub(crate) fn verify(
    input: &str,
    signature: &dsig::Signature,
    cpu: &mut Cpu,
) -> Result<dsig::StreamVerification> {
    let metadata = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let memory = GlobalPool::new();
    let mut verifier = cpu.drive(metadata.verify_events(&memory)?)?;
    let mut reader = StringEventReader::from_str_with_options(input, &reader_options());
    while let Some(event) = reader.next_event() {
        cpu.drive(verifier.push(&event?)?)?;
    }
    cpu.drive(verifier.finish()?)
}

pub(crate) const MIB: usize = 1024 * 1024;

#[track_caller]
pub(crate) fn exact_error<T>(result: Result<T>, context: &str) {
    match result {
        Err(error) => assert_eq!(error.context(), Some(context)),
        Ok(_) => panic!("expected {context}"),
    }
}

pub(crate) fn fixture(parts: usize) -> OwnedEvents {
    // 1 document; 2 PI; 3 root; 4 a; 5 comment; 6 b; 7.. text;
    // 7+parts /b; 8+parts /a; 9+parts c; 10+parts /c;
    // 11+parts /root; 12+parts trailing PI; 13+parts document end.
    let input =
        "<?pre x?><r><a Id='a'><!--excluded--><b Id='b'>abcd</b></a><c Id='c'/></r><?post y?>";
    partitioned_events(input, parts)
}

pub(crate) fn partitioned_events(input: &str, parts: usize) -> OwnedEvents {
    let mut reader = StringEventReader::from_str_with_options(input, &reader_options());
    let mut events = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::Text(_)) {
            for index in 0..parts {
                let start = index * 4 / parts;
                let end = (index + 1) * 4 / parts;
                events.push(OwnedEvent::capture(&XmlEvent::text(&"abcd"[start..end])));
            }
        } else {
            events.push(OwnedEvent::capture(&event));
        }
    }
    OwnedEvents(events)
}

pub(crate) fn sign_sequence(
    events: &[XmlEvent<'_, '_>],
    config: &SigningOptions,
) -> (dsig::Signature, Cpu) {
    let memory = GlobalPool::new();
    let mut signer = dsig::sign_events(config.clone(), &memory).unwrap();
    let mut cpu = Cpu::default();
    for event in events {
        cpu.drive(signer.push(event).unwrap()).unwrap();
    }
    (cpu.drive(signer.finish().unwrap()).unwrap(), cpu)
}

pub(crate) fn verify_sequence(
    events: &[XmlEvent<'_, '_>],
    signature: &dsig::Signature,
    cpu: &mut Cpu,
) -> dsig::StreamVerification {
    let metadata = SignatureForStreaming::compile(
        Document::parse(StringEventReader::from_str(&(signature.to_xml()))).unwrap(),
    )
    .unwrap();
    let memory = GlobalPool::new();
    let mut verifier = cpu.drive(metadata.verify_events(&memory).unwrap()).unwrap();
    for event in events {
        cpu.drive(verifier.push(event).unwrap()).unwrap();
    }
    cpu.drive(verifier.finish().unwrap()).unwrap()
}

pub(crate) fn root<'a>() -> XmlEvent<'a, 'a> {
    XmlEvent::start_element(XmlName::new("r"))
}
