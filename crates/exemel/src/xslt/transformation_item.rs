//! Items yielded during document, byte, and event transformations.

use core::ptr;

use crate::{DocumentRequest, Error};
use alloc::string::String;
use bytesbuf::BytesView;
use core::hash;
use core::mem;

/// An owned output chunk, XSLT message, or secondary-document request.
///
/// A [`DocTransformer`](crate::xslt::DocTransformer) and a
/// [`TransformationItems`](crate::xslt::TransformationItems) iterator yield these items in the
/// order in which the transformation creates them. Each item owns its data. You can keep an
/// output chunk or a message after the transformer is gone. Two `Document` items are equal only
/// when they are the same request.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{Stylesheet, TransformationItem};
///
/// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="text"/>
///       <xsl:template match="/">
///         <xsl:message>order <xsl:value-of select="/order/@id"/></xsl:message>
///         <xsl:value-of select="/order/@total"/>
///       </xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let source = Document::parse(StringEventReader::from_str(r#"<order id="7" total="12.50"/>"#))?;
/// let memory = bytesbuf::mem::GlobalPool::new();
///
/// let mut messages = Vec::new();
/// let mut output = Vec::new();
/// for item in stylesheet.transform(&source, &memory) {
///     match item? {
///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
///         TransformationItem::Message(text) => messages.push(text),
///         TransformationItem::Document(request) => request.unavailable()?,
///     }
/// }
/// assert_eq!(messages, ["order 7"]);
/// assert_eq!(output, b"12.50");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "owned byte views are returned inline without an extra allocation"
)]
pub enum TransformationItem {
    /// A request for a document that the `document()` function reads.
    ///
    /// Answer the request before the next call to `next`. See
    /// [`DocTransformer`](crate::xslt::DocTransformer) for an example. Streaming sessions never
    /// yield this variant.
    Document(DocumentRequest<'static, (), Error>),
    /// The next chunk of output, at most 65,536 bytes by default.
    ///
    /// The chunk owns its bytes and can contain several memory segments. You can keep it after the
    /// next item or after the transformer is gone. You do not need to return it. A chunk can end in
    /// the middle of a UTF-8 character.
    Output(BytesView),
    /// The text of an `xsl:message` instruction that ran.
    ///
    /// The message is not part of the output. A terminating message comes before the error that
    /// stops the transformation. The text can outlive the input and the transformer. The output
    /// chunk size does not limit the length of a message.
    Message(String),
}

impl PartialEq for TransformationItem {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Output(a), Self::Output(b)) => a == b,
            (Self::Message(a), Self::Message(b)) => a == b,
            (Self::Document(a), Self::Document(b)) => ptr::eq(a, b),
            _ => false,
        }
    }
}

impl Eq for TransformationItem {}

impl hash::Hash for TransformationItem {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        mem::discriminant(self).hash(state);
        match self {
            // A request's address changes when the item moves, so hash only its variant.
            Self::Document(_) => {}
            Self::Output(bytes) => bytes.hash(state),
            Self::Message(text) => text.hash(state),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TransformationItem;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::hash::{Hash, Hasher};

    #[derive(Default)]
    struct TraceHasher(Vec<u8>);

    impl Hasher for TraceHasher {
        fn finish(&self) -> u64 {
            0
        }

        fn write(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }

    #[test]
    fn hash_includes_variant_discriminant() {
        let text = String::from("payload");
        let item = TransformationItem::Message(text.clone());

        let mut item_hasher = TraceHasher::default();
        item.hash(&mut item_hasher);

        let mut payload_hasher = TraceHasher::default();
        text.hash(&mut payload_hasher);

        assert_ne!(item_hasher.0, payload_hasher.0);
        assert!(item_hasher.0.len() > payload_hasher.0.len());
    }
}
