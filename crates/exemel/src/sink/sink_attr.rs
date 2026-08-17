/// An attribute presented to a [`Sink`](crate::sink::Sink).
///
/// See the [writer sink example](https://docs.rs/exemel/latest/exemel/stream/adapters/struct.IoEventWriter.html)
/// for escaping an attribute value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SinkAttr<'a> {
    /// The optional prefix.
    pub prefix: Option<&'a str>,
    /// The local name.
    pub local: &'a str,
    /// The value after normalization and entity expansion.
    pub value: &'a str,
}
