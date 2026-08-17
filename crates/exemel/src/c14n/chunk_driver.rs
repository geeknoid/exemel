//! Caller-driven canonicalization with owned output chunks.

use alloc::boxed::Box;

use core::fmt;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use super::CanonicalizerError;
use super::chunk_output::{Buffer, ChunkOutput};
use core::iter::FusedIterator;

type Outcome = Result<(), CanonicalizerError>;

/// Drives a producer that can move to another thread with its output iterator.
pub(super) type Driver<'a, B, M> = ChunkDriver<B, M, dyn Future<Output = Outcome> + Send + 'a>;

/// Drives a producer that stays on the calling thread, for output that is collected at once.
pub(super) type LocalDriver<'a, B, M> = ChunkDriver<B, M, dyn Future<Output = Outcome> + 'a>;

pub(super) struct ChunkDriver<B, M, F: ?Sized> {
    future: Option<Pin<Box<F>>>,
    exchange: ChunkOutput<B, M>,
    /// A producer failure that waits until the complete chunks before it are published.
    error: Option<CanonicalizerError>,
    /// Complete chunks remain after the last published chunk.
    sealed: bool,
}

impl<B: Buffer<M>, M: Copy, F: ?Sized> fmt::Debug for ChunkDriver<B, M, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Driver")
            .field("pending_bytes", &self.exchange.len())
            .field("finished", &self.future.is_none())
            .finish_non_exhaustive()
    }
}

impl<B: Buffer<M>, M: Copy, F: ?Sized> ChunkDriver<B, M, F> {
    pub(super) fn new(future: Pin<Box<F>>, exchange: ChunkOutput<B, M>) -> Self {
        Self {
            future: Some(future),
            exchange,
            error: None,
            sealed: false,
        }
    }
}

impl<B: Buffer<M>, M: Copy, F: Future<Output = Outcome> + ?Sized> Iterator
    for ChunkDriver<B, M, F>
{
    type Item = Result<B::Chunk, CanonicalizerError>;

    fn next(&mut self) -> Option<Self::Item> {
        // The producer resumes only after every complete chunk was published.
        if !self.sealed
            && let Some(future) = self.future.as_mut()
        {
            match future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            {
                Poll::Ready(Err(error)) => {
                    self.future = None;
                    self.error = Some(error);
                }
                Poll::Ready(Ok(())) => self.future = None,
                Poll::Pending => {}
            }
        }
        // Without complete chunks, a suspended producer flushed all of its pending bytes. A
        // failure discards them as an incomplete chunk.
        if let Some(chunk) = self
            .exchange
            .next_chunk(self.error.is_none(), &mut self.sealed)
        {
            Some(Ok(chunk))
        } else if let Some(error) = self.error.take() {
            self.exchange.discard();
            Some(Err(error))
        } else if self.future.is_none() {
            None
        } else {
            self.future = None;
            #[expect(
                clippy::panic,
                reason = "unpublished suspension violates the private producer protocol, not an input constraint"
            )]
            {
                panic!("canonicalization producer suspended without publishing output")
            }
        }
    }
}

impl<B: Buffer<M>, M: Copy, F: Future<Output = Outcome> + ?Sized> FusedIterator
    for ChunkDriver<B, M, F>
{
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::c14n::CanonicalizerErrorKind;
    use crate::c14n::serializer::Escape;
    use alloc::format;
    use alloc::string::ToString;
    use core::future;
    use core::num::NonZeroUsize;
    use core::str;
    #[cfg(feature = "std")]
    use std::panic;

    #[cfg(feature = "std")]
    #[test]
    fn driver_is_fused_after_a_producer_protocol_panic() {
        let output = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(8).unwrap(),
        );
        let mut driver = Driver::new(Box::pin(future::pending()), output);
        let before = format!("{driver:?}");
        assert!(before.contains("Driver {"));
        assert!(before.contains("pending_bytes: 0"));
        assert!(before.contains("finished: false"));
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            let _ = driver.next();
        }));
        assert!(result.is_err());
        assert!(driver.next().is_none());
        assert!(format!("{driver:?}").contains("finished: true"));
    }

    #[test]
    #[should_panic(expected = "canonicalization producer suspended without publishing output")]
    fn unpublished_suspension_is_a_driver_bug_not_an_input_error() {
        let exchange = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(4096).unwrap(),
        );
        let mut driver = Driver::new(Box::pin(future::pending()), exchange);
        let _ = driver.next();
    }

    fn operation(text: String, escape: Escape) -> DocCanonicalizer<'static> {
        let output = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(4096).unwrap(),
        );
        let producer = output.clone();
        DocCanonicalizer::new(Driver::new(
            Box::pin(async move { producer.write(&text, escape).await }),
            output,
        ))
    }

    fn output(bytes: &[u8]) -> bytesbuf::BytesView {
        bytesbuf::BytesView::copied_from_slice(bytes, crate::c14n::test_memory())
    }

    #[test]
    fn escaping_and_unicode_remain_bounded_under_caller_partial_delivery() {
        for (escape, input, expected) in [
            (Escape::None, "<\u{1f600}&", "<\u{1f600}&"),
            (Escape::Text, "<\u{1f600}&\r", "&lt;\u{1f600}&amp;&#xD;"),
            (
                Escape::Attribute,
                "\"<&\t\n\r",
                "&quot;&lt;&amp;&#x9;&#xA;&#xD;",
            ),
        ] {
            let mut driver = operation(input.repeat(10_000), escape);
            let mut actual = Vec::new();
            while let Some(mut bytes) = driver.next().transpose().unwrap() {
                assert!(!bytes.is_empty());
                assert!(bytes.len() <= 4096);
                let start = actual.len();
                while !bytes.is_empty() {
                    actual.push(bytes.first_slice()[0]);
                    bytes.advance(1);
                }
                str::from_utf8(&actual[start..]).unwrap();
            }
            assert_eq!(actual, expected.repeat(10_000).as_bytes());
            assert_eq!(driver.next().transpose().unwrap(), None);
        }
    }

    #[test]
    fn processing_error_preserves_original_cause_and_is_terminal() {
        let exchange = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(4096).unwrap(),
        );
        let producer = exchange.clone();
        let mut driver = DocCanonicalizer::new(Driver::new(
            Box::pin(async move {
                producer.literal(&"x".repeat(4096)).await?;
                Err(crate::Error::well_formedness(crate::Position::START)
                    .with_context("canonical reader sentinel")
                    .into())
            }),
            exchange,
        ));
        assert_eq!(
            driver.next().transpose().unwrap(),
            Some(output(&[b'x'; 4096]))
        );
        let error = driver.next().transpose().unwrap_err();
        assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
        assert!(
            error
                .read_error()
                .unwrap()
                .to_string()
                .contains("canonical reader sentinel")
        );
        assert!(driver.next().is_none());
        assert!(driver.next().is_none());
    }

    #[test]
    fn small_chunks_publish_in_order_and_a_failure_discards_only_the_tail() {
        let text: String = (0..100_u8).map(|i| char::from(b'a' + i % 26)).collect();
        for fail in [false, true] {
            let exchange = ChunkOutput::new(
                OwnedBuffer::new(),
                crate::c14n::test_memory(),
                NonZeroUsize::new(3).unwrap(),
            );
            let producer = exchange.clone();
            let input = text.clone();
            let mut driver = DocCanonicalizer::new(Driver::new(
                Box::pin(async move {
                    producer.literal(&input).await?;
                    if fail {
                        return Err(crate::Error::well_formedness(crate::Position::START)
                            .with_context("canonical reader sentinel")
                            .into());
                    }
                    Ok(())
                }),
                exchange,
            ));
            for chunk in text.as_bytes().as_chunks::<3>().0 {
                assert_eq!(driver.next().transpose().unwrap(), Some(output(chunk)));
            }
            if fail {
                let error = driver.next().transpose().unwrap_err();
                assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
            } else {
                assert_eq!(driver.next().transpose().unwrap(), Some(output(b"v")));
            }
            assert!(driver.next().is_none());
        }
    }

    #[test]
    fn a_long_piece_splits_on_characters_across_suspensions() {
        let text = "\u{e9}\u{1f600}a".repeat(40);
        let exchange = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(5).unwrap(),
        );
        let producer = exchange.clone();
        let input = text.clone();
        let mut driver = DocCanonicalizer::new(Driver::new(
            Box::pin(async move { producer.literal(&input).await }),
            exchange,
        ));
        let mut expected = Vec::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let mut end = rest.len().min(5);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            expected.push(&rest[..end]);
            rest = &rest[end..];
        }
        assert!(expected.len() > 64, "the piece suspends at least twice");
        for chunk in expected {
            assert_eq!(
                driver.next().transpose().unwrap(),
                Some(output(chunk.as_bytes()))
            );
        }
        assert!(driver.next().is_none());
    }

    #[test]
    fn flushes_publish_pending_bytes_after_the_complete_chunks_before_them() {
        let exchange = ChunkOutput::new(
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
            NonZeroUsize::new(3).unwrap(),
        );
        let producer = exchange.clone();
        let mut driver = DocCanonicalizer::new(Driver::new(
            Box::pin(async move {
                producer.literal("ab").await?;
                producer.flush().await;
                producer.flush().await;
                producer.literal("cdef").await?;
                producer.flush().await;
                producer.literal("g").await
            }),
            exchange,
        ));
        for chunk in [&b"ab"[..], b"cde", b"f", b"g"] {
            assert_eq!(driver.next().transpose().unwrap(), Some(output(chunk)));
        }
        assert!(driver.next().is_none());
    }

    #[test]
    fn empty_operations_do_not_publish_empty_output() {
        let mut driver = operation(String::new(), Escape::None);
        assert_eq!(driver.next().transpose().unwrap(), None);
        assert_eq!(driver.next().transpose().unwrap(), None);
    }

    #[test]
    fn iterating_preserves_each_chunk_without_repeating_or_losing_bytes() {
        let text = format!("{}{}tail", "a".repeat(4096), "b".repeat(4096));
        let mut driver = operation(text, Escape::None);
        assert_eq!(
            driver.next().transpose().unwrap(),
            Some(output(&[b'a'; 4096]))
        );
        assert_eq!(
            driver.next().transpose().unwrap(),
            Some(output(&[b'b'; 4096]))
        );
        assert_eq!(driver.next().transpose().unwrap(), Some(output(b"tail")));
        assert_eq!(driver.next().transpose().unwrap(), None);
        assert_eq!(driver.next().transpose().unwrap(), None);
    }

    use crate::c14n::DocCanonicalizer;

    use crate::c14n::chunk_output::OwnedBuffer;
    use alloc::{string::String, vec::Vec};
}
