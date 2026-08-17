/// A namespace declaration presented to a [`Sink`](crate::sink::Sink).
///
/// See the [writer sink example](https://docs.rs/exemel/latest/exemel/stream/adapters/struct.IoEventWriter.html)
/// for a prefixed namespace binding.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SinkNs<'a> {
    /// The prefix, or `None` for the default namespace.
    pub prefix: Option<&'a str>,
    /// The namespace URI. An empty string removes a namespace binding.
    pub uri: &'a str,
}
