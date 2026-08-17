//! XML writer formatting options.

use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use alloc::string::String;
use core::num::NonZeroUsize;

use super::OutputEncoding;

/// The configuration of an event writer: the format and the encoding of its output.
///
/// The defaults write a whole UTF-8 document with an XML declaration. They add no indentation
/// and no byte-order mark, and they use 65,536-byte output chunks. Each setter returns a changed
/// copy, so you can chain the calls.
///
/// | Setting | Default |
/// | --- | --- |
/// | [`fragments`](Self::fragments) | `false` |
/// | [`indent`](Self::indent) | `None` |
/// | [`write_declaration`](Self::write_declaration) | `true` |
/// | [`write_bom`](Self::write_bom) | `false` |
/// | [`encoding`](Self::encoding) | [`OutputEncoding::Utf8`] |
/// | [`omit_duplicate_namespaces`](Self::omit_duplicate_namespaces) | `false` |
/// | [`self_closing_empty_elements`](Self::self_closing_empty_elements) | `false` |
/// | [`output_chunk_size`](Self::output_chunk_size) | 65,536 |
///
/// # Examples
///
/// Indent a document that has only element children:
///
/// ```
/// use exemel::stream::WriterOptions;
/// use exemel::stream::adapters::{BytesWriter, StringEventReader};
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let options = WriterOptions::new().with_write_declaration(false).with_indent(Some("  ".into()));
/// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
/// let mut input = StringEventReader::from_str("<r><child/></r>");
/// while let Some(event) = input.next_event() {
///     writer.push(&event?)?;
/// }
/// assert_eq!(writer.finish_string()?, "<r>\n  <child></child>\n</r>");
/// # Ok::<(), exemel::Error>(())
/// ```
///
/// Read the settings back:
///
/// ```
/// use exemel::stream::WriterOptions;
///
/// let options = WriterOptions::new()
///     .with_write_declaration(false)
///     .with_indent(Some("  ".into()));
/// assert!(!options.write_declaration());
/// assert_eq!(options.indent(), Some("  "));
/// assert_eq!(options.output_chunk_size().get(), 65_536);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent serialization options"
)]
pub struct WriterOptions {
    indent: Option<String>,
    write_declaration: bool,
    write_bom: bool,
    encoding: OutputEncoding,
    omit_duplicate_namespaces: bool,
    output_chunk_size: NonZeroUsize,
    fragments: bool,
    self_closing_empty_elements: bool,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            indent: None,
            write_declaration: true,
            write_bom: false,
            encoding: OutputEncoding::Utf8,
            omit_duplicate_namespaces: false,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
            fragments: false,
            self_closing_empty_elements: false,
        }
    }
}

impl WriterOptions {
    /// Returns `true` if a writer accepts balanced fragments instead of a whole document.
    ///
    /// The default is `false`.
    #[must_use]
    pub const fn fragments(&self) -> bool {
        self.fragments
    }

    /// Returns a copy that accepts balanced fragments if `fragments` is `true`.
    ///
    /// A balanced fragment is element content with matched tags. It can be empty, hold only
    /// text, or have more than one top-level element. The rules for fragments are:
    ///
    /// - The events must not include `StartDocument`, `EndDocument`, or `Doctype`.
    /// - Each start tag needs an end tag event, even if the start tag is marked empty.
    /// - The writer writes no XML declaration.
    /// - The encoding and byte-order mark settings still apply. The first event writes the mark.
    /// - An empty fragment produces no bytes.
    ///
    /// The default, `false`, requires a whole document with the `StartDocument` and
    /// `EndDocument` events.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// writer.push(&XmlEvent::text("Total: "))?;
    /// writer.push(&XmlEvent::start_element(XmlName::new("b")))?;
    /// writer.push(&XmlEvent::text("12"))?;
    /// writer.push(&XmlEvent::end_element(XmlName::new("b")))?;
    /// assert_eq!(writer.finish_string()?, "Total: <b>12</b>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub const fn with_fragments(mut self, fragments: bool) -> Self {
        self.fragments = fragments;
        self
    }

    /// Returns the size of a full output chunk in bytes. The default is 65,536.
    ///
    /// Event writers keep a partial chunk until a flush or the finish.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Returns a copy with the size of a full output chunk set to `size` bytes.
    ///
    /// A push yields only full chunks. A flush or the finish can yield a shorter chunk. A chunk
    /// can split a multi-byte character. This setting controls the chunks of event writers and
    /// document writers. It does not control the buffers of other utility writers.
    ///
    /// # Examples
    ///
    /// ```
    /// use core::num::NonZeroUsize;
    /// use exemel::stream::WriterOptions;
    ///
    /// let size = NonZeroUsize::new(4096).ok_or("the size is zero")?;
    /// let options = WriterOptions::new().with_output_chunk_size(size);
    /// assert_eq!(options.output_chunk_size().get(), 4096);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }
    /// Creates the default configuration. This is the same as [`WriterOptions::default`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    ///
    /// assert_eq!(WriterOptions::new(), WriterOptions::default());
    /// assert!(WriterOptions::new().write_declaration());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the indentation string for one nesting level, or `None` for no indentation.
    ///
    /// The default is `None`.
    #[must_use]
    pub fn indent(&self) -> Option<&str> {
        self.indent.as_deref()
    }

    /// Returns a copy with the indentation string for one nesting level set to `indent`.
    ///
    /// With `Some`, the writer starts each nested start tag on a new line. The line starts with
    /// the string once for each level. The writer also starts each element, comment, processing
    /// instruction, and document type declaration at the top level on a new line. The top level
    /// is outside all elements. The first output, for example the XML declaration, gets no line
    /// break before it. With `None`, the writer adds no whitespace.
    ///
    /// Indentation adds text that holds only whitespace between elements. This text changes the
    /// content of the output. The writer handles events in order and cannot look ahead. So it
    /// can add a line break before it sees that an element also has text. After an element gets
    /// text of its own, the writer adds no more whitespace to that element. In the same way,
    /// after text at the top level of a fragment, the writer adds no more whitespace at the top
    /// level.
    ///
    /// Use indentation only for output that people read. Keep it `None` when whitespace
    /// matters, for example for canonical XML, signatures, or an exact copy of the input.
    ///
    /// # Examples
    ///
    /// The second example shows mixed content:
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// for (input, expected) in [
    ///     ("<a><b><c/></b></a>", "<a>\n  <b>\n    <c></c>\n  </b>\n</a>"),
    ///     ("<p><b>Note:</b> read this.</p>", "<p>\n  <b>Note:</b> read this.</p>"),
    /// ] {
    ///     let options = WriterOptions::new().with_write_declaration(false);
    ///     let options = options.with_indent(Some("  ".into()));
    ///     let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    ///     let mut reader = StringEventReader::from_str(input);
    ///     while let Some(event) = reader.next_event() {
    ///         writer.push(&event?)?;
    ///     }
    ///     assert_eq!(writer.finish_string()?, expected);
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn with_indent(mut self, indent: Option<String>) -> Self {
        self.indent = indent;
        self
    }

    /// Returns `true` if a document writer writes an XML declaration. The default is `true`.
    #[must_use]
    pub const fn write_declaration(&self) -> bool {
        self.write_declaration
    }

    /// Returns a copy that writes an XML declaration if `write_declaration` is `true`.
    ///
    /// When the setting is `true`, the writer writes a declaration at the start of each
    /// document, even if the `StartDocument` event has none. The writer takes the version and
    /// the standalone value from the event. It writes an encoding name only if the event has
    /// one, and then it uses the name of the output encoding. The writer never writes a
    /// declaration for a fragment.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// for (write, expected) in [(true, r#"<?xml version="1.0"?><a></a>"#), (false, "<a></a>")] {
    ///     let options = WriterOptions::new().with_write_declaration(write);
    ///     let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    ///     let mut reader = StringEventReader::from_str("<a/>");
    ///     while let Some(event) = reader.next_event() {
    ///         writer.push(&event?)?;
    ///     }
    ///     assert_eq!(writer.finish_string()?, expected);
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub const fn with_write_declaration(mut self, write_declaration: bool) -> Self {
        self.write_declaration = write_declaration;
        self
    }

    /// Returns `true` if the writer starts the output with a byte-order mark.
    ///
    /// The default is `false`.
    #[must_use]
    pub const fn write_bom(&self) -> bool {
        self.write_bom
    }

    /// Returns a copy that starts the output with a byte-order mark if `write_bom` is `true`.
    ///
    /// A byte-order mark (BOM) is the character U+FEFF at the start of a file. It marks the
    /// encoding of the file. The writer encodes the mark in the output encoding. For a fragment,
    /// the first event writes the mark, so an empty fragment has no mark.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let options = WriterOptions::new().with_write_declaration(false).with_write_bom(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// let mut reader = StringEventReader::from_str("<a/>");
    /// while let Some(event) = reader.next_event() {
    ///     writer.push(&event?)?;
    /// }
    /// assert_eq!(writer.finish_string()?, "\u{FEFF}<a></a>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub const fn with_write_bom(mut self, write_bom: bool) -> Self {
        self.write_bom = write_bom;
        self
    }

    /// Returns the output encoding. The default is [`OutputEncoding::Utf8`].
    #[must_use]
    pub const fn encoding(&self) -> OutputEncoding {
        self.encoding
    }

    /// Returns a copy with the output encoding set to `encoding`.
    ///
    /// See [`OutputEncoding`] for an example. To get the output as a string, keep UTF-8.
    #[must_use]
    pub const fn with_encoding(mut self, encoding: OutputEncoding) -> Self {
        self.encoding = encoding;
        self
    }

    /// Returns `true` if the writer leaves out namespace declarations that repeat a binding.
    ///
    /// The default is `false`.
    #[must_use]
    pub const fn omit_duplicate_namespaces(&self) -> bool {
        self.omit_duplicate_namespaces
    }

    /// Returns a copy that leaves out repeated namespace declarations if the flag is `true`.
    ///
    /// A declaration repeats a binding if the same prefix is already bound to the same URI in
    /// scope. The output then has the same meaning with fewer declarations.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let options = WriterOptions::new()
    ///     .with_write_declaration(false)
    ///     .with_omit_duplicate_namespaces(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// let xml = r#"<b:shelf xmlns:b="urn:books"><b:book xmlns:b="urn:books"/></b:shelf>"#;
    /// let mut reader = StringEventReader::from_str(xml);
    /// while let Some(event) = reader.next_event() {
    ///     writer.push(&event?)?;
    /// }
    /// let expected = r#"<b:shelf xmlns:b="urn:books"><b:book></b:book></b:shelf>"#;
    /// assert_eq!(writer.finish_string()?, expected);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub const fn with_omit_duplicate_namespaces(mut self, omit_duplicate_namespaces: bool) -> Self {
        self.omit_duplicate_namespaces = omit_duplicate_namespaces;
        self
    }

    /// Returns `true` if the writer writes an element with no content as one empty-element tag.
    ///
    /// The default is `false`.
    #[must_use]
    pub const fn self_closing_empty_elements(&self) -> bool {
        self.self_closing_empty_elements
    }

    /// Returns a copy that writes each element with no content as `<a/>` if the flag is `true`.
    ///
    /// An empty-element tag is the short form `<a/>` of an element. With `true`, the writer
    /// uses this form for each element with no content. An element has no content when its end
    /// tag comes directly after its start tag. Text, even empty text, is content. The `empty`
    /// flag of a start tag event has no effect.
    ///
    /// With `false`, the writer writes a start tag and an end tag, for example `<a></a>`.
    /// Canonical XML requires this form, so the default is `false`.
    ///
    /// With `true`, the writer keeps the closing `>` of each start tag until the next event.
    /// A flush writes the `>`, so the flushed bytes always end with a complete start tag.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// for (self_closing, expected) in [
    ///     (true, "<p>a<br/>b<i/></p>"),
    ///     (false, "<p>a<br></br>b<i></i></p>"),
    /// ] {
    ///     let options = WriterOptions::new()
    ///         .with_write_declaration(false)
    ///         .with_self_closing_empty_elements(self_closing);
    ///     let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    ///     let mut reader = StringEventReader::from_str("<p>a<br/>b<i></i></p>");
    ///     while let Some(event) = reader.next_event() {
    ///         writer.push(&event?)?;
    ///     }
    ///     assert_eq!(writer.finish_string()?, expected);
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub const fn with_self_closing_empty_elements(mut self, self_closing: bool) -> Self {
        self.self_closing_empty_elements = self_closing;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::WriterOptions;

    #[test]
    fn duplicate_namespace_omission_is_disabled_by_default() {
        assert!(!WriterOptions::default().omit_duplicate_namespaces());
    }
}
