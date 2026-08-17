use std::io::Write;

use super::{IoEventWriter, scope_guard::ScopeGuard, scoped_output::ScopedOutput};
use crate::Result;
use crate::model::{Attributes, EventKind, Namespaces};
use crate::model::{XmlEvent, XmlName};
use crate::{Error, Position};

/// A handle that writes the content of one element inside an element callback.
///
/// [`IoEventWriter::element`], [`IoEventWriter::document`], and their `_with` forms pass this
/// handle to their callback. The handle can write text, CDATA, comments, processing
/// instructions, and child elements. A child element gets its own callback and its own handle.
/// The writer closes each element when its callback returns `Ok`. `W` is the destination
/// type of the [`IoEventWriter`].
///
/// The handle cannot close its parent, write a `StartDocument` or `EndDocument` event, or
/// give access to the writer. Thus a callback can never leave the elements unbalanced. Any
/// error from a method of the handle stops the writer for good.
///
/// # Examples
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::model::XmlName;
/// use exemel::stream::WriterOptions;
/// use exemel::stream::adapters::IoEventWriter;
///
/// let memory = GlobalPool::new();
/// let options = WriterOptions::new().with_write_declaration(false);
/// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
/// writer.document(XmlName::new("order"), |order| {
///     order.comment(" two items ")?;
///     order.element(XmlName::new("item"), |item| item.text("pen"))?;
///     order.text_element(XmlName::new("item"), "ink")
/// })?;
/// writer.finish()?;
/// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
/// assert_eq!(
///     String::from_utf8(output)?,
///     "<order><!-- two items --><item>pen</item><item>ink</item></order>"
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The handle has no method to close its parent, so this code does not compile:
///
/// ```compile_fail
/// use exemel::stream::adapters::ElementScope;
/// fn close_parent<W: std::io::Write>(scope: &mut ElementScope<'_, '_, W>) {
///     scope.end_element();
/// }
/// ```
#[derive(Debug)]
pub struct ElementScope<'a, 'm, W> {
    writer: &'a mut IoEventWriter<'m, W>,
}

impl<'m, W: Write> ElementScope<'_, 'm, W> {
    /// Writes `text` as character data, and escapes it as needed.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// writer.element(XmlName::new("p"), |p| p.text("1 < 2 & 3"))?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, b"<p>1 &lt; 2 &amp; 3</p>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if `text` has a character that XML does not allow, or if the
    /// destination fails. The error stops the writer for good.
    pub fn text(&mut self, text: impl AsRef<str>) -> Result<()> {
        self.writer.text(text.as_ref())
    }

    /// Writes `text` as one or more CDATA sections.
    ///
    /// A CDATA section cannot contain `]]>`, so the method splits the text there into two
    /// sections. A section holds each character as it is, without escapes. Thus the method
    /// writes some characters as a character reference between two sections:
    ///
    /// - A carriage return (U+000D), because a reader turns it into a line feed.
    /// - In XML 1.1, NEL (U+0085) and LINE SEPARATOR (U+2028).
    /// - In XML 1.1, each restricted character.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// writer.element(XmlName::new("code"), |code| code.cdata("a]]>b"))?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, b"<code><![CDATA[a]]]]><![CDATA[>b]]></code>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if `text` has a character that XML does not allow, or if the
    /// destination fails. The error stops the writer for good.
    pub fn cdata(&mut self, text: impl AsRef<str>) -> Result<()> {
        self.writer.cdata(text.as_ref())
    }

    /// Writes a comment with the content `text`.
    ///
    /// # Examples
    ///
    /// See the [type documentation](Self) for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if `text` is not valid comment content, or if the destination fails.
    /// The error stops the writer for good. These cases make the content not valid:
    ///
    /// - The content contains `--` or ends with `-`.
    /// - The content has a character that XML does not allow.
    /// - The content has a character that reads back unchanged only as a character reference.
    ///   This is a carriage return, and in XML 1.1 also NEL, LINE SEPARATOR, and each
    ///   restricted character.
    pub fn comment(&mut self, text: impl AsRef<str>) -> Result<()> {
        self.writer.comment(text.as_ref())
    }

    /// Writes a processing instruction with the target `target` and the content `data`.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// writer.element(XmlName::new("page"), |page| page.processing_instruction("break", "now"))?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, b"<page><?break now?></page>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases. The error stops the writer for good.
    ///
    /// - `target` is not a name without a colon, or it is `xml` in any letter case.
    /// - `data` contains `?>`, or it has a character that needs a character reference. See
    ///   [`comment`](Self::comment) for these characters.
    /// - The destination fails.
    pub fn processing_instruction(
        &mut self,
        target: impl AsRef<str>,
        data: impl AsRef<str>,
    ) -> Result<()> {
        self.writer
            .processing_instruction(target.as_ref(), data.as_ref())
    }

    /// Writes a child element named `name`, calls `body` to write its content, and closes it.
    ///
    /// # Examples
    ///
    /// See the [type documentation](Self) for an example.
    ///
    /// # Errors
    ///
    /// Returns the error of the callback, an XML error, or a destination error. Each of these
    /// errors stops the writer for good. Some output can remain in the destination.
    #[inline]
    pub fn element(
        &mut self,
        name: XmlName<'_>,
        body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
    ) -> Result<()> {
        self.writer.element(name, body)
    }

    /// Writes a child element from `start`, populates it via `body`, and closes it.
    ///
    /// Use this method instead of [`Self::element`] when the start tag needs attributes or
    /// namespace declarations.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{Attribute, XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_write_declaration(false);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// let attributes = [Attribute { name: XmlName::new("href"), value: "a.html" }];
    /// let link = XmlEvent::start_element(XmlName::new("a")).with_attributes(&attributes)?;
    /// writer.document(XmlName::new("p"), |p| p.element_with(&link, |a| a.text("next")))?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, br#"<p><a href="a.html">next</a></p>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error if `start` is not
    /// a start tag. Returns the error of the callback, an XML error, or a destination error.
    /// Each of these errors stops the writer for good.
    pub fn element_with(
        &mut self,
        start: &XmlEvent<'_, '_>,
        body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
    ) -> Result<()> {
        self.writer.element_with(start, body)
    }

    /// Writes a child element named `name` that contains only `text`.
    ///
    /// This method is a short form of `element(name, |child| child.text(text))`.
    ///
    /// # Examples
    ///
    /// See the [type documentation](Self) for an example.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` or `text` is not valid, or if the destination fails. The
    /// error stops the writer for good.
    #[inline]
    pub fn text_element(&mut self, name: XmlName<'_>, text: impl AsRef<str>) -> Result<()> {
        self.writer.text_element(name, text.as_ref())
    }
}

#[inline]
pub(super) fn content<W: ScopedOutput>(
    writer: &mut W,
    operation: impl FnOnce(&mut W) -> Result<()>,
) -> Result<()> {
    let mut guard = ScopeGuard {
        writer,
        armed: true,
    };
    match operation(guard.writer) {
        Ok(()) => {
            guard.armed = false;
            Ok(())
        }
        Err(error) => Err(guard.writer.scope_failure(error)),
    }
}

pub(super) fn element<'m, W: Write>(
    writer: &mut IoEventWriter<'m, W>,
    start: &XmlEvent<'_, '_>,
    body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
) -> Result<()> {
    content(writer, |writer| {
        let EventKind::StartElement {
            name,
            attributes,
            namespaces,
            ..
        } = start.kind()
        else {
            return Err(Error::invalid_state(Position::START)
                .with_context("an element callback requires a start-element event"));
        };
        let token = writer.begin_scope(name, attributes, namespaces)?;
        body(&mut ElementScope { writer })?;
        writer.end_scope(token)
    })
}

pub(super) fn document<'m, W: Write>(
    writer: &mut IoEventWriter<'m, W>,
    start: &XmlEvent<'_, '_>,
    body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
) -> Result<()> {
    content(writer, |writer| {
        if !matches!(start.kind(), EventKind::StartElement { .. }) {
            return Err(Error::invalid_state(Position::START)
                .with_context("a document callback requires a start-element event"));
        }
        writer.start_scope_document()?;
        element(writer, start, body)?;
        writer.end_scope_document()
    })
}

pub(super) fn named_element<'m, W: Write>(
    writer: &mut IoEventWriter<'m, W>,
    name: XmlName<'_>,
    body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
) -> Result<()> {
    content(writer, |writer| {
        let token = writer.begin_scope(name, Attributes::new(&[]), Namespaces::new(&[]))?;
        body(&mut ElementScope { writer })?;
        writer.end_scope(token)
    })
}

pub(super) fn named_document<'m, W: Write>(
    writer: &mut IoEventWriter<'m, W>,
    name: XmlName<'_>,
    body: impl FnOnce(&mut ElementScope<'_, 'm, W>) -> Result<()>,
) -> Result<()> {
    content(writer, |writer| {
        writer.start_scope_document()?;
        named_element(writer, name, body)?;
        writer.end_scope_document()
    })
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn callback_errors_and_invalid_document_transitions_are_returned_without_panics() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::new(Vec::new(), &memory);
        let invalid = XmlEvent::text("text");
        let error = element(&mut writer, &invalid, |_| Ok(()))
            .expect_err("campaign fixture must be rejected");
        assert_eq!(
            error.context(),
            Some("an element callback requires a start-element event")
        );

        let mut writer = IoEventWriter::new(Vec::new(), &memory);
        let start = XmlEvent::start_element(XmlName::new("root"));
        writer
            .start_scope_document()
            .expect("campaign fixture must succeed");
        let expected = Error::invalid_state(Position::START).with_context("callback failure");
        assert_eq!(
            element(&mut writer, &start, |_| Err(expected.clone()))
                .expect_err("campaign fixture must be rejected"),
            expected
        );

        let mut writer = IoEventWriter::new(Vec::new(), &memory);
        writer
            .start_scope_document()
            .expect("campaign fixture must succeed");
        assert_eq!(
            document(&mut writer, &start, |_| Ok(()))
                .expect_err("campaign fixture must be rejected")
                .context(),
            Some("duplicate or misplaced start of document")
        );
    }
}
