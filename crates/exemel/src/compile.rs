//! The step-by-step compile protocol that the `xsd`, `schematron`, and `xslt` modules share.
//!
//! A schema or a stylesheet can refer to other documents. For example, a Schematron
//! `<include>`, an XSD `<xs:import>`, and an XSLT `<xsl:import>` each name another file.
//! The compilers never read files or open network connections. Instead, a compiler asks you
//! for each document, and you decide how to load it. This module holds the types of that
//! conversation.
//!
//! # The request loop
//!
//! Each compile function returns a [`CompilationStep`]. The [`CompilationStep::Complete`]
//! form holds the compiled value. The [`CompilationStep::Document`] form holds a
//! [`DocumentRequest`] for a document that the source includes or imports. A compile error
//! is not a step. In that case, the compile function returns its error type instead.
//!
//! When you get a request, read its location with [`DocumentRequest::location`]. Load the
//! document from memory, disk, or the network under your own access policy. Then answer the
//! request with one of these methods:
//!
//! - [`DocumentRequest::provide`] gives the parsed document to the compiler.
//! - [`DocumentRequest::unavailable`] tells the compiler that the document does not exist.
//! - [`DocumentRequest::fail`] stops compilation with your own loading or parse error.
//!
//! Each answer consumes the request and returns the next step. Repeat until the step is
//! `Complete`. If you drop a request, the compilation stops and frees its memory.
//!
//! This example compiles a Schematron schema that includes a second file. A small in-memory
//! table supplies the file:
//!
//! ```
//! # #[cfg(feature = "schematron")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::compile::CompilationStep;
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::Schematron;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let files = [(
//!     "rules.sch",
//!     r#"<pattern xmlns="http://purl.oclc.org/dsdl/schematron">
//!          <rule context="order"><assert test="@id">An order needs an id.</assert></rule>
//!        </pattern>"#,
//! )];
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><include href="rules.sch"/></schema>"#,
//! ))?;
//!
//! let mut step = Schematron::compile(source)?;
//! let schema = loop {
//!     match step {
//!         CompilationStep::Complete(schema) => break schema,
//!         CompilationStep::Document(request) => {
//!             let file = files.iter().find(|(name, _)| *name == request.location());
//!             step = match file {
//!                 Some((_, text)) => {
//!                     request.provide(ReadOnlyDocument::parse(StringEventReader::from_str(text))?)?
//!                 }
//!                 None => request.unavailable()?,
//!             };
//!         }
//!     }
//! };
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//! assert_eq!(schema.validate(&order).count(), 1);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "schematron"))]
//! # fn main() {}
//! ```
//!
//! If the source must not refer to other documents, call `into_result` on the first step.
//! The `xsd`, `schematron`, and `xslt` modules each define this method for their own error
//! type. It returns the compiled value, or a loading error that names the pending location.
//!
//! # Errors and diagnostics
//!
//! Each module has its own compile error type, for example `schematron::CompilationError`.
//! Each of these types has a `diagnostics` method that returns [`CompilationDiagnostic`]
//! values. A diagnostic (one compile finding) holds a message and an
//! [`ErrorCategory`](crate::ErrorCategory). It can also hold the document location, the path
//! of the source element, and a position in the source text.
//!
//! ```
//! # #[cfg(feature = "schematron")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::ErrorCategory;
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::Schematron;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema queryBinding="xquery"><pattern/></schema>"#,
//! ))?;
//! let error = Schematron::compile(source).err().ok_or("the binding is not supported")?;
//! let diagnostics = error.diagnostics();
//! assert_eq!(diagnostics[0].category(), ErrorCategory::InvalidInput);
//! assert_eq!(diagnostics[0].path(), Some("/schema[1]"));
//! assert!(diagnostics[0].message().contains("queryBinding"));
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "schematron"))]
//! # fn main() {}
//! ```
//!
//! # Threading
//!
//! A [`DocumentRequest`] is `Send + Sync`. It does not borrow the compiler or any of your
//! values. Therefore, a task on a multi-threaded async runtime can hold a request across an
//! `.await` while it loads the document. A document that you provide must be `Send` and
//! `'static`, because the compiler keeps it.
//!
//! The same request type also appears outside compilation. Schematron validation asks for
//! documents that a rule reads, and an XSLT transformation asks for documents that the
//! `document()` function reads.

#[doc(inline)]
pub use crate::compilation_diagnostic::CompilationDiagnostic;
#[doc(inline)]
pub use crate::compilation_step::CompilationStep;
#[doc(inline)]
pub use crate::document_request::DocumentRequest;
