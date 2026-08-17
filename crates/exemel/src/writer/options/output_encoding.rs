//! XML writer output byte encoding.

/// The character encoding of the bytes that a writer produces.
///
/// The default is UTF-8. Use UTF-8 if you want the output as a string. For UTF-16, collect the
/// output as bytes, for example in a `Vec<u8>`. The writer encodes all the text in the selected
/// encoding.
///
/// An XML declaration event can name an encoding. If it does, the writer replaces that name with
/// `UTF-8`, `UTF-16LE`, or `UTF-16BE`, so that the declaration matches the bytes. The writer
/// keeps the version and the standalone value of the declaration.
///
/// # Examples
///
/// Write UTF-16LE with a byte-order mark:
///
/// ```
/// use exemel::stream::{OutputEncoding, WriterOptions};
/// use exemel::stream::adapters::{BytesWriter, StringEventReader};
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let options = WriterOptions::default()
///     .with_write_declaration(false)
///     .with_encoding(OutputEncoding::Utf16Le)
///     .with_write_bom(true);
/// let mut writer = BytesWriter::with_options(options, &memory);
/// let mut input = StringEventReader::from_str("<é/>");
/// while let Some(event) = input.next_event() {
///     writer.push(&event?)?;
/// }
/// let mut output = Vec::new();
/// writer.finish_bytes()?.consume_all_slices(|slice| output.extend_from_slice(slice));
/// assert_eq!(output[..4], [0xff, 0xfe, b'<', 0]);
/// # Ok::<(), exemel::Error>(())
/// ```
///
/// The writer corrects the encoding name in a declaration:
///
/// ```
/// use exemel::stream::{OutputEncoding, WriterOptions};
/// use exemel::stream::adapters::{BytesWriter, StringEventReader};
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let options = WriterOptions::default().with_encoding(OutputEncoding::Utf16Be);
/// let mut writer = BytesWriter::with_options(options, &memory);
/// let xml = r#"<?xml version="1.0" encoding="ISO-8859-1"?><a/>"#;
/// let mut input = StringEventReader::from_str(xml);
/// while let Some(event) = input.next_event() {
///     writer.push(&event?)?;
/// }
/// let mut output = Vec::new();
/// writer.finish_bytes()?.consume_all_slices(|slice| output.extend_from_slice(slice));
/// let units = output.chunks(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
/// let text = String::from_utf16_lossy(&units.collect::<Vec<_>>());
/// assert!(text.starts_with(r#"<?xml version="1.0" encoding="UTF-16BE"?>"#));
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OutputEncoding {
    /// UTF-8. This is the default.
    #[default]
    Utf8,
    /// UTF-16 with the low byte of each code unit first (little-endian).
    Utf16Le,
    /// UTF-16 with the high byte of each code unit first (big-endian).
    Utf16Be,
}
