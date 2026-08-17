use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use bytesbuf::BytesView;
use core::future::poll_fn;
use core::num::NonZeroUsize;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use crate::c14n::CanonicalizerError;
use crate::dsig::model::err;
use crate::dsig::transform_budget::Meter;
use crate::dsig::{
    CryptoRequest, DigestFinishRequest, DigestRequest, DigestStartRequest, DigestUpdateRequest,
    SignRequest, SignatureStep, VerifyRequest,
};
use crate::{LockCell, Result};
use core::result;

enum Request {
    Digest(String, Vec<u8>),
    Sign(String, Vec<u8>),
    Verify(String, Vec<u8>, Vec<u8>, Option<u32>),
    Start(String, usize),
    Update(usize, Vec<u8>),
    Finish(usize),
}

/// The caller's reply to the suspended request; each request reads only the field it asked for.
#[derive(Default)]
struct Answer {
    bytes: Vec<u8>,
    valid: bool,
}

#[derive(Default)]
struct State {
    request: Option<Request>,
    answer: Option<Answer>,
}

#[derive(Clone, Default)]
pub(super) struct Exchange {
    state: Arc<LockCell<State>>,
    output_chunk_size: Option<NonZeroUsize>,
}

impl Exchange {
    pub(super) fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = Some(size);
        self
    }

    // #[gamma::skip(fn_value.one, tag="timeout", reason="Dec10 2dbddffb0701 forces byte-sized cryptographic output and timed out.")]
    pub(super) fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
            .unwrap_or(crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE)
    }

    async fn ask(&self, request: Request) -> Answer {
        self.state.borrow_mut().request = Some(request);
        poll_fn(|_| {
            let answer = self.state.borrow_mut().answer.take();
            match answer {
                Some(answer) => Poll::Ready(answer),
                None => Poll::Pending,
            }
        })
        .await
    }

    pub(super) async fn digest(&self, algorithm: String, bytes: Vec<u8>) -> Vec<u8> {
        self.ask(Request::Digest(algorithm, bytes)).await.bytes
    }

    pub(super) async fn sign(&self, algorithm: String, bytes: Vec<u8>) -> Vec<u8> {
        self.ask(Request::Sign(algorithm, bytes)).await.bytes
    }

    pub(super) async fn verify(
        &self,
        algorithm: String,
        bytes: Vec<u8>,
        signature: Vec<u8>,
        hmac_output_length: Option<u32>,
    ) -> bool {
        self.ask(Request::Verify(
            algorithm,
            bytes,
            signature,
            hmac_output_length,
        ))
        .await
        .valid
    }

    pub(super) async fn canonical_digest(
        &self,
        algorithm: String,
        id: usize,
        chunks: impl Iterator<Item = result::Result<BytesView, CanonicalizerError>>,
        meter: Option<&Meter>,
    ) -> Result<Vec<u8>> {
        self.ask(Request::Start(algorithm, id)).await;
        for chunk in chunks {
            let mut chunk = chunk.map_err(crate::Error::from)?;
            if let Some(meter) = meter {
                meter.charge(chunk.len() as u64)?;
            }
            let mut bytes = Vec::with_capacity(chunk.len());
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            self.ask(Request::Update(id, bytes)).await;
        }
        Ok(self.ask(Request::Finish(id)).await.bytes)
    }
}

pub(super) fn start<'a, T: 'a, F: Future<Output = Result<T>> + Send + 'a>(
    operation: impl FnOnce(Exchange) -> F,
) -> Result<SignatureStep<'a, T>> {
    let exchange = Exchange::default();
    let future = Box::pin(operation(exchange.clone()));
    Driver { future, exchange }.advance(None)
}

struct Driver<'a, T> {
    future: Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>,
    exchange: Exchange,
}

impl<'a, T: 'a> Driver<'a, T> {
    fn advance(mut self, answer: Option<Answer>) -> Result<SignatureStep<'a, T>> {
        self.exchange.state.borrow_mut().answer = answer;
        if let Poll::Ready(result) = self
            .future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            return result.map(SignatureStep::Complete);
        }
        let request = self
            .exchange
            .state
            .borrow_mut()
            .request
            .take()
            .ok_or_else(|| err("signature operation suspended without a request"))?;
        let request = match request {
            Request::Digest(algorithm, bytes) => CryptoRequest::Digest(DigestRequest::new(
                algorithm.into(),
                bytes,
                Box::new(move |bytes| {
                    self.advance(Some(Answer {
                        bytes,
                        valid:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "this answer resumes Exchange::digest, which consumes only bytes; valid is read only after a Verify answer")]
                            false,
                    }))
                }),
            )),
            Request::Sign(algorithm, bytes) => CryptoRequest::Sign(SignRequest::new(
                algorithm,
                bytes,
                Box::new(move |bytes| {
                    self.advance(Some(Answer {
                        bytes,
                        valid:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "this answer resumes Exchange::sign, which consumes only bytes; valid is read only after a Verify answer")]
                            false,
                    }))
                }),
            )),
            Request::Verify(algorithm, bytes, signature, hmac_output_length) => {
                CryptoRequest::Verify(VerifyRequest::new(
                    algorithm,
                    bytes,
                    signature,
                    hmac_output_length,
                    Box::new(move |valid| {
                        self.advance(Some(Answer {
                            bytes: Vec::new(),
                            valid,
                        }))
                    }),
                ))
            }
            Request::Start(algorithm, id) => CryptoRequest::DigestStart(DigestStartRequest::new(
                algorithm,
                id,
                Box::new(move |()| self.advance(Some(Answer::default()))),
            )),
            Request::Update(id, bytes) => CryptoRequest::DigestUpdate(DigestUpdateRequest::new(
                id,
                bytes,
                Box::new(move |()| self.advance(Some(Answer::default()))),
            )),
            Request::Finish(id) => CryptoRequest::DigestFinish(DigestFinishRequest::new(
                id,
                Box::new(move |bytes| {
                    self.advance(Some(Answer {
                        bytes,
                        valid:
                            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "this answer resumes canonical_digest's Finish request, which consumes only bytes; Verify has its own separate answer")]
                            false,
                    }))
                }),
            )),
        };
        Ok(SignatureStep::Crypto(request))
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, reason = "assert expected crypto protocol variants")]

    use super::*;
    use core::future;
    use core::iter;

    #[test]
    fn verification_requests_preserve_algorithm_and_hmac_length_until_resumption() {
        let step = start(|exchange| async move {
            Ok(exchange
                .verify(
                    "urn:custom:verify".into(),
                    b"signed payload".to_vec(),
                    b"signature bytes".to_vec(),
                    Some(128),
                )
                .await)
        })
        .expect("verification request");
        let SignatureStep::Crypto(CryptoRequest::Verify(request)) = step else {
            panic!("expected verification request")
        };
        assert_eq!(request.algorithm(), "urn:custom:verify");
        assert_eq!(request.data(), b"signed payload");
        assert_eq!(request.signature(), b"signature bytes");
        assert_eq!(request.hmac_output_length(), Some(128));
        let SignatureStep::Complete(valid) = request.provide(true).expect("resumed verification")
        else {
            panic!("verification must complete")
        };
        assert!(valid);
    }

    #[test]
    fn canonical_digest_preserves_a_chunk_failure_after_starting_the_digest() {
        let error = crate::Error::invalid_state(crate::Position::START)
            .with_context("canonical chunk sentinel");
        let step = start(|exchange| async move {
            exchange
                .canonical_digest(
                    "urn:custom:digest".into(),
                    7,
                    iter::once(Err(CanonicalizerError::from(error))),
                    None,
                )
                .await
        })
        .expect("start request");
        let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = step else {
            panic!("expected digest start request")
        };
        let Err(error) = request.provide(()) else {
            panic!("a failed chunk must fail the resumed operation")
        };
        assert_eq!(error.context(), Some("canonical chunk sentinel"));
    }

    #[test]
    fn operations_that_suspend_without_a_request_fail() {
        let Err(error) = start(|_exchange| future::pending::<Result<()>>()) else {
            unreachable!("a pending operation cannot complete")
        };
        assert_eq!(
            error.context(),
            Some("signature operation suspended without a request")
        );
    }
}
