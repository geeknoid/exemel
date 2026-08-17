//! Transform XML documents into XML, HTML, or text with XSLT 1.0 stylesheets.
//!
//! XSLT is the W3C language that describes how to turn one XML document into another document.
//! This module has two engines. [`Stylesheet`] runs the full XSLT 1.0 language on a complete
//! source document. [`StylesheetForStreaming`] runs a small subset of XSLT on input that arrives
//! in parts, one record at a time. Neither engine reads files or opens network connections. You
//! load each document yourself and give it to the engine, so you control all I/O.
//!
//! Both engines give the result as owned output chunks ([`BytesView`] values). The chunks use
//! memory from a memory provider (a [`Memory`] implementation such as `GlobalPool`). A chunk can
//! contain several memory segments. The module needs the
//! `xslt` feature, which also turns on the `xpath` and `readwrite-dom` features. It works with
//! `no_std` plus `alloc`. Only [`ByteTransformer`] needs the `std` feature.
//!
//! # Compile a stylesheet
//!
//! Parse the stylesheet into a navigator (a document type such as [`Document`] or
//! `ReadOnlyDocument`). Then give the navigator to [`Stylesheet::compile`], which takes ownership
//! of it and does not copy its tree. The engine does not guess a URI for a stylesheet or a source
//! document. Compilation checks the declarations and the `XPath` syntax of
//! every expression. It does not run expressions, call extension functions, or load `document()`
//! resources.
//!
//! Compilation returns a [`CompilationStep`]. A stylesheet that has no `xsl:include` or
//! `xsl:import` elements gives a complete step at once, and `into_result()` returns the stylesheet.
//! Otherwise, the step holds a [`DocumentRequest`] for a module (an included or imported
//! stylesheet). Load the module, and answer the request with `provide`, `unavailable`, or `fail`.
//! Each answer returns the next step. Repeat until the step is complete.
//!
//! ```
//! use exemel::compile::CompilationStep;
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! let main = Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:include href="shared.xsl"/>
//!       <xsl:output method="text"/>
//!     </xsl:stylesheet>"#))?;
//!
//! let mut step = Stylesheet::compile(main)?;
//! let stylesheet = loop {
//!     step = match step {
//!         CompilationStep::Complete(stylesheet) => break stylesheet,
//!         CompilationStep::Document(request) => match request.location() {
//!             "shared.xsl" => request.provide(Document::parse(StringEventReader::from_str(r#"
//!                 <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!                   <xsl:template match="/">shared</xsl:template>
//!                 </xsl:stylesheet>"#))?)?,
//!             _ => request.unavailable()?,
//!         },
//!     };
//! };
//!
//! let input = Document::parse(StringEventReader::from_str("<report/>"))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! for item in stylesheet.transform(&input, &memory) {
//!     if let TransformationItem::Output(chunk) = item? {
//!         output.extend(chunk.to_vec());
//!     }
//! }
//! assert_eq!(output, b"shared");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`StylesheetOptions`] limits the number of module requests and the size of the stylesheet
//! trees. A compiled `Stylesheet` does not change, and you can use it for any number of
//! transformations.
//!
//! # Transform a document
//!
//! [`Stylesheet::transform`] borrows the source document and returns a [`DocTransformer`]. The
//! transformer is an iterator. Each call to `next` runs the stylesheet until it has a
//! [`TransformationItem`] for you:
//!
//! - [`TransformationItem::Output`] holds the next chunk of output.
//! - [`TransformationItem::Message`] holds the text of an `xsl:message` instruction.
//! - [`TransformationItem::Document`] holds a request for a `document()` resource.
//!
//! The transformation does not start until the first call to `next`, and it ends when the iterator
//! returns `None`. Output chunks own their bytes, so you can keep them after the transformer is
//! gone. This example collects the output into a `String`:
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:output omit-xml-declaration="yes"/>
//!       <xsl:template match="/">
//!         <greeting>Hello, <xsl:value-of select="/person/name"/>!</greeting>
//!       </xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! let input = Document::parse(StringEventReader::from_str("<person><name>Ada</name></person>"))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! for item in stylesheet.transform(&input, &memory) {
//!     match item? {
//!         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
//!         TransformationItem::Message(message) => eprintln!("{message}"),
//!         TransformationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert_eq!(String::from_utf8(output)?, "<greeting>Hello, Ada!</greeting>");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! To use the result as a document, parse the collected text again with [`Document::parse`]. The
//! output method decides the form of the output. An [`OutputFormat`] in the options comes first.
//! Next comes the `method` attribute of `xsl:output`. With neither, the result is HTML if its first
//! element is `html` with no namespace, and only whitespace comes before it. Otherwise, the result
//! is XML. The writer holds back leading whitespace, comments, and processing instructions until
//! it makes this choice.
//!
//! # Answer `document()` requests
//!
//! The XSLT `document()` function reads a second document. The transformer does not load it.
//! Instead, it yields a [`TransformationItem::Document`] request with the location. Answer the
//! request before the next call to `next`. Give a parsed document with `provide`, or call
//! `unavailable`, which makes `document()` return an empty node-set.
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:output method="text"/>
//!       <xsl:template match="/">
//!         <xsl:value-of select="document('prices.xml')/prices/price[@sku = current()/order/@sku]"/>
//!       </xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! let order = Document::parse(StringEventReader::from_str(r#"<order sku="b2"/>"#))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! for item in stylesheet.transform(&order, &memory) {
//!     match item? {
//!         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
//!         TransformationItem::Message(_) => {}
//!         TransformationItem::Document(request) if request.location() == "prices.xml" => {
//!             request.provide(Document::parse(StringEventReader::from_str(
//!                 r#"<prices><price sku="a1">5</price><price sku="b2">12</price></prices>"#,
//!             ))?)?;
//!         }
//!         TransformationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert_eq!(output, b"12");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The transformer keeps each answer, including `unavailable`, and does not request the same
//! location again. Every URI that is not empty needs a request, even when it names the source or
//! a stylesheet module. An empty URI is different. `document('')` returns the stylesheet module
//! that contains the call without a request, and `document('', /)` can return the source. When
//! `xml:base` points an empty URI to another document, that document needs a request. This access
//! to the stylesheet does not answer a request for an explicit URI. So a list of allowed
//! locations does not keep the stylesheet contents secret.
//!
//! # Set parameters and options
//!
//! [`Stylesheet::transform_with_options`] takes [`TransformationOptions`]. The options set values
//! for top-level `xsl:param` elements, extension functions, the output format, the output chunk
//! size, and limits. A parameter value is always a string. A name that no top-level `xsl:param`
//! declares has no effect.
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{OutputFormat, Stylesheet, TransformationItem, TransformationOptions};
//!
//! let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:param name="greeting" select="'Hello'"/>
//!       <xsl:template match="/"><p><xsl:value-of select="$greeting"/>, <b>Ada</b></p></xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! let options = TransformationOptions::new()
//!     .with_param("greeting", "Welcome")
//!     .with_output_format(OutputFormat::Text);
//! let input = Document::parse(StringEventReader::from_str("<empty/>"))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut output = Vec::new();
//! for item in stylesheet.transform_with_options(&input, options, &memory) {
//!     if let TransformationItem::Output(chunk) = item? {
//!         output.extend(chunk.to_vec());
//!     }
//! }
//!
//! // Text output keeps only the character data.
//! assert_eq!(output, b"Welcome, Ada");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! This loop ignores `document()` requests. That is safe here because the stylesheet does not call
//! `document()`. An unanswered request stops the transformation with an error.
//!
//! # Add extension functions
//!
//! An extension function is a function that your application gives to the stylesheet. Implement
//! [`ExtensionFunctions`] to declare the functions, each with a namespace URI, a local name, an
//! [`Arity`](crate::xpath::Arity), and an ID ([`ExtensionFunction`]). Then pass the implementation
//! to [`TransformationOptions::with_functions`]. The built-in XSLT and EXSLT functions take
//! priority over your functions. See [`ExtensionFunctions`] for an example.
//!
//! # Transform a stream of records
//!
//! [`StylesheetForStreaming`] transforms input as it arrives and does not build a source tree. It
//! accepts only a small subset of XSLT. The input is a root element with record elements as its
//! direct children. The stylesheet has one template for the root and one template for a record.
//! [`StylesheetForStreaming::compile`] checks this shape and returns
//! [`CompilationError::Streaming`] for a stylesheet outside the subset. It never falls back to
//! the full engine.
//!
//! You can give the input in three ways:
//!
//! - [`StylesheetForStreaming::transform_reader`] reads all events from an event reader and returns
//!   a [`TransformationResult`] with the complete output and messages.
//! - [`StylesheetForStreaming::transform_events`] returns an [`EventTransformer`] session that
//!   accepts one event at a time.
//! - With the `std` feature, `transform_bytes` returns a [`ByteTransformer`] session that accepts
//!   encoded bytes in chunks of any size.
//!
//! Each push to a session returns [`TransformationItems`], an iterator of output chunks and
//! messages. Read every item before the next push. If you drop the iterator early, the session
//! ends with a cancellation error.
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::StylesheetForStreaming;
//!
//! let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:output method="xml" omit-xml-declaration="yes"/>
//!       <xsl:template match="/"><names><xsl:apply-templates select="people/person"/></names></xsl:template>
//!       <xsl:template match="person"><name><xsl:value-of select="@name"/></name></xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! let input =
//!     StringEventReader::from_str(r#"<people><person name="Ada"/><person name="Alan"/></people>"#);
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let result = stylesheet.transform_reader(input, &memory)?;
//! assert_eq!(result.output().to_vec(), b"<names><name>Ada</name><name>Alan</name></names>");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The events must have the same form as the events of the readers in this crate. Namespaces are
//! resolved, entities are expanded, and text and attribute values are normalized. The start and
//! end document events are present, and the reader does not recover from errors. Set the parser
//! limits on the reader, because a session cannot read the configuration of your reader. The
//! subset does not support a DTD. [`StreamingTransformationOptions`]
//! changes the output format and the chunk size. The streaming engine does not support
//! parameters, extension functions, or `document()`.
//!
//! # Handle messages and errors
//!
//! An `xsl:message` instruction gives a [`TransformationItem::Message`] as soon as it runs. A
//! message is never part of the output, and the engine does not store it. With
//! `terminate="yes"`, the message comes first and an error follows it. After an error, an iterator
//! returns only `None`. The items that it gave before the error stay valid.
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:template match="/">
//!         <xsl:message terminate="yes">no orders</xsl:message>
//!       </xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! let input = Document::parse(StringEventReader::from_str("<orders/>"))?;
//! let memory = bytesbuf::mem::GlobalPool::new();
//! let mut transform = stylesheet.transform(&input, &memory);
//!
//! let message = transform.next().ok_or("no message")??;
//! assert_eq!(message, TransformationItem::Message("no orders".into()));
//! assert!(transform.next().ok_or("no error")?.is_err());
//! assert!(transform.next().is_none());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Compilation returns a [`CompilationError`], which tells you whether the stylesheet, a module
//! load, a limit, or the streaming check failed. The collecting method
//! [`StylesheetForStreaming::transform_reader`] returns a [`TransformationError`], which keeps the
//! messages from before the failure. The iterators yield a plain [`Error`](crate::Error).
//!
//! # Limits
//!
//! The engines limit the resources that a stylesheet or an input can use:
//!
//! - [`StylesheetOptions`] allows 256 module requests and 32 MiB of stylesheet tree data by default.
//! - [`TransformationOptions`] allows 128 secondary documents, 16 MiB of secondary tree data, and
//!   10,000,000 units of work by default.
//! - The `XPath` values that one transformation creates share a 64 MiB limit, even without a work
//!   limit.
//! - The streaming engine allows 64 KiB of data in one record and 128 KiB in one input event.
//! - The streaming engine allows 1 MiB of message text and 1,000,000 message steps for each
//!   transformation.
//!
//! Parser limits, such as the maximum document size, belong to the reader or document loader that
//! you use. A stylesheet that you do not trust can create a very large output, so keep the default
//! work limit for such stylesheets.
//!
//! # Threads
//!
//! A compiled [`Stylesheet`] and a [`StylesheetForStreaming`] are `Send + Sync`. Threads can share
//! one compiled stylesheet and run separate transformations at the same time. A
//! [`DocTransformer`], an [`EventTransformer`], a [`ByteTransformer`], and a
//! [`TransformationItems`] iterator are `Send`, so you can move a running session to another
//! thread. A [`DocumentRequest`] is `Send + Sync`, and you can hold it across an `await`.
//!
//! ```
//! use exemel::dom::Document;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xslt::{Stylesheet, TransformationItem};
//!
//! fn greet(stylesheet: &Stylesheet, name: &str) -> exemel::Result<Vec<u8>> {
//!     let input = Document::parse(StringEventReader::from_str(name))?;
//!     let memory = bytesbuf::mem::GlobalPool::new();
//!     let mut output = Vec::new();
//!     for item in stylesheet.transform(&input, &memory) {
//!         if let TransformationItem::Output(chunk) = item? {
//!             output.extend(chunk.to_vec());
//!         }
//!     }
//!     Ok(output)
//! }
//!
//! let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
//!     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
//!       <xsl:output method="text"/>
//!       <xsl:template match="/">Hello, <xsl:value-of select="/name"/>!</xsl:template>
//!     </xsl:stylesheet>"#))?)?
//! .into_result()?;
//!
//! std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
//!     let ada = scope.spawn(|| greet(&stylesheet, "<name>Ada</name>"));
//!     let alan = scope.spawn(|| greet(&stylesheet, "<name>Alan</name>"));
//!     assert_eq!(ada.join().map_err(|_| "thread panicked")??, b"Hello, Ada!");
//!     assert_eq!(alan.join().map_err(|_| "thread panicked")??, b"Hello, Alan!");
//!     Ok(())
//! })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Main types
//!
//! These are the main types of the module:
//!
//! - [`Stylesheet`]: A compiled stylesheet for the full XSLT 1.0 language.
//! - [`DocTransformer`]: The iterator that one transformation of a document returns.
//! - [`TransformationItem`]: One output chunk, message, or `document()` request.
//! - [`TransformationOptions`] and [`OutputFormat`]: Parameters, functions, output, and limits.
//! - [`ExtensionFunctions`] and [`ExtensionFunction`]: Functions that your application gives.
//! - [`StylesheetForStreaming`]: A compiled stylesheet for the streaming subset.
//! - [`EventTransformer`], [`ByteTransformer`], and [`TransformationItems`]: Streaming sessions
//!   and their output.
//! - [`TransformationResult`] and [`TransformationError`]: The collected result of a streaming run.
//! - [`StylesheetOptions`], [`CompilationError`], and [`CompilationResource`]: Compilation
//!   settings and errors.
//!
//! [`BytesView`]: bytesbuf::BytesView
//! [`Memory`]: bytesbuf::mem::Memory
//! [`Document`]: crate::dom::Document
//! [`Document::parse`]: crate::dom::Document::parse
//! [`CompilationStep`]: crate::compile::CompilationStep
//! [`DocumentRequest`]: crate::compile::DocumentRequest
#![cfg_attr(
    feature = "std",
    doc = "[`ByteTransformer`]: crate::xslt::ByteTransformer"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`ByteTransformer`]: #transform-a-stream-of-records"
)]
#![expect(
    clippy::cast_possible_truncation,
    reason = "XSLT/XPath 1.0 numbers are f64 values and formatting requires integer casts"
)]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod call;
mod compilation_error;
mod decimal_format;
mod doc_transformer;
mod document_exchange;
mod exslt;
mod extension_functions;
mod fixed_builtin;
mod fixed_functions;
mod helpers;
mod key_decl;
mod loading;
mod number_format;
mod output_format;
mod pattern_alt;
mod prepared_host_bindings;
mod prepared_namespaces;
mod prepared_number_pictures;
mod prepared_sort;
mod prepared_stylesheet;
mod result;
mod round_to;
mod rtf_replay;
mod shared_template_index;
mod sort_key;
mod sort_value;
mod streaming;
mod streaming_transformation_options;
mod stylesheet;
mod stylesheet_cache;
mod stylesheet_compiler;
mod stylesheet_document;
mod stylesheet_options;
mod template;

mod transform;
mod transformation_collector;
mod transformation_error;
mod transformation_item;
mod transformation_options;
mod transformation_result;
mod vars;

#[doc(inline)]
pub use compilation_error::{CompilationError, CompilationResource};
#[doc(inline)]
pub use doc_transformer::DocTransformer;
#[doc(inline)]
pub use extension_functions::{ExtensionFunction, ExtensionFunctions};
#[doc(inline)]
pub use output_format::OutputFormat;
#[cfg(feature = "std")]
#[doc(inline)]
pub use streaming::ByteTransformer;
#[doc(inline)]
pub use streaming::{EventTransformer, StylesheetForStreaming, TransformationItems};
#[doc(inline)]
pub use streaming_transformation_options::StreamingTransformationOptions;
#[doc(inline)]
pub use stylesheet::Stylesheet;
#[doc(inline)]
pub use stylesheet_options::StylesheetOptions;
#[doc(inline)]
pub use transformation_error::TransformationError;
#[doc(inline)]
pub use transformation_item::TransformationItem;
#[doc(inline)]
pub use transformation_options::TransformationOptions;
#[doc(inline)]
pub use transformation_result::TransformationResult;

#[cfg(test)]
#[path = "../../tests/xslt/support/collected.rs"]
pub(crate) mod test_collected;

#[cfg(test)]
mod test_support {
    pub(crate) use super::test_collected as collected;

    use crate::CompilationStep;
    use crate::Result;
    use crate::dom::{Document, Navigator};
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::DocTransformer;
    use crate::xslt::{Stylesheet, StylesheetOptions, TransformationOptions};
    use alloc::string::String;

    pub(super) fn compile(xml: impl AsRef<str>) -> Result<Stylesheet> {
        Stylesheet::compile(Document::parse(StringEventReader::from_str(xml.as_ref()))?)
            .and_then(CompilationStep::<_, crate::xslt::CompilationError>::into_result)
            .map_err(super::CompilationError::into_error)
    }

    pub(super) fn compile_with_options(
        xml: impl AsRef<str>,
        options: &StylesheetOptions,
    ) -> Result<Stylesheet> {
        Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(xml.as_ref()))?,
            options.clone(),
        )
        .and_then(CompilationStep::<_, crate::xslt::CompilationError>::into_result)
        .map_err(super::CompilationError::into_error)
    }

    pub(super) fn compile_with_loader<N: Navigator + Send + Sync + 'static>(
        xml: impl AsRef<str>,
        options: &StylesheetOptions,
        load: &dyn Fn(&str) -> Option<N>,
    ) -> Result<Stylesheet> {
        finish_compilation(
            Stylesheet::compile_with_options(
                Document::parse(StringEventReader::from_str(xml.as_ref()))?,
                options.clone(),
            )
            .map_err(super::CompilationError::into_error)?,
            load,
        )
    }

    pub(super) fn finish_compilation<N: Navigator + Send + Sync + 'static>(
        mut step: CompilationStep<Stylesheet, crate::xslt::CompilationError>,
        load: &dyn Fn(&str) -> Option<N>,
    ) -> Result<Stylesheet> {
        loop {
            step = match step {
                CompilationStep::Complete(sheet) => return Ok(sheet),
                CompilationStep::Document(request) => match load(request.location()) {
                    Some(document) => request
                        .provide(document)
                        .map_err(super::CompilationError::into_error)?,
                    None => request
                        .unavailable()
                        .map_err(super::CompilationError::into_error)?,
                },
            };
        }
    }

    pub(super) fn transform_str(sheet: impl AsRef<str>, source: impl AsRef<str>) -> Result<String> {
        Ok(finish_documents(
            compile(sheet)?.transform(
                &Document::parse(StringEventReader::from_str(source.as_ref()))?,
                collected::memory(),
            ),
            &|_| None,
        )?
        .output)
    }

    pub(super) fn transform_str_with_documents(
        sheet: impl AsRef<str>,
        source: impl AsRef<str>,
        stylesheet_options: &StylesheetOptions,
        options: &TransformationOptions<'_>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<collected::CollectedResult> {
        let mut step = Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(sheet.as_ref()))?,
            stylesheet_options.clone(),
        )
        .map_err(super::CompilationError::into_error)?;
        let sheet = loop {
            step = match step {
                CompilationStep::Complete(sheet) => break sheet,
                CompilationStep::Document(request) => match load(request.location()) {
                    Some(xml) => request
                        .provide(Document::parse(StringEventReader::from_str(&xml))?)
                        .map_err(super::CompilationError::into_error)?,
                    None => request
                        .unavailable()
                        .map_err(super::CompilationError::into_error)?,
                },
            };
        };
        finish_documents(
            sheet.transform_with_options(
                &Document::parse(StringEventReader::from_str(source.as_ref()))?,
                options.clone(),
                collected::memory(),
            ),
            load,
        )
    }

    pub(super) fn finish_documents<S: Navigator + ?Sized>(
        step: DocTransformer<'_, S>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<collected::CollectedResult> {
        collected::collect(step, &|location| {
            load(location)
                .map(|xml| Document::parse(StringEventReader::from_str(xml.as_ref())))
                .transpose()
        })
    }

    pub(super) fn resolver(
        resolve: &dyn Fn(&str) -> Option<String>,
    ) -> impl Fn(&str) -> Option<Document> + '_ {
        |uri| {
            resolve(uri).map(|xml| {
                Document::parse(StringEventReader::from_str(&xml))
                    .expect("valid resolved stylesheet")
            })
        }
    }
}
