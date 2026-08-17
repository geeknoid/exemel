//! Compile XML Schema (XSD) documents, validate XML documents, and generate Rust types.
//!
//! An XSD schema describes the elements, attributes, and values that a kind of XML document
//! allows. This module compiles schema documents into a reusable [`Schema`]. The schema then
//! validates instance documents. An instance document is the XML document that you test against
//! the schema. The module also drafts a schema from an example document with [`infer()`]. It
//! generates Rust structs from a simple schema with [`generate()`].
//!
//! Enable the `xsd` feature to use this module. The feature also enables `readonly-dom`, so
//! [`ReadOnlyDocument`] is always available here. The module works without `std`. Only
//! byte-chunk validation with [`ByteValidator`] needs `std`. The module does no file or network
//! I/O. Your application parses every document and decides which schema documents to load.
//!
//! # Choose a workflow
//!
//! | Goal | Start here |
//! | --- | --- |
//! | Validate a document against a schema | [`Schema::compile`], then [`Schema::validate`] |
//! | Load the documents that `include`, `import`, `redefine`, or `override` name | [`CompilationStep`] and [`DocumentRequest`] |
//! | Select the XSD version, the pattern grammar, hints, or compilation limits | [`SchemaOptions`] |
//! | Read the type that validated each element and attribute | [`Schema::validate_psvi`] and [`Psvi`] |
//! | Validate many documents with the same buffers | [`ValidationWorkspace`] |
//! | Validate events without a document tree | [`SchemaForStreaming::validate_reader`] or [`SchemaForStreaming::validate_events`] |
//! | Validate byte chunks as they arrive (`std`) | [`SchemaForStreaming::byte_validator`] and [`ByteValidator`] |
//! | Draft a schema from an example document | [`infer()`] |
//! | Generate Rust structs from a simple schema | [`generate()`] and [`GeneratedCode::issues`] |
//!
//! # Supported XML Schema features
//!
//! Validation supports XSD 1.0 and the XSD 1.1 features in the list below. It is not a complete
//! XSD 1.0 or XSD 1.1 implementation. Document validation supports these structures:
//!
//! - The `sequence`, `choice`, and `all` groups, including the relaxed XSD 1.1 `xs:all` rules.
//! - Element and attribute declarations and references, named groups, attribute groups, and mixed content.
//! - Type derivation by extension and restriction, abstract types, `block`, `final`, and substitution groups.
//! - The `nillable`, `xsi:nil`, `xsi:type`, `fixed`, and `notation` features.
//! - Simple types with `list` and `union`, and facets such as `pattern`, `enumeration`, and `maxInclusive`.
//! - The wildcards `xs:any` and `xs:anyAttribute`, including the XSD 1.1 `notNamespace` and `notQName` exclusions.
//! - The identity constraints `unique`, `key`, and `keyref`, with `XPath` selectors and fields.
//! - The XSD 1.1 elements `xs:assert`, `xs:assertion`, `xs:alternative`, `xs:openContent`, `xs:defaultOpenContent`, and `xs:override`.
//! - The XSD 1.1 built-in types `dateTimeStamp`, `yearMonthDuration`, `dayTimeDuration`, and `error`.
//!
//! A facet is a rule that restricts the values of a simple type. Assertions and
//! `xs:alternative` tests run on the `XPath` 1.0 engine. Their arithmetic uses IEEE-754
//! doubles, not `XPath` 2.0 typed arithmetic. Compilation does not reject every unsupported
//! construct in the same way. On the W3C XSD test suite (XSTS), all 80,832 compared validity
//! results match. The comparison leaves out some cases, for example tests for optional features.
//!
//! # Compile a schema
//!
//! Parse the schema text into a [`ReadOnlyDocument`], or into another [navigator].
//! Then give the document to [`Schema::compile`]. The compiler takes ownership of it.
//! Compilation returns a [`CompilationStep`]. The step is `Complete` with the [`Schema`], or
//! `Document` with a request for another schema document. If the schema has no references, call
//! [`CompilationStep::into_result`] to get the schema. Compile a schema once and validate many
//! documents with it.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="quantity" type="xs:int"/>
//! </xs:schema>"#;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!     .into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>42</quantity>"))?;
//! assert!(schema.validate(&order)?.is_valid());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Answer document requests
//!
//! The `xs:include`, `xs:import`, `xs:redefine`, and `xs:override` elements name other schema
//! documents. For each document, compilation returns [`CompilationStep::Document`] with a
//! [`DocumentRequest`]. A request is a pause in which the compiler asks you for a document. The
//! request gives the location with [`DocumentRequest::location`]. Answer it in one of three ways:
//!
//! - [`DocumentRequest::provide`] gives the compiler your parsed document for the location.
//! - [`DocumentRequest::unavailable`] skips the location. Compilation continues, but missing declarations can cause errors later.
//! - [`DocumentRequest::fail`] stops compilation with your loading or parsing error.
//!
//! Each answer consumes the request and returns the next step. If you drop a request,
//! compilation stops and releases its documents. You can wait for an asynchronous load before
//! you answer. The compiler resolves a relative location against the base URI of the schema
//! that names it. That base URI comes from [`Navigator::base_uri`] and `xml:base`. If no base
//! URI is known, the location stays as written. The compiler asks for each resolved location
//! once. It asks for sibling references before the references inside those documents.
//!
//! Loading a location that an untrusted schema names is a security risk. Apply your own rules
//! for which files and URLs your application loads. In this example, the application loads
//! only the two documents in its own catalog:
//!
//! ```
//! use exemel::compile::CompilationStep;
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:include schemaLocation="items.xsd"/>
//!   <xs:include schemaLocation="counts.xsd"/>
//! </xs:schema>"#;
//! let catalog = [
//!     ("items.xsd", r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!         <xs:element name="item" type="xs:string"/></xs:schema>"#),
//!     ("counts.xsd", r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!         <xs:element name="count" type="xs:int"/></xs:schema>"#),
//! ];
//!
//! let mut step = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(main))?)?;
//! let schema = loop {
//!     step = match step {
//!         CompilationStep::Complete(schema) => break schema,
//!         CompilationStep::Document(request) => {
//!             let entry = catalog.iter().find(|entry| entry.0 == request.location());
//!             match entry {
//!                 Some((_, xml)) => match ReadOnlyDocument::parse(StringEventReader::from_str(xml)) {
//!                     Ok(document) => request.provide(document)?,
//!                     Err(error) => request.fail(error)?,
//!                 },
//!                 None => request.unavailable()?,
//!             }
//!         }
//!     };
//! };
//!
//! let count = ReadOnlyDocument::parse(StringEventReader::from_str("<count>3</count>"))?;
//! assert!(schema.validate(&count)?.is_valid());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The main document and each answer can use a different navigator type. Each one must be
//! `Send + 'static`. Validation, generation, inference, and hint extraction only borrow a
//! navigator.
//!
//! # Configure compilation and hints
//!
//! [`Schema::compile_with_options`] takes a [`SchemaOptions`] value. The defaults are
//! [`SchemaVersion::Xsd11`], [`RegexProfile::Strict`], and [`UnknownBlockPolicy::EmptySet`].
//! The options also set the compilation limits in the [Limits](#limits) section. They do not
//! configure XML parsing or document loading.
//!
//! An instance document can name schema documents with `xsi:schemaLocation` and
//! `xsi:noNamespaceSchemaLocation`. These names are hints. The compiler ignores them unless you
//! pass them with [`SchemaOptions::with_hints`]. [`extract_hints_from_document`] reads them from
//! the root element of a document. You can also create [`SchemaHint`] values yourself. The
//! compiler asks for the schema references first. Then it asks for each hint whose namespace
//! has no loaded schema.
//!
//! Do not pass hints from a document that you do not trust. The document then chooses which
//! locations your application receives in requests.
//!
//! ```
//! use exemel::compile::CompilationStep;
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::{extract_hints_from_document, Schema, SchemaOptions};
//!
//! let instance = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<order
//!     xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
//!     xsi:schemaLocation="urn:example:parts parts.xsd"/>"#))?;
//! let options = SchemaOptions::default()
//!     .with_hints(extract_hints_from_document(&instance)?)
//!     .with_max_schema_documents(16);
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="order"/>
//! </xs:schema>"#;
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
//! let CompilationStep::Document(request) = Schema::compile_with_options(source, options)? else {
//!     return Err("expected a request for the hint".into());
//! };
//! assert_eq!(request.location(), "parts.xsd");
//! let schema = request.unavailable()?.into_result()?;
//! assert!(schema.validate(&instance)?.is_valid());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Validate a document
//!
//! [`Schema::validate`] borrows a document and returns a [`ValidationReport`]. A report means
//! that validation finished, even when the document breaks the schema. Call
//! [`ValidationReport::is_valid`] for the result, and [`ValidationReport::findings`] for the
//! violations. To treat a violation as an error, call [`ValidationReport::into_result`]. It
//! returns [`ValidationErrors`]. If a limit or an unsupported feature stops validation, the call
//! returns an [`AssessmentError`] instead of a report.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="quantity" type="xs:int"/>
//! </xs:schema>"#;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!     .into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>many</quantity>"))?;
//! let report = schema.validate(&order)?;
//! assert!(!report.is_valid());
//! assert_eq!(report.findings().len(), 1);
//! assert!(report.into_result().is_err());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Read validation findings
//!
//! Each finding is a [`ValidationError`]. [`ValidationError::kind`] tells whether the schema or
//! the instance document broke a rule. [`ValidationError::category`] gives a
//! [`ValidationErrorCategory`], such as a value or a content model problem.
//! [`ValidationError::path`] gives the element path, such as `/order/item`, when it is known.
//! [`ValidationError::message`] gives a text for people. Use the kind, the category, and the path
//! in program logic, because the message text can change. Findings have no source position
//! at this time.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::{Schema, ValidationErrorCategory, ValidationErrorKind};
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="quantity" type="xs:int"/>
//! </xs:schema>"#;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!     .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>many</quantity>"))?;
//!
//! let report = schema.validate(&order)?;
//! let finding = report.findings().first().ok_or("no finding")?;
//! assert_eq!(finding.kind(), ValidationErrorKind::Instance);
//! assert_eq!(finding.category(), ValidationErrorCategory::Value);
//! assert_eq!(finding.path(), Some("/quantity"));
//! assert!(finding.position().is_none());
//! assert!(!finding.message().is_empty());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Read type annotations
//!
//! The post-schema-validation infoset (PSVI) is the information that validation adds to nodes.
//! This module returns one part of it: the schema type that validated each element and
//! attribute. [`Schema::validate_psvi`] returns a report that holds a [`Psvi`] value if the
//! document is valid. Look up a type with a handle from the same document. The result is a
//! [`TypeInfo`] with the type name, the namespace, and the [`TypeKind`]. Validation does not
//! change the document and does not add default values.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::{Schema, TypeKind};
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="price" type="xs:decimal"/>
//! </xs:schema>"#;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!     .into_result()?;
//! let document = ReadOnlyDocument::parse(StringEventReader::from_str("<price>9.50</price>"))?;
//!
//! let report = schema.validate_psvi(&document)?;
//! let annotations = report.value().ok_or("the document is not valid")?;
//! let price = document.document_element().ok_or("no root element")?;
//! let price_type = annotations.element_type(price.handle()).ok_or("no type")?;
//! assert_eq!(price_type.name.as_deref(), Some("decimal"));
//! assert_eq!(price_type.kind, TypeKind::Simple);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Reuse buffers
//!
//! Validation allocates buffers for pattern matching and for `xs:all` groups. A
//! [`ValidationWorkspace`] keeps these buffers between validations, so later validations
//! allocate less. Pass it to [`Schema::validate_with_workspace`] or to the streaming methods
//! that end in `_with_workspace`. A workspace keeps no document data or findings. A workspace
//! serves one validation at a time. See [`ValidationWorkspace`] for an example.
//!
//! # Validate without a document tree
//!
//! [`SchemaForStreaming`] validates a document while it reads the events, without a document
//! tree in memory. It supports a smaller part of XSD than [`Schema`]. Compile it with
//! [`SchemaForStreaming::compile`]. If the schema uses a construct outside this part,
//! compilation returns [`CompilationError::Streaming`] before you read any input. Streaming
//! validation never falls back to document validation.
//!
//! The streaming part covers atomic `string`, `token`, `boolean`, `integer`, `int`, and
//! `decimal` values with their facets. It also covers declared attributes, direct unambiguous
//! sequences, and restricted identity constraints. It does not cover `choice` or `all` groups,
//! wildcards, substitution groups, complex type derivation, list and union types, assertions,
//! or alternatives. Streaming validation produces no type annotations.
//!
//! Choose the input method:
//!
//! - [`SchemaForStreaming::validate_reader`] reads all events from an event reader.
//! - [`SchemaForStreaming::validate_events`] returns an [`EventValidator`] session. You push one event at a time.
//! - [`SchemaForStreaming::byte_validator`] returns a [`ByteValidator`] session (`std`). You push byte chunks as they arrive.
//!
//! A session is a long-lived object that you feed in steps. After the last input, call
//! `finish` to get the report. A session stops at its first error. Use a new session for each
//! document. A session keeps no document tree, but long values, deep nesting, distinct names,
//! and identity constraint keys still use memory. Configure XML parsing limits on your event
//! reader. For bytes, use `SchemaForStreaming::byte_validator_with_options` (`std`). A document
//! type declaration or an unexpanded entity reference stops a session with an error.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::SchemaForStreaming;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="n" type="xs:int"/>
//! </xs:schema>"#;
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
//! let schema = SchemaForStreaming::compile(source)?.into_result()?;
//!
//! let mut reader = StringEventReader::from_str("<n>7</n>");
//! let mut validator = schema.validate_events();
//! while let Some(event) = reader.next_event() {
//!     validator.push(&event?)?;
//! }
//! assert!(validator.finish()?.is_valid());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! With `std`, a [`ByteValidator`] accepts encoded bytes. A chunk can end in the middle of a
//! character or a tag. You can wait for the next chunk between two calls:
//!
//! ```
//! # #[cfg(feature = "std")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::SchemaForStreaming;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="n" type="xs:int"/>
//! </xs:schema>"#;
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
//! let schema = SchemaForStreaming::compile(source)?.into_result()?;
//!
//! let mut validator = schema.byte_validator();
//! validator.push(b"<n>4")?;
//! validator.push(b"2</n>")?;
//! assert!(validator.finish()?.is_valid());
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "std"))]
//! # fn main() {}
//! ```
//!
//! # Infer a schema
//!
//! [`infer()`] drafts schema text from one example document. The draft is a starting point. It
//! does not know your business rules, and it can accept many documents that differ from the
//! example. Review the draft before you use it to validate other data.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::{infer, Schema};
//!
//! let example = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     "<book><title>Dune</title><pages>412</pages></book>",
//! ))?;
//! let xsd = infer(&example)?;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(&xsd))?)?
//!     .into_result()?;
//! assert!(schema.validate(&example)?.is_valid());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Generate Rust code
//!
//! [`generate()`] reads a schema document and returns Rust source text in a [`GeneratedCode`]
//! value. The source defines structs that derive `ToXmlElement` and `FromXmlElement` from the
//! `serialization` module. Only a small part of XSD produces structs. Read
//! [`GeneratedCode::issues`] before you use the source, because the issues list each construct
//! that the code leaves out or represents with loss. [`GeneratedCode::is_complete`] returns
//! `true` when the list is empty. It does not mean that the schema is valid. The generated code
//! does not check XSD rules when it reads XML. A build script usually runs the generator.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::generate;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="book"><xs:complexType><xs:sequence>
//!     <xs:element name="title" type="xs:string"/>
//!     <xs:element name="year" type="xs:long" minOccurs="0"/>
//!   </xs:sequence></xs:complexType></xs:element>
//! </xs:schema>"#;
//! let code = generate(&ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?;
//! assert_eq!(code.type_names, ["Book"]);
//! assert!(code.source.contains("pub year: Option<i64>"));
//! assert!(code.is_complete());
//! # Ok::<(), exemel::Error>(())
//! ```
//!
//! # Handle errors
//!
//! Each stage has its own error type:
//!
//! | Stage | Error type | What it tells you |
//! | --- | --- | --- |
//! | Parse a schema or an instance document | [`Error`] | The parser error kind, the context, and the position |
//! | Compile a schema or answer a request | [`CompilationError`] | Schema diagnostics, a loading error, an exceeded limit, or a navigator error |
//! | Compile for streaming | [`CompilationError::Streaming`] | The schema constructs that streaming validation does not support |
//! | Read the violations in a finished report | [`ValidationErrors`] | The findings, from [`ValidationReport::into_result`] |
//! | Validate when validation cannot finish | [`AssessmentError`] | A parse error, or a limit or an unsupported feature that stopped validation |
//! | Infer, generate, or extract hints | [`Error`] | An input problem. Generation limits appear as [`GenerationIssue`] values instead |
//!
//! A [`CompilationDiagnostic`] gives a message and, when known, the schema location and the
//! path. It has no constraint code and no byte position. A [`ValidationErrorCategory`] is a
//! category for programs, not a W3C constraint name. Use the accessors and categories, not the
//! display text. Each error type implements `core::error::Error`, so `?` converts it into a
//! `Box<dyn Error>`.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::{CompilationError, Schema};
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="order" type="Missing"/>
//! </xs:schema>"#;
//! let result = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?);
//! let Err(error) = result else {
//!     return Err("the schema must not compile".into());
//! };
//! assert!(matches!(error, CompilationError::Schema(_)));
//! assert!(!error.diagnostics().is_empty());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Limits
//!
//! A limit is a configured bound on a resource. Compilation limits protect against large or
//! hostile schemas. [`SchemaOptions`] sets these limits, and [`CompilationResource`] names
//! them in errors:
//!
//! | Limit | Default | Setter |
//! | --- | --- | --- |
//! | Schema documents, including the main document | 256 | [`SchemaOptions::with_max_schema_documents`] |
//! | UTF-8 bytes of all schema documents, including the main document | 32 MiB | [`SchemaOptions::with_max_schema_serialized_bytes`] |
//! | Distinct requested locations | 512 | [`SchemaOptions::with_max_schema_requests`] |
//! | Component expansion work | 1,000,000 units | [`SchemaOptions::with_max_component_expansions`] |
//! | Instructions in all compiled patterns | 1,000,000 | [`SchemaOptions::with_max_regex_instructions`] |
//!
//! The byte limit counts each document as UTF-8 XML text, not the bytes of the original file.
//! Some limits are fixed. Type derivation can be at most 200 levels deep. Groups can be nested
//! at most 100 levels deep. One pattern can compile to at most 100,000 instructions.
//!
//! Validation has a work limit of 10,000,000 units for each document or session. Assertions,
//! alternatives, identity constraints, patterns, and content model searches share it. Change
//! it with [`Schema::with_max_validation_work`] or [`SchemaForStreaming::with_max_validation_work`].
//! A pattern match can also take at most 20,000,000 steps for one value. Document validation
//! stops at 256 levels of nesting, or at 1,024 levels for a plain recursive element. If a
//! validation limit is exceeded, the call returns [`AssessmentError::Processing`]. The result is
//! not a failed assertion or a pattern mismatch. Configure
//! XML parsing limits on the reader with [`ReaderOptions`](crate::stream::ReaderOptions).
//!
//! # Convert reports with serde
//!
//! With the `serde` feature, [`ValidationReport`], [`ValidationErrors`], [`ValidationError`],
//! [`ValidationErrorKind`], and [`ValidationErrorCategory`] implement `serde::Serialize`. A
//! report becomes an object with a `valid` flag and a `findings` list. You can then send the
//! findings as JSON or another serde format.
//!
//! ```
//! # #[cfg(feature = "serde")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="quantity" type="xs:int"/>
//! </xs:schema>"#;
//! let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!     .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>many</quantity>"))?;
//!
//! let json = serde_json::to_value(schema.validate(&order)?)?;
//! assert_eq!(json["valid"], false);
//! assert_eq!(json["findings"][0]["category"], "Value");
//! assert_eq!(json["findings"][0]["path"], "/quantity");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "serde"))]
//! # fn main() {}
//! ```
//!
//! # Threading
//!
//! [`Schema`] and [`SchemaForStreaming`] are `Send + Sync`. Many threads can validate with one
//! compiled schema at the same time. The sessions [`EventValidator`] and [`ByteValidator`] are
//! `Send`, so a session can move to another thread between two pushes. A
//! [`ValidationWorkspace`] serves one validation at a time.
//!
//! ```
//! use std::sync::Arc;
//! use std::thread;
//!
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::stream::adapters::StringEventReader;
//! use exemel::xsd::Schema;
//!
//! let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
//!   <xs:element name="quantity" type="xs:int"/>
//! </xs:schema>"#;
//! let schema = Arc::new(
//!     Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
//!         .into_result()?,
//! );
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>5</quantity>"))?;
//! let worker = {
//!     let schema = Arc::clone(&schema);
//!     thread::spawn(move || schema.validate(&order).map(|report| report.is_valid()))
//! };
//! let valid = worker.join().map_err(|_| "the worker panicked")??;
//! assert!(valid);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Main types
//!
//! - [`Schema`] is a compiled schema for document validation.
//! - [`SchemaForStreaming`] is a compiled schema for validation without a document tree.
//! - [`SchemaOptions`] holds the schema version, the pattern rules, the hints, and the compilation limits.
//! - [`ValidationReport`] is the result of a finished validation.
//! - [`ValidationError`] is one finding, and [`ValidationErrors`] is a list of findings.
//! - [`Psvi`] holds the type annotations of a valid document.
//! - [`EventValidator`] and [`ByteValidator`] are streaming sessions.
//! - [`CompilationError`] and [`AssessmentError`] report compilation and validation failures.
//! - [`GeneratedCode`] holds the result of [`generate()`].
//!
//! [`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument
//! [`Navigator::base_uri`]: crate::dom::Navigator::base_uri
//! [`CompilationStep`]: crate::compile::CompilationStep
//! [`CompilationStep::Document`]: crate::compile::CompilationStep::Document
//! [`CompilationStep::into_result`]: crate::compile::CompilationStep::into_result
//! [`DocumentRequest`]: crate::compile::DocumentRequest
//! [`DocumentRequest::location`]: crate::compile::DocumentRequest::location
//! [`DocumentRequest::provide`]: crate::compile::DocumentRequest::provide
//! [`DocumentRequest::unavailable`]: crate::compile::DocumentRequest::unavailable
//! [`DocumentRequest::fail`]: crate::compile::DocumentRequest::fail
//! [`CompilationDiagnostic`]: crate::compile::CompilationDiagnostic
//! [`Error`]: crate::Error
//! [navigator]: crate::dom::Navigator
#![cfg_attr(feature = "std", doc = "[`ByteValidator`]: crate::xsd::ByteValidator")]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`ByteValidator`]: #validate-without-a-document-tree"
)]
#![cfg_attr(
    feature = "std",
    doc = "[`SchemaForStreaming::byte_validator`]: crate::xsd::SchemaForStreaming::byte_validator"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = "[`SchemaForStreaming::byte_validator`]: #validate-without-a-document-tree"
)]

extern crate alloc;

#[cfg(any(feature = "std", test))]
extern crate std;

mod assessment_error;
#[cfg(feature = "std")]
mod byte_validator;
mod compilation_error;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "lexical conversion helpers remain internal for schema support"
    )
)]
pub(crate) mod convert;
mod event_validator;
mod generate;
mod infer;
mod namespaces;
mod schema;
mod schema_compiler;
mod schema_for_streaming;
mod schema_hint;
mod schema_options;
mod schema_size;
#[cfg(test)]
mod schema_size_mutation_provider;
mod validate;
mod validation_report;
mod validation_workspace;
#[cfg(test)]
use crate::Error as TestErrorSource;
#[doc(inline)]
pub use validation_report::ValidationReport;
#[cfg(test)]
#[path = "../../tests/xsd/support/error.rs"]
#[expect(
    clippy::panic,
    reason = "an unexpected assessment error fails the test"
)]
mod test_xsd_error;
#[doc(inline)]
pub use assessment_error::AssessmentError;
#[cfg(feature = "std")]
#[doc(inline)]
pub use byte_validator::ByteValidator;
#[doc(inline)]
pub use compilation_error::{CompilationError, CompilationResource};
#[doc(inline)]
pub use event_validator::EventValidator;
#[doc(inline)]
pub use generate::{GeneratedCode, GenerationIssue, GenerationIssueKind, generate};
#[doc(inline)]
pub use infer::infer;
use namespaces::{XSD_NS, XSI_NS};
#[doc(inline)]
pub use schema::Schema;
#[doc(inline)]
pub use schema_for_streaming::SchemaForStreaming;
#[doc(inline)]
pub use schema_hint::{SchemaHint, extract_hints_from_document};
#[doc(inline)]
pub use schema_options::{RegexProfile, SchemaOptions, SchemaVersion, UnknownBlockPolicy};
#[doc(inline)]
pub use validate::{
    Psvi, TypeInfo, TypeKind, ValidationError, ValidationErrorCategory, ValidationErrorKind,
    ValidationErrors,
};
#[doc(inline)]
pub use validation_workspace::ValidationWorkspace;

#[cfg(test)]
mod schema_compiler_tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::dom::{NodeSource, ReadOnlyDocument as Document};
    use crate::stream::adapters::StringEventReader;
    use crate::{CompilationStep, DocumentRequest, Error, Position};
    use alloc::borrow::Cow;
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::{format, string::ToString, vec, vec::Vec};
    use core::cell::{Cell, RefCell};
    use core::cmp;
    use core::error;
    use core::ptr;
    use core::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(feature = "std")]
    use std::io;

    fn request(
        step: CompilationStep<crate::xsd::Schema, crate::xsd::CompilationError>,
    ) -> DocumentRequest<
        'static,
        CompilationStep<crate::xsd::Schema, crate::xsd::CompilationError>,
        CompilationError,
    > {
        match step {
            CompilationStep::Document(request) => request,
            CompilationStep::Complete(_) => panic!("expected a schema document request"),
        }
    }

    struct ObservedNavigator {
        document: Document,
        reads: Arc<AtomicUsize>,
        drops: Arc<AtomicUsize>,
    }

    impl Drop for ObservedNavigator {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    macro_rules! forward_navigation {
    ($(fn $name:ident => $read:ident(&self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) -> $ret {
            self.document.$read($($arg),*)
        })*
    };
}

    impl crate::dom::NodeStorage for ObservedNavigator {
        fn local_len(&self) -> usize {
            self.document.storage_len()
        }
        #[cfg(all(test, feature = "readwrite-dom"))]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.document.storage_same_node(a, b)
        }
        fn local_resolve(
            &self,
            handle: crate::dom::NodeHandle,
        ) -> Result<usize, crate::dom::NodeAccessError> {
            self.document.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> crate::dom::NodeHandle {
            self.document.storage_handle(position)
        }

        forward_navigation! {
            fn local_root => storage_root(&self) -> usize;
            fn local_kind => storage_kind(&self, node: usize) -> crate::NodeKind;
            fn local_parent => storage_parent(&self, node: usize) -> Option<usize>;
            fn local_first_child => storage_first_child(&self, node: usize) -> Option<usize>;
            fn local_next_sibling => storage_next_sibling(&self, node: usize) -> Option<usize>;
            fn local_prev_sibling => storage_prev_sibling(&self, node: usize) -> Option<usize>;
            fn local_first_attribute => storage_first_attribute(&self, node: usize) -> Option<usize>;
            fn local_next_attribute => storage_next_attribute(&self, node: usize) -> Option<usize>;
            fn local_first_namespace => storage_first_namespace(&self, node: usize) -> Option<usize>;
            fn local_next_namespace => storage_next_namespace(&self, node: usize) -> Option<usize>;
            fn local_document_order => storage_document_order(&self, left: usize, right: usize) -> cmp::Ordering;
            fn local_qname => storage_qname(&self, node: usize) -> Option<crate::QName>;
            fn local_string_value => storage_string_value(&self, node: usize) -> Cow<'_, str>;
            fn local_interner => interner(&self) -> &crate::Interner;
            fn local_pi_target => storage_pi_target(&self, node: usize) -> Option<&str>;
            fn local_namespace_node_name => storage_namespace_node_name(&self, node: usize) -> Option<&str>;
            fn local_namespace_binding => storage_namespace_binding(&self, node: usize) -> Option<(Option<crate::Atom>, crate::Atom)>;
        }

        fn local_expanded_name(&self, c: usize) -> Option<crate::ExpandedName> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            crate::dom::NodeSource::storage_expanded_name(&self.document, c)
        }
    }

    fn observed(xml: &str) -> (ObservedNavigator, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let reads = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        (
            ObservedNavigator {
                document: Document::parse(StringEventReader::from_str(xml)).unwrap(),
                reads: Arc::clone(&reads),
                drops: Arc::clone(&drops),
            },
            reads,
            drops,
        )
    }

    #[test]
    fn compilation_reads_and_owns_original_main_and_referenced_navigators() {
        let (main, main_reads, main_drops) = observed(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             targetNamespace="urn:owned" elementFormDefault="qualified">
             <xs:include schemaLocation="child.xsd"/>
         </xs:schema>"#,
        );
        let (child, child_reads, child_drops) = observed(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
             <xs:element name="item" type="Later"/>
             <xs:simpleType name="Later"><xs:restriction base="xs:int">
                 <xs:minInclusive value="2"/>
             </xs:restriction></xs:simpleType>
         </xs:schema>"#,
        );
        let compiler = Schema::compile(main).unwrap();
        assert_eq!(main_drops.load(Ordering::SeqCst), 0);
        let request = request(compiler);
        assert_eq!(request.location(), "child.xsd");
        main_reads.store(0, Ordering::SeqCst);
        child_reads.store(0, Ordering::SeqCst);
        let compiler = request.provide(child).unwrap();
        let schema = compiler.into_result().unwrap();
        assert!(main_reads.load(Ordering::SeqCst) > 0);
        assert!(child_reads.load(Ordering::SeqCst) > 0);
        assert_eq!(main_drops.load(Ordering::SeqCst), 1);
        assert_eq!(child_drops.load(Ordering::SeqCst), 1);
        schema
            .validate(
                &Document::parse(StringEventReader::from_str(
                    r#"<item xmlns="urn:owned">2</item>"#,
                ))
                .unwrap(),
            )
            .expect("assessment completed")
            .into_result()
            .unwrap();
        assert!(
            schema
                .validate(
                    &Document::parse(StringEventReader::from_str(
                        r#"<item xmlns="urn:owned">1</item>"#
                    ))
                    .unwrap()
                )
                .expect("assessment completed")
                .into_result()
                .is_err()
        );
    }

    #[test]
    fn dropping_an_unfinished_step_releases_its_original_navigator() {
        let (main, _, drops) = observed(MAIN);
        let compiler = Schema::compile(main).unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        drop(compiler);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn outstanding_request_owns_main_and_referenced_navigators_until_drop() {
        let (main, _, main_drops) = observed(MAIN);
        let (child, _, child_drops) = observed(A);
        let compiler = Schema::compile(main).unwrap();
        let first = request(compiler);
        assert_eq!(first.location(), "a.xsd");
        let compiler = first.provide(child).unwrap();
        let outstanding = request(compiler);
        assert_eq!(outstanding.location(), "missing.xsd");
        assert_eq!(main_drops.load(Ordering::SeqCst), 0);
        assert_eq!(child_drops.load(Ordering::SeqCst), 0);
        drop(outstanding);
        assert_eq!(main_drops.load(Ordering::SeqCst), 1);
        assert_eq!(child_drops.load(Ordering::SeqCst), 1);
    }

    const MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:include schemaLocation="a.xsd"/>
    <xs:include schemaLocation="a.xsd"/>
    <xs:include schemaLocation="missing.xsd"/>
</xs:schema>"#;
    const A: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:include schemaLocation="a.xsd"/>
    <xs:include schemaLocation="nested.xsd"/>
</xs:schema>"#;
    const NESTED: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="item" type="xs:int"/>
</xs:schema>"#;

    #[test]
    fn loading_error_source_is_the_unchanged_original_error() {
        use core::error::Error as _;
        let position = Position::new(91, 4, 12);
        let pending = request(
            Schema::compile(Document::parse(StringEventReader::from_str(MAIN)).unwrap()).unwrap(),
        );
        let failure = pending
            .fail(Error::invalid_encoding(position).with_context("original context"))
            .unwrap_err();
        let CompilationError::Loading { location, error } = &failure else {
            panic!("expected a loading failure");
        };
        assert_eq!(location.as_deref(), Some("a.xsd"));
        assert!(error.is_invalid_encoding());
        assert_eq!(error.position(), position);
        assert_eq!(error.context(), Some("original context"));
        let source = failure.source().unwrap().downcast_ref::<Error>().unwrap();
        assert!(ptr::eq(source, error));
        assert!(!failure.to_string().contains("original context"));
    }

    #[test]
    fn resolver_error_text_does_not_reclassify_a_loading_failure() {
        let pending = request(
            Schema::compile(Document::parse(StringEventReader::from_str(MAIN)).unwrap()).unwrap(),
        );
        let failure = pending
            .fail(Error::well_formedness(Position::START).with_context(
                "cumulative schema limit exceeded; unsupported feature; invalid schema",
            ))
            .unwrap_err();
        assert!(matches!(
            failure,
            CompilationError::Loading { error, .. } if error.is_well_formedness()
        ));
    }

    #[cfg(feature = "std")]
    #[test]
    fn loading_error_preserves_io_kind_and_main_conversion_preserves_position() {
        use core::error::Error as _;
        let position = Position::new(18, 2, 7);
        let original = Error::io(
            position,
            &io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        )
        .with_context("caller context");
        let failure = CompilationError::from(original);
        let CompilationError::Loading { location, error } = &failure else {
            panic!("expected a loading failure");
        };
        assert_eq!(location, &None);
        assert_eq!(error.position(), position);
        assert_eq!(error.io_error_kind(), Some(io::ErrorKind::PermissionDenied));
        assert_eq!(error.context(), Some("caller context"));
        assert!(failure.source().unwrap().is::<Error>());
    }

    #[test]
    fn schema_diagnostics_keep_boundaries_and_only_known_source_context() {
        use core::error::Error as _;
        let error =
            Schema::compile(Document::parse(StringEventReader::from_str("<wrong/>")).unwrap())
                .unwrap_err();
        let CompilationError::Schema(diagnostics) = &error else {
            panic!("expected a schema defect");
        };
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message(), "schema root is not xs:schema");
        assert_eq!(diagnostics[0].path(), Some("/wrong[1]"));
        assert_eq!(diagnostics[0].location(), None);
        assert!(error.source().is_none());

        let error = Schema::compile(
            Document::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:element name="a" type="MissingA"/>
                <xs:element name="b" type="MissingB"/>
            </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap_err();
        let CompilationError::Schema(diagnostics) = error else {
            panic!("expected schema defects");
        };
        assert!(diagnostics.len() >= 4);
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.location().is_none())
        );
        for (name, index) in [("MissingA", 1), ("MissingB", 2)] {
            let contextual = diagnostics
                .iter()
                .find(|diagnostic| {
                    diagnostic.message() == format!("type reference {name:?} could not be resolved")
                })
                .expect("bound-reference diagnostics retain the known declaring node");
            let path = format!(
                "/Q{{http://www.w3.org/2001/XMLSchema}}schema[1]/Q{{http://www.w3.org/2001/XMLSchema}}element[{index}]"
            );
            assert_eq!(contextual.path(), Some(path.as_str()));
            let context_free = diagnostics
                .iter()
                .find(|diagnostic| diagnostic.message() == format!("type {name:?} is not defined"))
                .expect("context-free diagnostics remain separate");
            assert_eq!(context_free.path(), None);
        }
    }

    #[test]
    fn referenced_import_diagnostics_have_the_emitting_document_and_element_path() {
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="child.xsd"/>
    </xs:schema>"#;
        let child = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:import namespace=""/>
        <xs:import namespace=""/>
    </xs:schema>"#;
        let error = request(
            Schema::compile(Document::parse(StringEventReader::from_str(main)).unwrap()).unwrap(),
        )
        .provide(Document::parse(StringEventReader::from_str(child)).unwrap())
        .unwrap_err();
        let CompilationError::Schema(diagnostics) = error else {
            panic!("expected schema defects");
        };
        assert_eq!(diagnostics.len(), 2);
        for (index, diagnostic) in diagnostics.iter().enumerate() {
            assert_eq!(diagnostic.location(), Some("child.xsd"));
            assert_eq!(
                diagnostic.path(),
                Some(
                    format!("/Q{{{XSD_NS}}}schema[1]/Q{{{XSD_NS}}}import[{}]", index + 1).as_str()
                )
            );
        }
    }

    #[test]
    fn referenced_non_schema_diagnostic_identifies_the_supplied_document_root() {
        let pending = request(
            Schema::compile(Document::parse(StringEventReader::from_str(MAIN)).unwrap()).unwrap(),
        );
        let step = pending
            .provide(Document::parse(StringEventReader::from_str("<invalid/>")).unwrap())
            .unwrap();
        let pending = request(step);
        let error = pending.unavailable().unwrap_err();
        let CompilationError::Schema(diagnostics) = error else {
            panic!("expected schema defects");
        };
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic.location() == Some("a.xsd") && diagnostic.path() == Some("/invalid[1]")
        }));
    }

    #[test]
    fn compilation_limits_report_exact_budgets_and_boundaries() {
        use core::error::Error as _;
        let error = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(NESTED)).unwrap(),
            SchemaOptions::default().with_max_schema_documents(0),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaDocuments,
                limit: 0,
                location: None
            }
        ));
        assert!(error.source().is_none());

        let bytes = Document::parse(StringEventReader::from_str(NESTED))
            .unwrap()
            .to_xml_string()
            .unwrap()
            .len();
        let _ = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(NESTED)).unwrap(),
            SchemaOptions::default().with_max_schema_serialized_bytes(bytes),
        )
        .unwrap();
        let error = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(NESTED)).unwrap(),
            SchemaOptions::default().with_max_schema_serialized_bytes(bytes - 1),
        )
        .unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::SchemaSerializedBytes, limit, location: None
    } if limit == bytes - 1));

        let main_bytes = Document::parse(StringEventReader::from_str(MAIN))
            .unwrap()
            .to_xml_string()
            .unwrap()
            .len();
        let error = request(
            Schema::compile_with_options(
                Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
                SchemaOptions::default().with_max_schema_serialized_bytes(main_bytes + bytes - 1),
            )
            .unwrap(),
        )
        .provide(Document::parse(StringEventReader::from_str(NESTED)).unwrap())
        .unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::SchemaSerializedBytes, limit, ref location
    } if limit == main_bytes + bytes - 1 && location.as_deref() == Some("a.xsd")));

        let error = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
            SchemaOptions::default().with_max_schema_requests(0),
        )
        .unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit {
        resource: CompilationResource::SchemaRequests, limit: 0, ref location
    } if location.as_deref() == Some("a.xsd")));
    }

    #[test]
    fn navigator_error_is_exposed_as_an_error_source() {
        use core::error::Error as _;
        let error = CompilationError::Navigator {
            location: Some("child.xsd".into()),
            error: crate::Error::well_formedness(crate::Position::START)
                .with_context("invalid navigator"),
        };
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        assert!(
            error
                .source()
                .unwrap()
                .to_string()
                .contains("invalid navigator")
        );
        assert!(error.source().unwrap().is::<crate::Error>());
        assert!(error.to_string().contains("child.xsd"));
    }

    #[test]
    fn unbounded_schema_byte_limit_accepts_the_main_document() {
        let step = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(NESTED)).unwrap(),
            SchemaOptions::default().with_max_schema_serialized_bytes(usize::MAX),
        )
        .unwrap();
        step.into_result()
            .unwrap()
            .validate(&Document::parse(StringEventReader::from_str("<item>3</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    trait TestAnswer {
        fn into_document(self) -> crate::Result<Option<Document>>;
    }

    impl TestAnswer for Option<String> {
        fn into_document(self) -> crate::Result<Option<Document>> {
            self.map(|text| Document::parse(StringEventReader::from_str(&text)))
                .transpose()
        }
    }

    impl TestAnswer for crate::Result<Option<String>> {
        fn into_document(self) -> crate::Result<Option<Document>> {
            self?.into_document()
        }
    }

    fn compile_str<R: TestAnswer>(
        input: &str,
        resolver: impl Fn(&str) -> R,
    ) -> Result<Schema, CompilationError> {
        compile_str_with_options(input, resolver, &SchemaOptions::default())
    }

    fn compile_str_with_options<R: TestAnswer>(
        input: &str,
        resolver: impl Fn(&str) -> R,
        options: &SchemaOptions,
    ) -> Result<Schema, CompilationError> {
        let mut compiler = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(input))
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?;
        loop {
            match compiler {
                CompilationStep::Document(request) => {
                    let answer = resolver(request.location()).into_document();
                    compiler = match answer {
                        Ok(Some(doc)) => request.provide(doc),
                        Ok(None) => request.unavailable(),
                        Err(error) => request.fail(error),
                    }?;
                }
                CompilationStep::Complete(schema) => return Ok(schema),
            }
        }
    }

    #[test]
    fn resolver_resumes_nested_discovery_and_caches_duplicates_and_cycles() {
        let resolver = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
            SchemaOptions::default(),
        )
        .unwrap();
        let first = request(resolver);
        assert_eq!(first.location(), "a.xsd");
        let resolver = first
            .provide(Document::parse(StringEventReader::from_str(A)).unwrap())
            .unwrap();
        let missing = request(resolver);
        assert_eq!(missing.location(), "missing.xsd");
        let resolver = missing.unavailable().unwrap();
        let nested = request(resolver);
        assert_eq!(nested.location(), "nested.xsd");
        let resolver = nested
            .provide(Document::parse(StringEventReader::from_str(NESTED)).unwrap())
            .unwrap();
        resolver
            .into_result()
            .unwrap()
            .validate(&Document::parse(StringEventReader::from_str("<item>3</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn missing_import_is_unavailable_not_a_loading_failure() {
        let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:import namespace="urn:elsewhere" schemaLocation="absent.xsd"/>
        <xs:element name="item" type="xs:string"/>
    </xs:schema>"#;
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(main)).unwrap(),
            SchemaOptions::default(),
        )
        .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "absent.xsd");
        let compiler = pending.unavailable().unwrap();
        compiler
            .into_result()
            .unwrap()
            .validate(&Document::parse(StringEventReader::from_str("<item>ok</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
        compile_str(main, |_| None).unwrap();
    }

    #[test]
    fn synchronous_and_push_resolvers_preserve_missing_and_surface_failures() {
        let called = RefCell::new(Vec::new());
        let schema = compile_str(MAIN, |location| {
            called.borrow_mut().push(location.to_string());
            Ok(match location {
                "a.xsd" => Some(A.to_string()),
                "nested.xsd" => Some(NESTED.to_string()),
                _ => None,
            })
        })
        .unwrap();
        assert_eq!(*called.borrow(), vec!["a.xsd", "missing.xsd", "nested.xsd"]);
        schema
            .validate(&Document::parse(StringEventReader::from_str("<item>5</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();

        let failure = || {
            Err::<Option<String>, Error>(
                Error::invalid_encoding(Position::START).with_context("load failed"),
            )
        };
        let error = compile_str(MAIN, |_| failure()).unwrap_err();
        assert!(
            matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
        );
        assert!(error.to_string().contains("a.xsd"));
        assert!(
            error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("load failed")
        );
        let error =
            compile_str_with_options(MAIN, |_| failure(), &SchemaOptions::default()).unwrap_err();
        assert!(
            matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
        );
        assert!(error.to_string().contains("a.xsd"));

        let push = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
            SchemaOptions::default(),
        )
        .unwrap();
        let pending = request(push);
        assert_eq!(pending.location(), "a.xsd");
        let error = pending.fail(failure().unwrap_err()).unwrap_err();
        assert!(
            matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
        );
        assert!(error.to_string().contains("a.xsd"));
        assert!(
            error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("load failed")
        );
    }

    #[test]
    fn failed_request_preserves_original_error_context_and_releases_all_navigators() {
        let (main, _, main_drops) = observed(MAIN);
        let (child, _, child_drops) = observed(A);
        let compiler = Schema::compile(main).unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "a.xsd");
        let pending = request(pending.provide(child).unwrap());
        assert_eq!(pending.location(), "missing.xsd");
        let error = pending
            .fail(Error::invalid_encoding(Position::START).with_context("original failure"))
            .unwrap_err();
        assert_eq!(main_drops.load(Ordering::SeqCst), 1);
        assert_eq!(child_drops.load(Ordering::SeqCst), 1);
        assert!(
            matches!(error, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
        );
        let message = error.to_string();
        assert!(message.contains("missing.xsd"), "{message}");
        let cause = error::Error::source(&error).unwrap().to_string();
        assert!(cause.contains("original failure"), "{cause}");
    }

    #[test]
    fn initial_request_limit_failure_preserves_context() {
        let (main, _, drops) = observed(MAIN);
        let error = Schema::compile_with_options(
            main,
            SchemaOptions::default().with_max_schema_requests(0),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaRequests,
                limit: 0,
                ..
            }
        ));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn provide_limit_error_releases_the_main_and_supplied_navigators() {
        let (main, _, main_drops) = observed(MAIN);
        let (child, _, child_drops) = observed(A);
        let compiler = Schema::compile_with_options(
            main,
            SchemaOptions::default().with_max_schema_documents(1),
        )
        .unwrap();
        let error = request(compiler).provide(child).unwrap_err();
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::SchemaDocuments,
                limit: 1,
                ..
            }
        ));
        assert_eq!(main_drops.load(Ordering::SeqCst), 1);
        assert_eq!(child_drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unavailable_does_not_consume_a_document_budget() {
        let (main, _, drops) = observed(MAIN);
        let compiler = Schema::compile_with_options(
            main,
            SchemaOptions::default()
                .with_max_schema_documents(1)
                .with_max_schema_requests(2),
        )
        .unwrap();
        let first = request(compiler);
        assert_eq!(first.location(), "a.xsd");
        let compiler = first.unavailable().unwrap();
        let missing = request(compiler);
        assert_eq!(missing.location(), "missing.xsd");
        let compiler = missing.unavailable().unwrap();
        assert!(matches!(compiler, CompilationStep::Complete(_)));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unavailable_reports_final_dependent_schema_errors_and_drops_navigator() {
        let (main, _, drops) = observed(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="types.xsd"/>
            <xs:element name="item" type="Missing"/>
        </xs:schema>"#,
        );
        let compiler = Schema::compile(main).unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "types.xsd");
        let error = pending.unavailable().unwrap_err();
        assert!(matches!(error, CompilationError::Schema(_)));
        assert!(error.to_string().contains("Missing"));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn resolver_validates_main_document_before_resolution() {
        let invalid = Document::parse(StringEventReader::from_str("<invalid/>")).unwrap();
        Schema::compile_with_options(invalid, SchemaOptions::default()).unwrap_err();
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
            SchemaOptions::default(),
        )
        .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "a.xsd");
        let compiler = pending
            .provide(Document::parse(StringEventReader::from_str(A)).unwrap())
            .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "missing.xsd");
        let compiler = pending.unavailable().unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "nested.xsd");
        let compiler = pending
            .provide(Document::parse(StringEventReader::from_str(NESTED)).unwrap())
            .unwrap();
        compiler
            .into_result()
            .unwrap()
            .validate(&Document::parse(StringEventReader::from_str("<item>1</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn resolver_debug_and_automatic_completion_are_explicit() {
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(NESTED)).unwrap(),
            SchemaOptions::default(),
        )
        .unwrap();
        let debug = format!("{compiler:?}");
        assert!(debug.contains("Complete"), "{debug}");
        let CompilationStep::Complete(schema) = compiler else {
            panic!("a schema without references must complete automatically");
        };
        schema
            .validate(&Document::parse(StringEventReader::from_str("<item>2</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn instance_hints_require_explicit_supply_and_report_resolver_failure() {
        let root = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:root"/>"#;
        let instance = r#"<item xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:noNamespaceSchemaLocation="untrusted.xsd">5</item>"#;
        let called = Cell::new(0);
        let failure = |_: &str| {
            called.set(called.get() + 1);
            Err::<Option<String>, Error>(Error::invalid_encoding(Position::START))
        };
        let ignored = compile_str(root, failure)
            .unwrap()
            .validate(&Document::parse(StringEventReader::from_str(instance)).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap_err();
        assert_eq!(called.get(), 0);
        assert!(!ignored.is_empty());

        let followed = compile_str_with_options(
            root,
            |loc| {
                assert_eq!(loc, "untrusted.xsd");
                Err::<Option<String>, Error>(Error::invalid_encoding(Position::START))
            },
            &SchemaOptions::default().with_hints(
                extract_hints_from_document(
                    &crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(instance))
                        .unwrap(),
                )
                .unwrap(),
            ),
        )
        .unwrap_err();
        assert!(
            matches!(followed, CompilationError::Loading { ref error, .. } if error.is_invalid_encoding())
        );
        assert!(followed.to_string().contains("untrusted.xsd"));
    }

    #[test]
    fn resolver_requests_hints_only_after_nested_schema_references() {
        let hints = vec![SchemaHint {
            namespace: Some("urn:hint".to_string()),
            location: "hint.xsd".to_string(),
        }];
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(MAIN)).unwrap(),
            SchemaOptions::default().with_hints(hints),
        )
        .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "a.xsd");
        let compiler = pending
            .provide(Document::parse(StringEventReader::from_str(A)).unwrap())
            .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "missing.xsd");
        let compiler = pending.unavailable().unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "nested.xsd");
        let compiler = pending
            .provide(Document::parse(StringEventReader::from_str(NESTED)).unwrap())
            .unwrap();
        let pending = request(compiler);
        assert_eq!(pending.location(), "hint.xsd");
        let compiler = pending.provide(Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:hint">
            <xs:element name="hinted" type="xs:int"/></xs:schema>"#))
        .unwrap()).unwrap();
        compiler
            .into_result()
            .unwrap()
            .validate(
                &Document::parse(StringEventReader::from_str(
                    r#"<hinted xmlns="urn:hint">5</hinted>"#,
                ))
                .unwrap(),
            )
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn synchronous_compilation_skips_covered_and_duplicate_hint_locations() {
        let root = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:root">
        <xs:import namespace="urn:owned" schemaLocation="owned.xsd"/></xs:schema>"#;
        let hints = vec![
            SchemaHint {
                namespace: Some("urn:owned".to_string()),
                location: "shadow.xsd".to_string(),
            },
            SchemaHint {
                namespace: Some("urn:hint".to_string()),
                location: "hint.xsd".to_string(),
            },
            SchemaHint {
                namespace: Some("urn:hint".to_string()),
                location: "hint.xsd".to_string(),
            },
        ];
        let requested = RefCell::new(Vec::new());
        let schema = compile_str_with_options(
            root,
            |location| {
                requested.borrow_mut().push(location.to_string());
                Some(
                    match location {
                        "owned.xsd" => {
                            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    targetNamespace="urn:owned"/>"#
                        }
                        "hint.xsd" => {
                            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    targetNamespace="urn:hint"><xs:element name="item" type="xs:int"/></xs:schema>"#
                        }
                        _ => panic!("unexpected schema location {location}"),
                    }
                    .to_string(),
                )
            },
            &SchemaOptions::default().with_hints(hints),
        )
        .unwrap();
        assert_eq!(*requested.borrow(), vec!["owned.xsd", "hint.xsd"]);
        schema
            .validate(
                &Document::parse(StringEventReader::from_str(
                    r#"<item xmlns="urn:hint">12</item>"#,
                ))
                .unwrap(),
            )
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn compile_requests_uncovered_hints_and_completes_when_hints_are_covered() {
        let root = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:root"/>"#;
        let hints = vec![SchemaHint {
            namespace: Some("urn:hint".to_string()),
            location: "hint.xsd".to_string(),
        }];
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(root)).unwrap(),
            SchemaOptions::default().with_hints(hints),
        )
        .unwrap();
        assert_eq!(request(compiler).location(), "hint.xsd");

        let covered = vec![SchemaHint {
            namespace: Some("urn:root".to_string()),
            location: "unused.xsd".to_string(),
        }];
        let compiler = Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(root)).unwrap(),
            SchemaOptions::default().with_hints(covered),
        )
        .unwrap();
        assert!(matches!(compiler, CompilationStep::Complete(_)));
    }

    #[test]
    fn no_reference_compilation_reads_and_releases_the_owned_navigator() {
        let (document, reads, drops) = observed(NESTED);
        let step = Schema::compile(document).unwrap();
        assert!(reads.load(Ordering::SeqCst) > 0);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        let CompilationStep::Complete(schema) = step else {
            panic!("a schema without references must compile in its initial call");
        };
        schema
            .validate(&Document::parse(StringEventReader::from_str("<item>7</item>")).unwrap())
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }

    #[test]
    fn final_provide_reports_schema_errors_and_releases_all_owned_navigators() {
        let (main, _, main_drops) = observed(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:include schemaLocation="child.xsd"/>
        </xs:schema>"#,
        );
        let (child, _, child_drops) = observed(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="item" type="Missing"/>
        </xs:schema>"#,
        );
        let pending = request(Schema::compile(main).unwrap());
        let error = pending.provide(child).unwrap_err();
        assert!(matches!(error, CompilationError::Schema(_)));
        assert!(error.to_string().contains("Missing"));
        assert_eq!(main_drops.load(Ordering::SeqCst), 1);
        assert_eq!(child_drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unavailable_response_reports_the_next_request_limit_and_releases_state() {
        let (main, _, drops) = observed(MAIN);
        let pending = request(
            Schema::compile_with_options(
                main,
                SchemaOptions::default().with_max_schema_requests(1),
            )
            .unwrap(),
        );
        assert_eq!(pending.location(), "a.xsd");
        let error = pending.unavailable().unwrap_err();
        assert!(error.to_string().contains("request limit"));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn nested_responses_complete_at_exact_document_and_request_limits() {
        for (documents, requests, succeeds) in [(3, 3, true), (2, 3, false), (3, 2, false)] {
            let (main, _, main_drops) = observed(MAIN);
            let (child, _, child_drops) = observed(A);
            let pending = request(
                Schema::compile_with_options(
                    main,
                    SchemaOptions::default()
                        .with_max_schema_documents(documents)
                        .with_max_schema_requests(requests),
                )
                .unwrap(),
            );
            let pending = request(pending.provide(child).unwrap());
            let next = pending.unavailable();
            if requests == 2 {
                assert!(next.unwrap_err().to_string().contains("request limit"));
            } else {
                let pending = request(next.unwrap());
                assert_eq!(pending.location(), "nested.xsd");
                let (leaf, _, leaf_drops) = observed(NESTED);
                let answer = pending.provide(leaf);
                assert_eq!(answer.is_ok(), succeeds);
                if succeeds {
                    let CompilationStep::Complete(schema) = answer.unwrap() else {
                        panic!("the final answer must directly compile the schema");
                    };
                    schema
                        .validate(
                            &Document::parse(StringEventReader::from_str("<item>9</item>"))
                                .unwrap(),
                        )
                        .expect("assessment completed")
                        .into_result()
                        .unwrap();
                } else {
                    assert!(
                        answer
                            .unwrap_err()
                            .to_string()
                            .contains("cumulative schema limit")
                    );
                }
                assert_eq!(leaf_drops.load(Ordering::SeqCst), 1);
            }
            assert_eq!(main_drops.load(Ordering::SeqCst), 1);
            assert_eq!(child_drops.load(Ordering::SeqCst), 1);
        }
    }
    #[test]
    fn diagnostic_construction_and_borrowed_accessors() {
        use alloc::string::String;

        let diagnostic =
            crate::compile::CompilationDiagnostic::new(String::from("invalid declaration"));
        assert_eq!(diagnostic.message(), "invalid declaration");
        assert_eq!(diagnostic.location(), None);
        assert_eq!(diagnostic.path(), None);
        let diagnostic = diagnostic
            .with_location(String::from("child.xsd"))
            .with_path("/element[1]");
        assert_eq!(diagnostic.location(), Some("child.xsd"));
        assert_eq!(diagnostic.path(), Some("/element[1]"));
        assert_eq!(diagnostic.message(), "invalid declaration");
        assert_eq!(
            diagnostic.to_string(),
            "\"child.xsd\": /element[1]: invalid declaration"
        );
    }
}
