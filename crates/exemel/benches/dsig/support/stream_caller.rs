use exemel::dsig::{CryptoRequest, SignatureStep};

const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn update(state: &mut u64, data: &[u8]) {
    for &byte in data {
        *state = (*state ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
}

pub(crate) fn digest(data: &[u8]) -> Vec<u8> {
    let mut state = OFFSET;
    update(&mut state, data);
    state.to_be_bytes().to_vec()
}

#[derive(Debug)]
pub(crate) struct Trace {
    pub(crate) starts: Vec<usize>,
    pub(crate) bytes: [usize; 64],
    pub(crate) updates: usize,
    pub(crate) max_update: usize,
    pub(crate) finishes: usize,
}

pub(crate) struct Caller<'a> {
    states: [u64; 64],
    active: [bool; 64],
    expected: Option<&'a [Vec<u8>]>,
    signed_info: Option<&'a [u8]>,
    general_digest: usize,
    pub(crate) trace: Trace,
}

impl<'a> Caller<'a> {
    pub(crate) fn new(expected: Option<&'a [Vec<u8>]>, references: usize) -> Self {
        Self {
            states: [OFFSET; 64],
            active: [false; 64],
            expected,
            signed_info: None,
            general_digest: 0,
            trace: Trace {
                starts: Vec::with_capacity(references),
                bytes: [0; 64],
                updates: 0,
                max_update: 0,
                finishes: 0,
            },
        }
    }

    pub(crate) fn with_signed_info(mut self, bytes: &'a [u8]) -> Self {
        self.signed_info = Some(bytes);
        self
    }

    pub(crate) fn drive<'s, T: 's>(&mut self, mut step: SignatureStep<'s, T>) -> T {
        loop {
            step = match step {
                SignatureStep::Complete(value) => return value,
                SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                    let id = request.id();
                    assert!(!self.active[id]);
                    self.active[id] = true;
                    self.states[id] = OFFSET;
                    self.trace.starts.push(id);
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                    let id = request.id();
                    assert!(self.active[id]);
                    let start = self.trace.bytes[id];
                    let end = start + request.data().len();
                    if let Some(expected) = self.expected {
                        assert_eq!(request.data(), &expected[id][start..end]);
                    }
                    update(&mut self.states[id], request.data());
                    self.trace.bytes[id] = end;
                    self.trace.updates += 1;
                    self.trace.max_update = self.trace.max_update.max(request.data().len());
                    assert!(self.trace.max_update <= 65_536);
                    request.provide(()).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                    let id = request.id();
                    assert!(self.active[id]);
                    self.active[id] = false;
                    self.trace.finishes += 1;
                    request
                        .provide(self.states[id].to_be_bytes().to_vec())
                        .unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                    let id = self.general_digest;
                    self.general_digest += 1;
                    if let Some(expected) = self.expected {
                        assert_eq!(request.data(), &expected[id]);
                    }
                    self.trace.bytes[id] = request.data().len();
                    let answer = digest(request.data());
                    request.provide(answer).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                    let answer = digest(request.data());
                    request.provide(answer).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    if let Some(expected) = self.signed_info {
                        assert_eq!(request.data(), expected);
                    }
                    assert_eq!(digest(request.data()), request.signature());
                    request.provide(true).unwrap()
                }
            };
        }
    }
}
