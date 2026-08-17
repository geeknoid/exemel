use super::*;

use exemel::c14n::CanonicalizerError;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::ElementRef;
use std::collections::BTreeMap;

struct Oracle {
    bytes: Vec<Vec<u8>>,
    offsets: Vec<usize>,
    active: Vec<bool>,
    starts: Vec<usize>,
    finish: usize,
    last_update: Option<usize>,
}

impl Oracle {
    fn new(bytes: Vec<Vec<u8>>) -> Self {
        let count = bytes.len();
        Self {
            bytes,
            offsets: vec![0; count],
            active: vec![false; count],
            starts: Vec::new(),
            finish: 0,
            last_update: None,
        }
    }
    fn drive<'a, T: 'a>(&mut self, mut step: SignatureStep<'a, T>) -> T {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return value,
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    assert_eq!(request.algorithm(), DigestMethod::Sha256.as_str());
                    assert!(!self.active[request.id()]);
                    self.active[request.id()] = true;
                    self.starts.push(request.id());
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    let id = request.id();
                    assert!(self.active[id]);
                    assert!(self.last_update.is_none_or(|previous| previous <= id));
                    self.last_update = Some(id);
                    let start = self.offsets[id];
                    let end = start + request.data().len();
                    assert_eq!(request.data(), &self.bytes[id][start..end]);
                    self.offsets[id] = end;
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    let id = request.id();
                    assert_eq!(id, self.finish);
                    self.finish += 1;
                    assert!(self.active[id]);
                    self.active[id] = false;
                    assert_eq!(self.offsets[id], self.bytes[id].len());
                    let digest = hash(&self.bytes[id]);
                    request.provide(digest).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                    let signature = hash(request.data());
                    request.provide(signature).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    assert_eq!(hash(request.data()), request.signature());
                    request.provide(true).unwrap()
                }
                SignatureStep::Crypto(_) => panic!("unexpected preflight request"),
            }
        }
    }
}

fn collect(
    chunks: impl Iterator<Item = Result<bytesbuf::BytesView, CanonicalizerError>>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    for chunk in chunks {
        chunk
            .unwrap()
            .consume_all_slices(|part| bytes.extend_from_slice(part));
    }
    bytes
}

#[expect(
    clippy::too_many_lines,
    reason = "independent canonical-byte and lifecycle assertions"
)]
pub(super) fn check(
    fixture: &Fixture,
    document: &Document,
    signature: &Signature,
    metadata: &SignatureForStreaming,
) {
    let memory = GlobalPool::new();
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build();
    let bytes: Vec<_> = fixture
        .options
        .references()
        .iter()
        .map(|reference| {
            if reference.uri().is_empty() {
                collect(engine.canonicalize(document, &memory))
            } else {
                let value = &reference.uri()[1..];
                let node = document
                    .root()
                    .as_node()
                    .descendants()
                    .find(|node| {
                        node.as_element()
                            .into_iter()
                            .flat_map(ElementRef::attributes)
                            .any(|attribute| {
                                attribute.local_name() == "Id" && attribute.value() == value
                            })
                    })
                    .unwrap();
                collect(engine.canonicalize_subtree(node, &memory))
            }
        })
        .collect();
    let mut selections = BTreeMap::new();
    let mut stack = Vec::new();
    let mut position = 0u64;
    fixture.feed(|event| {
        position += 1;
        match event.kind() {
            EventKind::StartElement { attributes, .. } => {
                let id = attributes
                    .iter()
                    .find(|a| a.name.local == "Id")
                    .map(|a| a.value.to_owned());
                if let Some(id) = &id {
                    selections.insert(id.clone(), (position, 0));
                }
                stack.push(id);
            }
            EventKind::EndElement { .. } => {
                if let Some(id) = stack.pop().unwrap() {
                    selections.get_mut(&id).unwrap().1 = position;
                }
            }
            _ => {}
        }
    });
    let spans: Vec<_> = fixture
        .options
        .references()
        .iter()
        .map(|reference| {
            if reference.uri().is_empty() {
                (1, position)
            } else {
                selections[&reference.uri()[1..]]
            }
        })
        .collect();
    let mut starts: Vec<_> = (0..spans.len()).collect();
    starts.sort_by_key(|id| (spans[*id].0, *id));
    let mut oracle = Oracle::new(bytes.clone());
    let mut signer = dsig::sign_events(fixture.options.clone(), &memory).unwrap();
    fixture.feed(|event| {
        oracle.last_update = None;
        oracle.drive(signer.push(event).unwrap());
    });
    assert_eq!(
        oracle.drive(signer.finish().unwrap()).to_xml(),
        signature.to_xml()
    );
    assert_eq!(oracle.starts, starts);
    let mut oracle = Oracle::new(bytes);
    let mut verifier = oracle.drive(metadata.verify_events(&memory).unwrap());
    fixture.feed(|event| {
        oracle.last_update = None;
        oracle.drive(verifier.push(event).unwrap());
    });
    let verdict = oracle.drive(verifier.finish().unwrap());
    assert!(verdict.is_valid());
    assert_eq!(oracle.starts, starts);
    let actual: Vec<_> = verdict
        .references()
        .iter()
        .map(|reference| {
            (
                reference.uri(),
                reference.start_event(),
                reference.end_event(),
            )
        })
        .collect();
    let expected: Vec<_> = fixture
        .options
        .references()
        .iter()
        .zip(spans)
        .map(|(reference, (start, end))| (reference.uri(), start, end))
        .collect();
    assert_eq!(actual, expected);
}
