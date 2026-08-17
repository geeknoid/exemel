use crate::dom::NodeSource;
use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;

use crate::NodeKind;
use crate::sink::forward_event;
use crate::stream::WriterOptions;
use crate::writer::PushWriter;

use super::{Events, Navigator, NodeRef, WriterChunks, serialization, writer_chunks};

impl<S: Navigator + ?Sized> NodeRef<'_, S> {
    /// Returns this node written as UTF-8 XML bytes, without an XML declaration.
    ///
    /// For an element, the output holds the element and all of its content. For a text node, the
    /// output is the escaped text.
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
    /// let xml = "<list><item>a &amp; b</item></list>";
    /// let doc = Document::parse(StringEventReader::from_str(xml))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let item = list.as_node().first_child().ok_or("missing item")?;
    /// assert_eq!(item.to_bytes()?, b"<item>a &amp; b</item>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the node holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_bytes(self) -> crate::Result<Vec<u8>> {
        self.to_bytes_with_options(&WriterOptions::default().with_write_declaration(false))
    }

    /// Returns this node written as XML bytes with the given writer options.
    ///
    /// The options choose the encoding, the indentation, and whether to write an XML declaration.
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
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<list><item/></list>"))?;
    /// let list = doc.document_element().ok_or("missing list")?;
    /// let options = WriterOptions::new()
    ///     .with_write_declaration(false)
    ///     .with_indent(Some("  ".into()));
    /// let bytes = list.as_node().to_bytes_with_options(&options)?;
    /// assert_eq!(String::from_utf8(bytes)?, "<list>\n  <item></item>\n</list>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the node holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_bytes_with_options(self, options: &WriterOptions) -> crate::Result<Vec<u8>> {
        let document = self.kind() == NodeKind::Document;
        if document {
            serialization::validate_document(self, options)?;
        }
        if !(document && options.fragments())
            && let Some(result) = self.document().storage_to_bytes(self.position(), options)
        {
            return result;
        }
        let mut writer = PushWriter::with_options(options);
        if matches!(self.kind(), NodeKind::Document | NodeKind::Element) {
            let mut reader = Events::new(self);
            while let Some(event) = reader.next_raw_event() {
                let event = event?;
                if (
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Events::new on an Element never emits StartDocument or EndDocument, so matching document boundaries when document is false is always false.")]
                    document && options.fragments()
                ) && matches!(
                    event,
                    crate::XmlEvent::StartDocument { .. } | crate::XmlEvent::EndDocument
                ) {
                    continue;
                }
                forward_event(&event, reader.interner(), &mut writer)?;
            }
        } else {
            writer_chunks::emit_leaf(&mut writer, self)?;
        }
        writer.finish()
    }

    /// Returns this node written as an XML string, without an XML declaration.
    ///
    /// For an element, the string holds the element and all of its content. To write the whole
    /// document with its XML declaration, use the `to_xml_string` method of the document.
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
    /// let doc = Document::parse(StringEventReader::from_str(r#"<a><b id="1">text</b></a>"#))?;
    /// let b = doc.document_element().ok_or("missing a")?.as_node().first_child().ok_or("missing b")?;
    /// assert_eq!(b.to_xml_string()?, r#"<b id="1">text</b>"#);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the node holds content that is not valid XML. A parsed document is
    /// always valid, but an edit can add content such as a comment that contains `--`.
    pub fn to_xml_string(self) -> crate::Result<String> {
        self.to_xml_string_with_options(&WriterOptions::default().with_write_declaration(false))
    }

    /// Returns this node written as an XML string with the given writer options.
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
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b/></a>"))?;
    /// let a = doc.document_element().ok_or("missing a")?;
    /// let options = WriterOptions::new().with_indent(Some("  ".into()));
    /// assert_eq!(a.as_node().to_xml_string_with_options(&options)?, "<a>\n  <b></b>\n</a>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the options select an encoding other than UTF-8. Use
    /// [`to_bytes_with_options`](Self::to_bytes_with_options) for other encodings. Also returns an
    /// error if the node holds content that is not valid XML.
    pub fn to_xml_string_with_options(self, options: &WriterOptions) -> crate::Result<String> {
        serialization::utf8_string(options, |options| self.to_bytes_with_options(options))
    }
}

impl<'a, S: Navigator + ?Sized> NodeRef<'a, S> {
    /// Returns an iterator that serializes this node as UTF-8 XML chunks.
    ///
    /// Omits any XML declaration.
    /// The chunks use the memory that you give. Each chunk owns its bytes, so you can keep it after
    /// the iterator moves on. Read the iterator to its end to know that the whole node was written.
    /// See [`WriterChunks`] for the details.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(all(feature = "std", any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a><b>text</b></a>"))?;
    /// let b = doc.document_element().ok_or("missing a")?.as_node().first_child().ok_or("missing b")?;
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// for chunk in b.to_chunks(&memory) {
    ///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<b>text</b>");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(all(
    /// #     feature = "std",
    /// #     any(feature = "readwrite-dom", feature = "readonly-dom"),
    /// # )))]
    /// # fn main() {}
    /// ```
    pub fn to_chunks<'m>(self, memory: &'m (dyn Memory + Sync)) -> WriterChunks<'m, S>
    where
        'a: 'm,
    {
        self.to_chunks_with_options(
            WriterOptions::default().with_write_declaration(false),
            memory,
        )
    }

    /// Returns an iterator that writes this node as XML in chunks with the given writer options.
    ///
    /// If an error occurs, the iterator returns it once and then stops. The chunks before the error
    /// are a correct start of the output. A chunk can end in the middle of an encoded character.
    pub fn to_chunks_with_options<'m>(
        self,
        options: WriterOptions,
        memory: &'m (dyn Memory + Sync),
    ) -> WriterChunks<'m, S>
    where
        'a: 'm,
    {
        WriterChunks::new_subtree(self, options, memory)
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::node_storage::NodeStorage;
    use crate::dom::{Document, NodeAccessError, NodeHandle};
    use crate::interner::{Atom, Interner};
    use crate::name::{ExpandedName, QName};
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::Cow;
    use core::cmp::Ordering;

    struct FastBytesDoc(Document);

    impl NodeStorage for FastBytesDoc {
        fn local_len(&self) -> usize {
            self.0.local_len()
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            self.0.local_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.0.local_handle(position)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.0.local_same_node(a, b)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.0.local_namespace_node_name(c)
        }
        fn local_to_bytes(
            &self,
            _pos: usize,
            _options: &WriterOptions,
        ) -> Option<crate::Result<Vec<u8>>> {
            Some(Ok(b"FAST".to_vec()))
        }
        fn local_root(&self) -> usize {
            self.0.local_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.0.local_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.0.local_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.0.local_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.0.local_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.0.local_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.0.local_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.0.local_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.0.local_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.0.local_next_namespace(c)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.0.local_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.0.local_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<QName> {
            self.0.local_qname(c)
        }
        fn local_string_value(&self, c: usize) -> Cow<'_, str> {
            self.0.local_string_value(c)
        }
        fn local_interner(&self) -> &Interner {
            self.0.local_interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.0.local_pi_target(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
            self.0.local_namespace_binding(c)
        }
    }

    #[test]
    fn to_bytes_uses_storage_fast_path_except_for_document_fragments() {
        let doc =
            FastBytesDoc(Document::parse(StringEventReader::from_str("<a/>")).expect("parse"));
        let root = NodeRef::from_position(&doc, 0);
        let elem = root.first_child().expect("root element");
        assert_eq!(
            root.to_bytes_with_options(&WriterOptions::default())
                .expect("doc non-fragment"),
            b"FAST"
        );
        assert_eq!(
            elem.to_bytes_with_options(&WriterOptions::default().with_fragments(true))
                .expect("elem fragment"),
            b"FAST"
        );
        assert_eq!(
            root.to_bytes_with_options(&WriterOptions::default().with_fragments(true))
                .expect("doc fragment"),
            b"<a></a>"
        );
    }
}
