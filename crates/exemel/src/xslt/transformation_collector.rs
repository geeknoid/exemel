use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::BytesBuf;

use super::{TransformationError, TransformationItem, TransformationResult};
use crate::{Error, Position};

pub(super) struct TransformationCollector {
    output: BytesBuf,
    messages: Vec<String>,
    output_limit: usize,
}

impl Default for TransformationCollector {
    fn default() -> Self {
        Self::with_output_limit(usize::MAX)
    }
}

impl TransformationCollector {
    fn with_output_limit(output_limit: usize) -> Self {
        Self {
            output: BytesBuf::default(),
            messages: Vec::new(),
            output_limit,
        }
    }

    pub(super) fn extend(
        &mut self,
        items: impl IntoIterator<Item = crate::Result<TransformationItem>>,
    ) -> crate::Result<()> {
        for item in items {
            match item? {
                TransformationItem::Output(output) => {
                    collected_len(self.output.len(), output.len(), self.output_limit)?;
                    self.output.put_bytes(output);
                }
                TransformationItem::Message(message) => self.messages.push(message),
                TransformationItem::Document(request) => request.fail(
                    Error::unsupported_feature(Position::START)
                        .with_context("streaming XSLT does not support document()"),
                )?,
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        result: crate::Result<()>,
    ) -> Result<TransformationResult, TransformationError> {
        match result {
            Ok(()) => Ok(TransformationResult::new(
                self.output.consume_all(),
                self.messages,
            )),
            Err(error) => Err(TransformationError::new(error, self.messages)),
        }
    }
}

/// The length of the collected output after `added` more bytes, or a capacity error if that
/// length is not addressable.
fn collected_len(current: usize, added: usize, limit: usize) -> crate::Result<usize> {
    current
        .checked_add(added)
        .filter(|&len| len <= limit)
        .ok_or_else(|| {
            Error::capacity_exceeded(Position::START)
                .with_context("collected XSLT output exceeds addressable size")
        })
}

#[cfg(test)]
mod tests {
    use super::{TransformationCollector, collected_len};
    use crate::ErrorCategory;
    use crate::xslt::TransformationItem;
    use alloc::format;

    #[test]
    #[expect(clippy::unwrap_used, reason = "test assertions")]
    fn dec12_default_collection_admission_preserves_the_last_addressable_byte() {
        let collector = TransformationCollector::default();
        assert_eq!(
            collected_len(usize::MAX - 1, 1, collector.output_limit).unwrap(),
            usize::MAX
        );
        assert_eq!(
            collected_len(usize::MAX, 1, collector.output_limit)
                .unwrap_err()
                .context(),
            Some("collected XSLT output exceeds addressable size")
        );
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test assertions")]
    fn bounded_collector_rejects_real_chunks_without_retaining_them() {
        let output =
            |text: &[u8]| TransformationItem::Output(bytesbuf::BytesView::from(text.to_vec()));
        let mut collector = TransformationCollector::with_output_limit(4);
        collector
            .extend([Ok(output(b"ab")), Ok(output(b"cd"))])
            .unwrap();
        let error = collector.extend([Ok(output(b"e"))]).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        let result = collector.finish(Ok(())).unwrap();
        assert_eq!(result.output().to_vec(), b"abcd");
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test assertions")]
    fn collected_len_rejects_unaddressable_output() {
        assert_eq!(
            collected_len(usize::MAX - 1, 1, usize::MAX).unwrap(),
            usize::MAX
        );
        let error = collected_len(usize::MAX, 1, usize::MAX).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert!(
            format!("{error}").contains("exceeds addressable size"),
            "{error}"
        );
    }
}
