//! Local, caller-driven crypto suspension; no runtime or task spawning.

use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};
use core::{
    future::poll_fn,
    pin::{Pin, pin},
    task::{Context, Poll, Waker},
};

use crate::dsig::model::err;
use crate::dsig::{
    CryptoRequest, DigestFinishRequest, DigestStartRequest, DigestUpdateRequest, SignatureStep,
};
use crate::{LockCell, Result};

#[derive(Debug)]
enum Request {
    Start(String, usize),
    Update(usize, Vec<u8>),
    Finish(usize),
}

#[derive(Debug, Default)]
struct Exchange {
    request: Option<Request>,
    answer: Option<Vec<u8>>,
    failure: Option<crate::Error>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Crypto(Arc<LockCell<Exchange>>);

impl Crypto {
    pub(super) fn failure(&self) -> Option<crate::Error> {
        self.0.borrow_mut().failure.clone()
    }

    async fn request(&self, request: Request) -> Vec<u8> {
        self.0.borrow_mut().request = Some(request);
        poll_fn(|_| {
            self.0
                .borrow_mut()
                .answer
                .take()
                .map_or(Poll::Pending, Poll::Ready)
        })
        .await
    }

    pub(super) async fn start(&self, algorithm: String, id: usize) {
        self.request(Request::Start(algorithm, id)).await;
    }

    pub(super) async fn update(&self, id: usize, bytes: Vec<u8>) {
        self.request(Request::Update(id, bytes)).await;
    }

    pub(super) async fn finish(&self, id: usize) -> Vec<u8> {
        self.request(Request::Finish(id)).await
    }

    pub(super) fn run<'a, T: 'a>(
        self,
        future: impl Future<Output = Result<T>> + Send + 'a,
    ) -> Result<SignatureStep<'a, T>> {
        Driver {
            future: Box::pin(future),
            crypto: self,
        }
        .resume(None)
    }
}

/// Complete a future that the caller proved makes no crypto request, without boxing it.
pub(super) fn settle<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    match pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(result) => result,
        Poll::Pending => {
            #[expect(
                clippy::panic,
                reason = "the conservative settle check guarantees no crypto request"
            )]
            {
                panic!("a settled signature event requested crypto")
            }
        }
    }
}

struct Driver<'a, T> {
    future: Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>,
    crypto: Crypto,
}

impl<'a, T: 'a> Driver<'a, T> {
    fn resume(mut self, answer: Option<Vec<u8>>) -> Result<SignatureStep<'a, T>> {
        self.crypto.0.borrow_mut().answer = answer;
        match self
            .future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(result) => result.map(SignatureStep::Complete),
            Poll::Pending => {
                let request = self.crypto.0.borrow_mut().request.take();
                let failed = self.crypto.clone();
                let request = match request {
                    Some(Request::Start(algorithm, id)) => {
                        CryptoRequest::DigestStart(DigestStartRequest::new(
                            algorithm,
                            id,
                            Box::new(move |()| self.resume(Some(Vec::new()))),
                        ))
                    }
                    Some(Request::Update(id, data)) => {
                        CryptoRequest::DigestUpdate(DigestUpdateRequest::new(
                            id,
                            data,
                            Box::new(move |()| self.resume(Some(Vec::new()))),
                        ))
                    }
                    Some(Request::Finish(id)) => {
                        CryptoRequest::DigestFinish(DigestFinishRequest::new(
                            id,
                            Box::new(move |value| self.resume(Some(value))),
                        ))
                    }
                    None => {
                        return Err(err(
                            "event signature operation suspended without a crypto request",
                        ));
                    }
                };
                Ok(SignatureStep::Crypto(request.on_failure(move |error| {
                    failed.0.borrow_mut().failure = Some(error.clone());
                })))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Crypto, settle};
    use core::future;

    #[test]
    fn operations_that_suspend_without_a_request_fail() {
        let Err(error) = Crypto::default().run(future::pending::<crate::Result<()>>()) else {
            unreachable!("a pending operation cannot complete")
        };
        assert_eq!(
            error.context(),
            Some("event signature operation suspended without a crypto request")
        );
    }

    #[test]
    #[should_panic(expected = "a settled signature event requested crypto")]
    fn settling_an_event_that_suspends_panics() {
        drop(settle(future::pending::<crate::Result<()>>()));
    }
}
