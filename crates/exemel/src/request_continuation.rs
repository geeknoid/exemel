use alloc::string::String;
use core::marker::PhantomData;

use crate::Error;

type RequestMarker<'a, Step, E> = (&'a mut (), fn() -> (Step, E));

pub(crate) struct RequestContinuation<'a, Step, E, C> {
    location: String,
    continuation: C,
    marker: PhantomData<RequestMarker<'a, Step, E>>,
}

impl<'a, Step, E, C> RequestContinuation<'a, Step, E, C> {
    pub(crate) fn new(location: String, continuation: C) -> Self {
        Self {
            location,
            continuation,
            marker: PhantomData,
        }
    }

    pub(crate) fn location(&self) -> &str {
        &self.location
    }

    pub(crate) fn answer<A>(self, answer: Result<Option<A>, Error>) -> Result<Step, E>
    where
        C: FnOnce(Result<Option<A>, Error>) -> Result<Step, E> + 'a,
    {
        (self.continuation)(answer)
    }
}
