//! Benchmark workload over the private decoded-buffer reader.

use core::hint::black_box;

use super::super::{PushReader, PushReaderStep, ReaderOptions};
use crate::{Error, Position, Result};

/// Count events and external-resource requests while supplying one external subset.
///
/// # Errors
/// Returns the first XML parsing error.
pub fn resource_event_count(input: &str, subset: &str) -> Result<usize> {
    let mut reader = PushReader::with_resource_requests(&ReaderOptions::default());
    let mut count = 0;
    loop {
        match reader.next_event(black_box(input), true) {
            PushReaderStep::Event(event) => {
                black_box(event);
                count += 1;
            }
            PushReaderStep::NeedResource(request) => {
                count += 1;
                request.provide(subset);
            }
            PushReaderStep::Eof => return Ok(count),
            PushReaderStep::Error(error) => return Err(error),
            // coverage:off -- this call passes complete=true, so Parser::next_event converts NeedMore into an error before map_step.
            PushReaderStep::NeedMore => return Err(Error::unexpected_eof(Position::START)),
            // coverage:on
        }
    }
}
