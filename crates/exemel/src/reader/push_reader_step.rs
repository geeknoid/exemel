//! Progress from caller-buffer XML parsing.

use super::ResourceRequest;

#[cfg(doc)]
use super::PushReader;
use crate::{Error, XmlEvent};

/// The outcome of asking the parser to make progress.
///
/// Reports parsed events with namespace resolution, entity expansion, and default attributes.
/// The internal `RawStep` type reports raw tokens instead.
#[derive(Debug)]
pub(crate) enum PushReaderStep<'a, 'r> {
    /// The parser produced an event and advanced past it.
    Event(XmlEvent<'a>),
    /// Clean end of the document.
    Eof,
    /// The available input ends inside an XML construct.
    /// Returned only when `complete` is `false`.
    /// The parser is unchanged, so you can retry the same call after supplying more input.
    NeedMore,
    /// The document is not well-formed, or a limit was exceeded. The parser is finished.
    Error(Error),
    /// The parser needs an external resource that the reader does not have.
    /// Parsing stops until your application supplies the resource.
    ///
    /// Only readers built with [`with_resource_requests`](PushReader::with_resource_requests) return this step.
    /// Consume the request with its answer, then retry the same `next_event` call.
    /// You can fetch asynchronously because the reader waits without performing I/O.
    /// As with [`PushReaderStep::NeedMore`], the parser restores its state before returning, so retrying is safe.
    NeedResource(ResourceRequest<'r>),
}
