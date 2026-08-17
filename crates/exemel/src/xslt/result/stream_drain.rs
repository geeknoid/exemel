use super::ResultWriter;
use crate::Result;

/// Delivers the buffered output of a streaming writer before the writer continues.
///
/// The trait declares its future `Send` for every borrow. An async closure cannot promise that.
pub(crate) trait StreamDrain: Sync {
    fn drain(&self, writer: &mut ResultWriter<'_>) -> impl Future<Output = Result<()>> + Send;
}
