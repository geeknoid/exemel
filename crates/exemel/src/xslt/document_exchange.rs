use alloc::string::{String, ToString};
use alloc::sync::Arc;
use core::future::poll_fn;
use core::task::Poll;

use crate::xslt::TransformationItem;
use crate::xslt::stylesheet_document::OwnedNavigator;
use crate::{Error, LockCell, Position, Result};

#[derive(Default)]
pub(super) struct DocumentExchange {
    pub cancelled: bool,
    pub location: Option<String>,
    pub base_uri: Option<String>,
    pub source_uri: Option<String>,
    pub answer: Option<Result<Option<OwnedNavigator>>>,
    pub output: Option<TransformationItem>,
    #[cfg(test)]
    pub buffered_bytes: usize,
    #[cfg(test)]
    pub deferred_key_error: Option<Error>,
}

pub(super) type SharedExchange = Arc<LockCell<DocumentExchange>>;

impl DocumentExchange {
    #[cfg(test)]
    pub(super) fn record_buffered_bytes(&mut self, bytes: usize) {
        self.buffered_bytes = bytes;
    }

    fn request(&mut self, location: &str) -> Result<()> {
        if self.location.is_some() || self.answer.is_some() {
            return Err(Error::well_formedness(Position::START)
                .with_context("an XSLT document request is already pending"));
        }
        crate::uri::check_request_location(location, self.base_uri.as_deref())?;
        self.location = Some(location.to_string());
        Ok(())
    }
}

pub(super) async fn request_document(
    exchange: &SharedExchange,
    location: &str,
) -> Result<Option<OwnedNavigator>> {
    exchange.borrow_mut().request(location)?;
    poll_fn(|_| {
        exchange
            .borrow_mut()
            .answer
            .take()
            .map_or(Poll::Pending, Poll::Ready)
    })
    .await
}

pub(super) async fn deliver_output(exchange: &SharedExchange, output: TransformationItem) {
    exchange.borrow_mut().output = Some(output);
    poll_fn(|_| {
        if exchange.borrow_mut().output.is_none() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use super::{SharedExchange, request_document};
    use crate::dom::Document;
    use crate::xslt::stylesheet_document::OwnedNavigator;
    use alloc::boxed::Box;
    use alloc::string::ToString;
    use alloc::sync::Arc;
    use core::task::{Context, Poll, Waker};

    #[test]
    fn overlapping_document_requests_preserve_the_pending_request_and_answer() {
        let exchange = SharedExchange::default();
        let document: OwnedNavigator = Arc::new(Document::new().unwrap());
        let mut first = Box::pin(request_document(&exchange, "first.xml"));
        let mut context = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut context).is_pending());
        for answered in [false, true] {
            if answered {
                assert_eq!(
                    exchange.borrow_mut().location.take().as_deref(),
                    Some("first.xml")
                );
                exchange.borrow_mut().answer = Some(Ok(Some(Arc::clone(&document))));
            }
            let mut overlapping = Box::pin(request_document(&exchange, "second.xml"));
            let Poll::Ready(Err(error)) = overlapping.as_mut().poll(&mut context) else {
                panic!("an overlapping request must fail before replacing pending state")
            };
            assert!(
                error
                    .to_string()
                    .contains("an XSLT document request is already pending")
            );
            if !answered {
                assert_eq!(exchange.borrow_mut().location.as_deref(), Some("first.xml"));
            }
        }
        let Poll::Ready(Ok(Some(answer))) = first.as_mut().poll(&mut context) else {
            panic!("the original request must retain its answer")
        };
        assert!(Arc::ptr_eq(&answer, &document));
        let state = exchange.borrow_mut();
        assert!(state.location.is_none());
        assert!(state.answer.is_none());
    }
}
