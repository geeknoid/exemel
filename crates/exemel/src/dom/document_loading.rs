use super::dtd_metadata::DtdMetadata;
use super::tree_builder::TreeBuilder;
#[cfg(feature = "readwrite-dom")]
use super::{Document, DocumentSink};
use super::{DocumentLoadOptions, LoadHandler, loading};
use crate::reader::PushReader;
use crate::reader::decode_buffer::DecodeBuffer;
use crate::reader::encoding::borrow_complete_utf8;
use crate::stream::ReaderOptions;
use crate::stream::adapters::EventReader;
use crate::{Error, Result};

fn parse_encoded_bytes<B: TreeBuilder>(input: &[u8]) -> Result<B::Document>
where
    B::Error: Into<Error>,
{
    let options = ReaderOptions::default();
    let mut reader = PushReader::with_options(&options).with_source_size_checked_externally();
    let mut decoder = DecodeBuffer::new(options.max_document_size())
        .with_max_declaration_len(options.declaration_limit());
    let mut builder = B::new()?;

    let mut drive = |decoder: &mut DecodeBuffer, complete: bool| -> Result<()> {
        while let Some(event) = reader.next_event_without_resources(decoder.text(), complete)? {
            builder
                .push_event(&event, reader.interner())
                .map_err(Into::into)?;
        }
        let consumed = reader.consumed();
        reader.release_consumed(decoder.text(), consumed);
        decoder.drain_consumed(consumed, reader.line_base());
        Ok(())
    };

    for part in input.chunks(8192) {
        decoder.push_bytes(part)?;
        drive(&mut decoder, false)?;
    }
    decoder.finish()?;
    drive(&mut decoder, true)?;
    builder.absorb_metadata(DtdMetadata::from_parser(&reader))?;
    Ok(builder.finish_tree(reader.emits_writer_safe_events()))
}

macro_rules! constructors {
    ($document:ty, $builder:ty) => {
        impl $document {
            /// Parses decoded XML text into an owned document.
            ///
            /// The input can be a string, a borrowed string, or another `AsRef<str>` value.
            /// An encoding declaration does not reinterpret the decoded text.
            /// This method uses default parsing limits and loads no external resources.
            ///
            /// Use [`Self::parse_bytes`] instead when your input is still raw encoded bytes
            /// (for example UTF-16 or ISO-8859-1 from a file or network buffer).
            ///
            /// # Examples
            ///
            /// ```
            /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
            /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
            /// # #[cfg(feature = "readwrite-dom")]
            /// use exemel::dom::Document;
            /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
            /// # use exemel::dom::ReadOnlyDocument as Document;
            ///
            /// // Decoded Rust text is parsed as Unicode even with a different encoding declaration.
            /// let from_text = Document::parse_str(
            ///     r#"<?xml version="1.0" encoding="ISO-8859-1"?><note>café</note>"#,
            /// )?;
            /// // Raw non-UTF-8 bytes must go through `parse_bytes` so the encoding is decoded.
            /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note>caf\xe9</note>";
            /// let from_bytes = Document::parse_bytes(latin1)?;
            /// assert_eq!(from_text.root().as_node().string_value(), "café");
            /// assert_eq!(from_bytes.root().as_node().string_value(), "café");
            /// # Ok(())
            /// # }
            /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
            /// # fn main() {}
            /// ```
            ///
            /// # Errors
            ///
            /// Returns a parsing, resource-limit, or document-capacity error.
            pub fn parse_str(input: impl AsRef<str>) -> Result<Self> {
                Self::parse_str_internal(input.as_ref())
            }

            /// Parses encoded XML bytes into an owned document.
            ///
            /// Encoding detection matches [`crate::stream::ByteReader`]. It uses byte-order
            /// marks and XML declarations, and defaults to UTF-8 without an encoding indication.
            /// Malformed encoding is an error, not replacement text.
            /// This method uses default parsing limits and loads no external resources.
            ///
            /// Use [`Self::parse_str`] instead when the input is already decoded Rust text.
            ///
            /// # Examples
            ///
            /// ```
            /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
            /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
            /// # #[cfg(feature = "readwrite-dom")]
            /// use exemel::dom::Document;
            /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
            /// # use exemel::dom::ReadOnlyDocument as Document;
            ///
            /// // Non-UTF-8 bytes are decoded according to the BOM or XML declaration.
            /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><note>caf\xe9</note>";
            /// let from_bytes = Document::parse_bytes(latin1)?;
            /// // Already-decoded text skips byte decoding via `parse_str`.
            /// let from_text = Document::parse_str("<note>café</note>")?;
            /// assert_eq!(from_bytes.root().as_node().string_value(), "café");
            /// assert_eq!(from_text.root().as_node().string_value(), "café");
            /// # Ok(())
            /// # }
            /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
            /// # fn main() {}
            /// ```
            ///
            /// # Errors
            ///
            /// Returns an encoding, parsing, resource-limit, or document-capacity error.
            pub fn parse_bytes(input: impl AsRef<[u8]>) -> Result<Self> {
                let input = input.as_ref();
                if let Some(text) =
                    borrow_complete_utf8(input, ReaderOptions::default().declaration_limit())
                {
                    return Self::parse_str(text);
                }
                parse_encoded_bytes::<$builder>(input)
            }

            /// Builds a whole document from the events of an event reader.
            ///
            /// The reader controls the parsing, for example the limits and the decoding. The
            /// events must start with `StartDocument` and end with `EndDocument`. The document
            /// keeps all information and does not load inclusions. To change that, use
            /// `parse_with_options`.
            ///
            /// This function loads no external resource. Examples are the external DTD subset
            /// (the part of the DTD in another file) and an external entity. The function
            /// answers each request for a resource as unavailable, so it reads the same events
            /// as `StringEventReader::next_event`. Thus a `<!DOCTYPE>` with a system identifier,
            /// such as the XHTML 1.0 `<!DOCTYPE>`, is not an error. The document does not get
            /// the declarations of the external subset. A reference to an external entity adds
            /// no content. With `DtdPolicy::Validate`, the reader fails on an element that only
            /// the external subset declares. To load the resources, call
            /// `parse_with_options` with a handler.
            ///
            /// The document owns its storage, so it does not borrow the reader or the input.
            /// It keeps this information from the reader:
            ///
            /// - The DTD information, for example the ID declarations and unparsed entities.
            /// - The source URI of the reader.
            /// - The base URIs that the reader gives for the events of external entities. The
            ///   document does not add `xml:base` attributes for them.
            ///
            /// If the reader does not expand an entity reference, the document stores the
            /// reference as the literal text `&name;`. A recovering reader can give events with
            /// no document element or with more than one document element. The document then
            /// has the same shape.
            ///
            /// # Examples
            ///
            /// ```
            /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
            /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
            /// # #[cfg(feature = "readwrite-dom")]
            /// use exemel::dom::Document;
            /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
            /// # use exemel::dom::ReadOnlyDocument as Document;
            /// use exemel::stream::adapters::StringEventReader;
            ///
            /// let doc = Document::parse(StringEventReader::from_str("<note>Hi</note>"))?;
            /// assert_eq!(doc.root().as_node().string_value(), "Hi");
            /// # Ok(())
            /// # }
            /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
            /// # fn main() {}
            /// ```
            ///
            /// # Errors
            ///
            /// Returns an error in these cases:
            ///
            /// - The reader fails, for example because the input is not well-formed.
            /// - The events do not make a complete document.
            /// - The document grows past the capacity of its store.
            pub fn parse<'input>(reader: impl EventReader<'input>) -> Result<Self> {
                Self::parse_with_options(reader, &DocumentLoadOptions::default(), None)
            }

            /// Builds a whole document from an event reader, with options and a request handler.
            ///
            /// This function works like `parse`, with three additions:
            ///
            /// - The [`DocumentLoadOptions`] can set a filter, turn on inclusion loading, and
            ///   give a fallback source URI.
            /// - The handler answers each request for an external resource or an inclusion.
            ///   See [`LoadHandler`] and [`LoadRequest`](crate::dom::LoadRequest).
            /// - The function loads all inclusions before it applies the filter.
            ///
            /// The reader controls the parsing. The reader options inside `options` do not
            /// change the reader. If the reader has its own source URI, that URI wins over the
            /// fallback URI in `options`. The document keeps the URI that the loader uses.
            /// `xml:base` attributes do not change it. The handler must answer each request
            /// before it returns. The document does not keep the handler.
            ///
            /// If `on_resource` is `None`, the loader answers each request as unavailable, as
            /// `parse` does. An inclusion then uses its `xi:fallback` child. If the inclusion
            /// has no fallback, loading fails with an `XInclude` error.
            ///
            /// # Examples
            ///
            /// ```
            /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
            /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
            /// # #[cfg(feature = "readwrite-dom")]
            /// use exemel::dom::Document;
            /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
            /// # use exemel::dom::ReadOnlyDocument as Document;
            /// use exemel::dom::{DocumentFilter, DocumentLoadOptions, DocumentOptions};
            /// use exemel::stream::adapters::StringEventReader;
            ///
            /// let options = DocumentLoadOptions::new()
            ///     .with_document_options(DocumentOptions::new().with_filter(DocumentFilter::XSD))
            ///     .with_base_uri("https://example.test/notes.xml");
            /// let reader = StringEventReader::from_str("<note><!-- draft -->Hi</note>");
            /// let doc = Document::parse_with_options(reader, &options, None)?;
            /// assert_eq!(doc.to_xml_string()?, "<note>Hi</note>");
            /// assert_eq!(doc.base_uri(), Some("https://example.test/notes.xml"));
            /// # Ok(())
            /// # }
            /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
            /// # fn main() {}
            /// ```
            ///
            /// # Errors
            ///
            /// Returns an error in these cases:
            ///
            /// - The reader fails, or the events do not make a complete document.
            /// - The document grows past the capacity of its store.
            /// - The resource of an inclusion is unavailable, and the inclusion has no
            ///   `xi:fallback` child.
            /// - The handler drops a request without an answer.
            /// - The handler returns an error. This function returns that error unchanged.
            ///
            /// An `unavailable` answer is not an error. It lets the loader use the fallback that
            /// the standard defines for that resource.
            pub fn parse_with_options<'input>(
                reader: impl EventReader<'input>,
                options: &DocumentLoadOptions,
                on_resource: Option<&mut LoadHandler<'_>>,
            ) -> Result<Self> {
                loading::parse::<$builder>(reader, options, on_resource)
            }
        }
    };
}

#[cfg(feature = "readwrite-dom")]
constructors!(Document, DocumentSink);
#[cfg(feature = "readonly-dom")]
constructors!(super::ReadOnlyDocument, super::ro_store::RoBuilder);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::{Declaration, Position, XmlEvent};
    use alloc::string::String;
    use alloc::vec::Vec;

    struct ProbeBuilder<const MODE: u8, const FAIL_AT_START: usize = 0> {
        starts: usize,
    }

    impl<const MODE: u8, const FAIL_AT_START: usize> Sink for ProbeBuilder<MODE, FAIL_AT_START> {
        type Error = Error;
        fn start_document(&mut self, _: Option<&Declaration>) -> Result<()> {
            Ok(())
        }
        fn doctype(&mut self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<()> {
            Ok(())
        }
        fn start_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: &[SinkAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> Result<()> {
            Ok(())
        }
        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<()> {
            Ok(())
        }
        fn text(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn cdata(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn comment(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn processing_instruction(&mut self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn end_document(&mut self) -> Result<()> {
            Ok(())
        }
    }

    impl<const MODE: u8, const FAIL_AT_START: usize> TreeBuilder for ProbeBuilder<MODE, FAIL_AT_START> {
        type Document = usize;

        fn new() -> Result<Self> {
            if MODE == 1 {
                return Err(Error::capacity_exceeded(Position::START).with_context("new failed"));
            }
            Ok(Self { starts: 0 })
        }

        fn push_event(&mut self, event: &XmlEvent<'_>, names: &crate::Interner) -> Result<()> {
            if matches!(event, XmlEvent::StartElement { .. }) {
                self.starts += 1;
                if MODE == 2 && (FAIL_AT_START == 0 || self.starts == FAIL_AT_START) {
                    return Err(
                        Error::capacity_exceeded(Position::START).with_context("push failed")
                    );
                }
            }
            crate::sink::forward_event(event, names, self)
        }

        fn absorb_metadata(&mut self, _: DtdMetadata<'_>) -> Result<()> {
            if MODE == 3 {
                return Err(Error::capacity_exceeded(Position::START).with_context("absorb failed"));
            }
            Ok(())
        }

        fn set_base_uri(&mut self, _: Option<String>) {}

        fn finish_tree(self, _: bool) -> usize {
            self.starts
        }
    }

    #[test]
    fn parse_encoded_bytes_propagates_all_errors_and_chunks_at_8192() {
        assert_eq!(
            parse_encoded_bytes::<ProbeBuilder<1>>(b"<a/>")
                .expect_err("new err")
                .context(),
            Some("new failed")
        );
        assert_eq!(
            parse_encoded_bytes::<ProbeBuilder<2>>(b"<a/>")
                .expect_err("push err")
                .context(),
            Some("push failed")
        );
        assert_eq!(
            parse_encoded_bytes::<ProbeBuilder<3>>(b"<a/>")
                .expect_err("absorb err")
                .context(),
            Some("absorb failed")
        );
        parse_encoded_bytes::<ProbeBuilder<0>>(b"<a>").expect_err("unclosed element");

        // Exact 8192-byte chunk boundary: 4 (`<a> `) + 2047*4 (`<b/>`) = 8192 valid bytes,
        // followed by invalid UTF-8 at byte 8192. Chunk size 8192 delivers StartElement #2048
        // ("push failed") before decoding byte 8192; both 8191 and 8193 hit UTF-8 error first.
        let mut boundary = Vec::with_capacity(8193);
        boundary.extend_from_slice(b"<a> ");
        for _ in 0..2047 {
            boundary.extend_from_slice(b"<b/>");
        }
        assert_eq!(boundary.len(), 8192);
        boundary.push(0xFF);
        assert_eq!(
            parse_encoded_bytes::<ProbeBuilder<2, 2048>>(&boundary)
                .expect_err("push fails on chunk 1 before invalid byte 8192")
                .context(),
            Some("push failed")
        );

        // Input smaller than 8192 with invalid UTF-8 after `<b/>` fails decoding in chunk 1
        // (unlike chunk size 1, which would reach StartElement #2 and return "push failed").
        assert_ne!(
            parse_encoded_bytes::<ProbeBuilder<2, 2>>(b"<a><b/>\xff")
                .expect_err("utf-8 fails in single chunk")
                .context(),
            Some("push failed")
        );

        // Valid multi-chunk document spanning the 8192-byte boundary requires complete=false on
        // intermediate chunks so the unclosed root element waits for the final chunk.
        let mut two_chunks = Vec::with_capacity(8197);
        two_chunks.extend_from_slice(b"<a>");
        two_chunks.resize(8193, b' ');
        two_chunks.extend_from_slice(b"</a>");
        assert_eq!(
            parse_encoded_bytes::<ProbeBuilder<0>>(&two_chunks)
                .expect("multi-chunk document parses"),
            1
        );
    }
}
