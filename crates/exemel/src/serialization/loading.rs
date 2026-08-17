//! Shared byte-chunk decoding with caller-selected resource handling.

use super::{Decoder, ElementState, Error};
use crate::stream::{ByteReader, ReaderItem, ReaderItems, ResourceRequest};

pub(super) fn decode_byte_chunks<T, S, I, B, F>(
    mut reader: ByteReader,
    chunks: I,
    mut decoder: Decoder<T, S>,
    mut resource: F,
) -> Result<T, Error>
where
    S: ElementState<T>,
    I: IntoIterator<Item = B>,
    B: AsRef<[u8]>,
    F: FnMut(ResourceRequest<'_>) -> crate::Result<()>,
{
    reader.options().check_normalized()?;
    for chunk in chunks {
        let mut operation = reader.push(chunk)?;
        if !decode_items(&mut operation, &mut decoder, &mut resource) {
            return decoder.finish();
        }
    }
    let mut operation = reader.finish()?;
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "decode_items still executes with all side effects; its final bool result is discarded before decoder.finish returns the stored outcome.")]
    decode_items(&mut operation, &mut decoder, &mut resource);
    decoder.finish()
}

fn decode_items<T, S: ElementState<T>, B: AsRef<[u8]>>(
    operation: &mut ReaderItems<'_, B>,
    decoder: &mut Decoder<T, S>,
    resource: &mut impl FnMut(ResourceRequest<'_>) -> crate::Result<()>,
) -> bool {
    while let Some(item) = operation.next_item() {
        match item {
            Ok(ReaderItem::Event(event)) => {
                if decoder.push(&event).is_err() {
                    return false;
                }
            }
            Ok(ReaderItem::Resource(request)) => {
                if let Err(error) = resource(request) {
                    decoder.fail(error);
                    return false;
                }
            }
            Err(error) => {
                decoder.fail(error);
                return false;
            }
        }
    }
    true
}
