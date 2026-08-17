//! Validate XML documents with ISO Schematron rules.
//!
//! Schematron is a rule language for XML. A Schematron schema holds patterns (named groups of
//! rules). A rule selects nodes with an `XPath` context and runs `XPath` tests on each node.
//! An `<assert>` test states a fact that must be true. A `<report>` test states a fact that
//! the schema reports when it is true. This module compiles such a schema and validates
//! documents against it.
//!
//! The module uses three terms:
//!
//! - An instance is the XML document that you validate.
//! - A finding is a failed `<assert>` or a triggered `<report>`.
//! - An auxiliary document is extra XML that a rule reads during validation.
//!
//! [`Schematron`] is a compiled schema, and [`DocValidator`] is one validation of a document.
//! [`ValidationReport`] is a list of findings. [`SchematronForStreaming`] is a compiled schema
//! for input without a document tree. The compiler and the validators never read files or
//! open network connections. You parse every schema and instance yourself, and you answer a
//! request when the library needs another document.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{Schematron, ValidationItem, ValidationReport};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema><pattern><rule context="order">
//!          <assert test="@id">An order needs an id.</assert>
//!        </rule></pattern></schema>"#,
//! ))?)?
//! .into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//! let mut report = ValidationReport::default();
//! for item in schema.validate(&order) {
//!     match item? {
//!         ValidationItem::Message(message) => report.extend([message]),
//!         ValidationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert!(!report.is_valid());
//! assert_eq!(report.messages().next().ok_or("one finding")?.text(), "An order needs an id.");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Compile a schema
//!
//! Parse the schema into a [`ReadOnlyDocument`](crate::dom::ReadOnlyDocument) or another
//! [`Navigator`](crate::dom::Navigator), and pass it to [`Schematron::compile`]. The compiler
//! takes ownership of the document. The root element must be `<schema>` in the ISO namespace
//! (`http://purl.oclc.org/dsdl/schematron`), the older `http://www.ascc.net/xml/schematron`
//! namespace, or no namespace. The `queryBinding` attribute, if present, must be `xpath` or
//! `xslt`, because both of these use `XPath` 1.0.
//!
//! Compilation follows the shared [compile protocol](crate::compile). An `<include href>` or
//! an `<extends href>` element makes the compiler return a
//! [`DocumentRequest`](crate::compile::DocumentRequest) instead of a schema. Answer it with a
//! parsed, owned document to get the next step. These rules apply:
//!
//! - An included `<schema>` adds its children. Another included root element adds itself.
//! - An external `<extends href>` adds the body of the target rule.
//! - The compiler requests each distinct location once.
//! - The compiler finishes the references of one document before it moves to the next sibling.
//! - An unavailable document or a loading failure stops the compilation with an error.
//!
//! The compiler resolves a relative `href` against the source URI and the inherited `xml:base`.
//! An included document uses its request location as its source URI. The main schema has no
//! source URI. The request shows the resolved location and the base URI separately.
//!
//! ```
//! use exemel::compile::CompilationStep;
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::Schematron;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let source = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema xml:base="https://example.com/rules/"><include href="orders.sch"/></schema>"#,
//! ))?;
//! let CompilationStep::Document(request) = Schematron::compile(source)? else {
//!     return Err("the include needs an answer".into());
//! };
//! assert_eq!(request.location(), "https://example.com/rules/orders.sch");
//!
//! let included = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<pattern><rule context="order"><assert test="@id">No id.</assert></rule></pattern>"#,
//! ))?;
//! let schema = request.provide(included)?.into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order id='7'/>"))?;
//! assert_eq!(schema.validate(&order).count(), 0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The compiler supports `<ns>` namespace bindings and `<let>` variables at the schema,
//! pattern, and rule levels. It also supports abstract patterns with `is-a` and `<param>`,
//! abstract rules with `extends`, `<diagnostics>`, and `<properties>`. An abstract pattern (a
//! pattern template with `$name` parameters) does nothing until another pattern uses it:
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::Schematron;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema>
//!          <pattern abstract="true" id="required">
//!            <rule context="$element"><assert test="@$attr">Missing attribute.</assert></rule>
//!          </pattern>
//!          <pattern is-a="required">
//!            <param name="element" value="line"/><param name="attr" value="qty"/>
//!          </pattern>
//!        </schema>"#,
//! ))?)?
//! .into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     "<order><line qty='2'/><line/></order>",
//! ))?;
//! assert_eq!(schema.validate(&order).count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! This is not a complete ISO Schematron processor, and it does not implement `XPath` 2.0 or
//! 3.0. The compiler does not reject every unknown construct. To change the compile limits,
//! pass a [`SchematronOptions`] value to [`Schematron::compile_with_options`]. The
//! [Limits](#limits) section lists all limits.
//!
//! # Validate a document
//!
//! Parse the instance yourself, then pass a reference to [`Schematron::validate`]. The method
//! returns a [`DocValidator`], an iterator of [`ValidationItem`] values. The validator borrows
//! the instance and does not copy or change it. You can reuse one compiled [`Schematron`] for
//! any number of instances.
//!
//! The validator uses `XPath` 1.0 for rule contexts and tests. In each pattern, the first rule
//! that matches a node applies to that node. An `<assert>` fires when its test is false. A
//! `<report>` fires when its test is true. Only failed assertions make
//! [`ValidationReport::is_valid`] return false. The `role` attribute is metadata. The validator
//! does not treat it as a severity level.
//!
//! An unprefixed name in an `XPath` expression matches only elements in no namespace. The
//! default namespace of the instance does not change this. Therefore, bind each instance
//! namespace with an `<ns>` element and use its prefix:
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::Schematron;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
//!          <ns prefix="o" uri="urn:orders"/>
//!          <pattern><rule context="o:order"><assert test="o:line">No lines.</assert></rule></pattern>
//!        </schema>"#,
//! ))?)?
//! .into_result()?;
//!
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<order xmlns="urn:orders"/>"#))?;
//! assert_eq!(schema.validate(&order).count(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Each item is a `Result`. A failed assertion is a finding, not an error. An error means that
//! validation itself failed, for example because a limit ran out. The iterator yields each
//! error once and then yields only `None`. Earlier findings stay valid, but the validation is
//! incomplete. Therefore, treat the findings as final only after the iterator returns `None`.
//!
//! The validator sorts findings of the instance in document order across all patterns. It holds
//! these findings in memory to keep that order. Findings of auxiliary documents follow, in
//! pattern order and location order. Inside each document, they are in document order.
//!
//! A validator cannot outlive the instance that it borrows:
//!
//! ```compile_fail,E0597
//! # fn example(schema: &exemel::schematron::Schematron) {
//! let mut validation = {
//!     let doc = exemel::dom::ReadOnlyDocument::parse(exemel::stream::adapters::StringEventReader::from_str("<main/>")).unwrap();
//!     schema.validate(&doc)
//! };
//! validation.next();
//! # }
//! ```
//!
//! # Select a phase
//!
//! A phase is a named set of active patterns. Pass a phase name to
//! [`ValidationOptions::with_phase`], then call [`Schematron::validate_with_options`]. These
//! names have a special meaning:
//!
//! - `#DEFAULT` selects the phase in the `defaultPhase` attribute, or all patterns if the
//!   attribute is absent. This is the default.
//! - `#ALL` selects all patterns.
//! - Another name selects the patterns that the `<phase>` with that `id` lists.
//!
//! An unknown phase name is an error. The validator returns it from the first call to `next`.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{Schematron, ValidationOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema defaultPhase="basic">
//!          <phase id="basic"><active pattern="ids"/></phase>
//!          <pattern id="ids"><rule context="order"><assert test="@id">No id.</assert></rule></pattern>
//!          <pattern id="dates"><rule context="order"><assert test="@date">No date.</assert></rule></pattern>
//!        </schema>"#,
//! ))?)?
//! .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//!
//! assert_eq!(schema.validate(&order).count(), 1);
//! let all = ValidationOptions::new().with_phase("#ALL");
//! assert_eq!(schema.validate_with_options(&order, all).count(), 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Answer document requests during validation
//!
//! A rule can read auxiliary documents in two ways. The `XPath` call `document('uri')` with a
//! literal URI reads one document. The `documents` attribute of a `<pattern>` runs that pattern
//! on other documents instead of the instance. The validator evaluates `documents` against the
//! root of the instance. A node-set gives one URI for each node, from its string value. Any
//! other value gives one URI.
//!
//! The validator resolves a relative URI against the source URI and the inherited `xml:base`
//! of the pattern that defines it. It does not use the base URI of instance nodes. If the
//! pattern has no known base URI, the validator uses the URI as written.
//!
//! For each document, the iterator yields a [`ValidationItem::Document`] request. These rules
//! apply:
//!
//! - Answer each request before you call `next` again. Otherwise, the next call returns an error.
//! - If you drop a request, the next call returns an error and validation ends.
//! - An unavailable document is an error, because a rule needs it.
//! - If you answer with `fail`, the call returns your error, and the next call returns it again.
//! - An answer after the validator fails or after you drop it returns an error.
//! - The validator does not repeat any evaluation or finding when it resumes.
//!
//! A request does not borrow the validator. The validator is `Send`, and the request is
//! `Send + Sync`. Therefore, an async task on a multi-threaded runtime can hold both across an
//! `.await` while it loads the document. [`ValidationOptions`] limits the number of distinct
//! auxiliary documents and their total size. These limits do not count the instance.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{Schematron, ValidationItem, ValidationOptions};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema><pattern documents="'stock.xml'"><rule context="item">
//!          <assert test="@count">An item needs a count.</assert>
//!        </rule></pattern></schema>"#,
//! ))?)?
//! .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//!
//! let mut texts = Vec::new();
//! let options = ValidationOptions::new().with_max_referenced_documents(4);
//! for item in schema.validate_with_options(&order, options) {
//!     match item? {
//!         ValidationItem::Message(message) => texts.push(message.text().to_owned()),
//!         ValidationItem::Document(request) if request.location() == "stock.xml" => {
//!             request.provide(ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?)?
//!         }
//!         ValidationItem::Document(request) => request.unavailable()?,
//!     }
//! }
//! assert_eq!(texts, ["An item needs a count."]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Read findings
//!
//! A [`ValidationMessage`] holds one finding. It has a [`MessageKind`], an optional `id` and
//! `role`, the original test, the text, and the location of the node. The location is an
//! absolute `XPath` path. For an auxiliary document, the path starts at the root of that
//! document.
//!
//! The text can contain plain text, `<value-of>`, `<name>`, and `<name path>`. The validator
//! normalizes white space in the text. A `diagnostics` or `properties` attribute adds
//! [`Diagnostic`] and [`Property`] values, in the order of the references, with duplicates. An
//! unknown ID adds nothing. [`Diagnostic::lang`] returns the `xml:lang` value, but the
//! validator does not select or translate languages. A [`Property`] holds an ID and text, not
//! a typed `XPath` value.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{MessageKind, Schematron, ValidationItem, ValidationReport};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema>
//!          <pattern><rule context="line">
//!            <assert id="qty" role="error" test="@qty > 0" diagnostics="fix">
//!              Line <value-of select="@sku"/> needs a positive quantity.
//!            </assert>
//!          </rule></pattern>
//!          <diagnostics><diagnostic id="fix" xml:lang="en">Set qty to 1 or more.</diagnostic></diagnostics>
//!        </schema>"#,
//! ))?)?
//! .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<order><line sku="A7" qty="0"/></order>"#,
//! ))?;
//!
//! let report: ValidationReport = schema
//!     .validate(&order)
//!     .filter_map(|item| match item {
//!         Ok(ValidationItem::Message(message)) => Some(Ok(message)),
//!         Ok(ValidationItem::Document(_)) => None,
//!         Err(error) => Some(Err(error)),
//!     })
//!     .collect::<exemel::Result<_>>()?;
//! let finding = report.messages().next().ok_or("one finding")?;
//! assert_eq!(finding.kind(), MessageKind::Assert);
//! assert_eq!((finding.id(), finding.role()), (Some("qty"), Some("error")));
//! assert_eq!(finding.text(), "Line A7 needs a positive quantity.");
//! assert_eq!(finding.diagnostics()[0].text(), "Set qty to 1 or more.");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Write SVRL
//!
//! SVRL (Schematron Validation Report Language) is the standard XML format for Schematron
//! findings. [`ValidationReport::to_svrl`] writes a whole report as one SVRL string. The output
//! has no `active-pattern` or `fired-rule` records. [`SvrlSerializer`] writes the same format
//! in chunks, one finding at a time, without keeping earlier findings. These rules apply to
//! the serializer:
//!
//! - Pass each finding to [`SvrlSerializer::push`], and drain each [`SvrlChunks`] iterator.
//! - After validation succeeds, call [`SvrlSerializer::finish`] to close the document.
//! - If validation fails, drop the serializer. The output stays incomplete.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{Schematron, ValidationItem, ValidationReport};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema><pattern><rule context="order"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
//! ))?)?
//! .into_result()?;
//! let order = ReadOnlyDocument::parse(StringEventReader::from_str("<order/>"))?;
//! let report = schema
//!     .validate(&order)
//!     .filter_map(|item| match item {
//!         Ok(ValidationItem::Message(message)) => Some(Ok(message)),
//!         Ok(ValidationItem::Document(_)) => None,
//!         Err(error) => Some(Err(error)),
//!     })
//!     .collect::<exemel::Result<ValidationReport>>()?;
//!
//! let svrl = report.to_svrl()?;
//! assert!(svrl.contains("<svrl:failed-assert"));
//! assert!(svrl.contains("No id."));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Validate a stream without a document tree
//!
//! [`SchematronForStreaming`] validates input while it arrives, without an instance document
//! in memory. It accepts a subset of Schematron, in which each test reads only the current
//! start tag. The compiler examines every pattern, also the inactive ones, and rejects an
//! unsupported schema. It does not fall back to document validation. These rules define the
//! subset:
//!
//! - Contexts are `QName` paths (`item`, `order/item`, `/order/item`) and unions of these.
//! - Tests read attributes of the current element, compare them with literals, and combine the
//!   results with `and`, `or`, and `not()`.
//! - Text can contain static text and `<name/>`.
//! - The subset does not allow variables, auxiliary documents, predicates, tests of other
//!   nodes, `<value-of>`, or `<name path>`.
//!
//! Choose the phase at compile time with [`SchematronForStreamingOptions`]. Then validate the
//! input in one of three ways:
//!
//! - [`SchematronForStreaming::validate_reader`] reads all events from an
//!   [`EventReader`](crate::stream::adapters::EventReader) and returns a [`ValidationReport`].
//! - [`SchematronForStreaming::validate_events`] creates an [`EventValidator`] session that
//!   accepts events that you push.
//! - With `std`, `SchematronForStreaming::byte_validator` creates a `ByteValidator` session
//!   that accepts byte chunks.
//!
//! Each push returns a [`ValidationMessages`] operation, which yields the new findings one at a
//! time. Drain it through `None` before the next push or `finish`. If you drop it before
//! `None`, the session ends with a cancellation error. This also applies after the last
//! finding. An error appears once. Then the iterator yields only `None`, and later calls on
//! the session return the same error. The `finish` method of an event session returns
//! `Result<()>`. The `finish` method of a byte session returns a last [`ValidationMessages`]
//! operation. The findings are final only after all input and `finish` succeed.
//!
//! ```
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::SchematronForStreaming;
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema><pattern><rule context="order/line">
//!          <assert test="@qty and @qty != '0'">A line needs a quantity.</assert>
//!        </rule></pattern></schema>"#,
//! ))?)?
//! .into_result()?;
//!
//! let report = schema.validate_reader(StringEventReader::from_str(
//!     "<order><line qty='2'/><line qty='0'/></order>",
//! ))?;
//! assert_eq!(report.messages().len(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`StringEventReader`](crate::stream::adapters::StringEventReader) reads events from a
//! string. With `std`, `stream::adapters::IoEventReader` reads a file or another byte source.
//! The events must be normalized, with resolved namespaces, expanded entities, and the
//! `StartDocument` and `EndDocument` markers. Parser recovery must be off. Configure parse
//! limits on the reader or with `byte_validator_with_options`. A byte chunk can end anywhere,
//! also inside a byte order mark, a declaration, a token, or an encoded character. An empty
//! chunk does not end the input. A session keeps no findings, but parser state, open elements,
//! and names still use memory.
//!
//! # Serialize reports with serde
//!
//! With the `serde` feature, [`ValidationReport`], [`ValidationMessage`], [`MessageKind`],
//! [`Diagnostic`], and [`Property`] implement `serde::Serialize`. A report becomes an object
//! with a `valid` flag and a `messages` list. Each message has the fields `kind`, `id`, `role`,
//! `test`, `location`, `text`, `diagnostics`, and `properties`.
//!
//! ```
//! # #[cfg(feature = "serde")]
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use exemel::dom::ReadOnlyDocument;
//! use exemel::schematron::{SchematronForStreaming, ValidationReport};
//! use exemel::stream::adapters::StringEventReader;
//!
//! let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
//!     r#"<schema><pattern><rule context="order"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
//! ))?)?
//! .into_result()?;
//! let report: ValidationReport = schema.validate_reader(StringEventReader::from_str("<order/>"))?;
//!
//! let json = serde_json::to_value(&report)?;
//! assert_eq!(json["valid"], false);
//! assert_eq!(json["messages"][0]["kind"], "Assert");
//! assert_eq!(json["messages"][0]["text"], "No id.");
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "serde"))]
//! # fn main() {}
//! ```
//!
//! # Limits
//!
//! Every limit protects the process from a hostile schema or instance. The configurable
//! limits and their defaults are:
//!
//! - [`SchematronOptions`]: 256 referenced schema documents and 32 MiB of their XML. The main
//!   schema has a separate size limit. By default, this limit is `usize::MAX`.
//! - [`ValidationOptions`]: 256 auxiliary documents, 32 MiB of their XML, and 10,000,000 work
//!   units.
//! - [`SchematronForStreamingOptions`]: the [`SchematronOptions`] limits and 10,000,000 work
//!   units for each session.
//!
//! Sizes count the XML that a document represents, written as UTF-8, not the original source
//! bytes. The compiler also uses fixed limits. Includes can nest 16 levels deep, and abstract
//! rules can extend each other 64 levels deep. Include and abstract-rule expansion can use
//! 100,000 work units and 32 MiB of content. Validation can create at most 64 MiB of data,
//! such as `XPath` values and finding text. The streaming subset accepts at most 4096 distinct
//! names in the input. The size limits do not count the instance. Configure its parse limits
//! on its reader.
//!
//! # Errors
//!
//! Parsing a schema or an instance returns [`crate::Error`]. Compilation returns
//! [`CompilationError`], which has a [`CompilationResource`] for each exceeded limit. Schema
//! diagnostics show source paths and locations, but no byte positions, because a navigator does
//! not know them. Loading errors keep their source error. Validation returns [`crate::Error`]
//! for operational failures. Findings are never errors.
//!
//! # Threading and `no_std`
//!
//! Compilation, document validation, and event validation need only `alloc`, not `std`. The
//! byte session `ByteValidator` needs `std`. A compiled [`Schematron`] or
//! [`SchematronForStreaming`] is `Send + Sync`, so threads can share one schema. The sessions
//! and operations ([`DocValidator`], [`EventValidator`], [`ValidationMessages`],
//! [`SvrlSerializer`], [`SvrlChunks`], and `ByteValidator`) are `Send`. A task on a
//! multi-threaded async runtime can therefore hold them across an `.await`.
//!
//! ```
//! use exemel::schematron::{
//!     DocValidator, EventValidator, Schematron, SchematronForStreaming, SvrlChunks,
//!     SvrlSerializer, ValidationMessages,
//! };
//!
//! fn shared<T: Send + Sync>() {}
//! fn movable<T: Send>() {}
//!
//! shared::<Schematron>();
//! shared::<SchematronForStreaming>();
//! movable::<DocValidator<'static>>();
//! movable::<EventValidator<'static>>();
//! movable::<ValidationMessages<'static>>();
//! movable::<SvrlSerializer<'static>>();
//! movable::<SvrlChunks<'static>>();
//! ```

extern crate alloc;

/// Default cumulative serialized XML of referenced documents, documented in the module overview.
/// Raising it lets one validation retain more attacker-chosen documents in memory.
const DEFAULT_MAX_RESOURCE_BYTES: usize = 32 * 1024 * 1024;
/// Default count of distinct referenced documents, documented in the module overview. It matches
/// the catalog load budget and bounds resolver round-trips per validation.
const DEFAULT_MAX_RESOURCES: usize = 256;

#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "std")]
mod byte_validator;
#[cfg(all(test, feature = "readwrite-dom"))]
mod combined_navigator;
mod compilation_error;
mod compiler;
mod doc_validator;
mod error;
mod event_validator;
mod expansion_budget;
mod include;
mod loading;
mod location;
mod location_cache;
mod message_text;
mod model;
mod report;
#[expect(clippy::module_inception, reason = "compiled Schematron model")]
mod schematron;
mod schematron_compiler;
mod schematron_for_streaming;
mod schematron_for_streaming_options;
mod schematron_options;
mod streaming_atom;
mod streaming_name;
mod streaming_names;
mod svrl;
mod svrl_chunks;
mod svrl_serializer;

#[cfg(test)]
#[path = "../../tests/schematron/support/collected.rs"]
mod test_support;
mod validate;
mod validation_document;
mod validation_messages;
mod validation_navigator;
mod validation_options;
mod xpath_rewrite;

#[cfg(feature = "std")]
#[doc(inline)]
pub use byte_validator::ByteValidator;
#[doc(inline)]
pub use compilation_error::{CompilationError, CompilationResource};
#[doc(inline)]
pub use doc_validator::{DocValidator, ValidationItem};
#[doc(inline)]
pub use event_validator::EventValidator;
#[doc(inline)]
pub use report::{Diagnostic, MessageKind, Property, ValidationMessage, ValidationReport};
#[doc(inline)]
pub use schematron::Schematron;
#[doc(inline)]
pub use schematron_for_streaming::SchematronForStreaming;
#[doc(inline)]
pub use schematron_for_streaming_options::SchematronForStreamingOptions;
#[doc(inline)]
pub use schematron_options::SchematronOptions;
#[doc(inline)]
pub use svrl_chunks::SvrlChunks;
#[doc(inline)]
pub use svrl_serializer::SvrlSerializer;
#[doc(inline)]
pub use validation_messages::ValidationMessages;
#[doc(inline)]
pub use validation_options::ValidationOptions;

#[cfg(test)]
mod test_compile {
    use super::compilation_error::CompilationResult as Result;
    use crate::CompilationStep;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::schematron::Schematron;
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;
    #[cfg(feature = "readwrite-dom")]
    use alloc::vec::Vec;

    pub(super) trait SourceAnswer {
        fn into_resolution(self) -> crate::Result<Option<String>>;
    }

    impl SourceAnswer for Option<String> {
        fn into_resolution(self) -> crate::Result<Option<String>> {
            Ok(self)
        }
    }

    impl SourceAnswer for crate::Result<Option<String>> {
        fn into_resolution(self) -> crate::Result<Option<String>> {
            self
        }
    }

    pub(super) fn compile_schema<R: SourceAnswer>(
        xml: impl AsRef<str>,
        resolver: impl Fn(&str) -> R,
    ) -> Result<Schematron> {
        let mut step =
            Schematron::compile(Document::parse(StringEventReader::from_str(xml.as_ref()))?)?;
        loop {
            match step {
                CompilationStep::Document(request) => {
                    let answer = resolver(request.location()).into_resolution();
                    step = match answer {
                        Ok(Some(xml)) => match Document::parse(StringEventReader::from_str(&xml)) {
                            Ok(doc) => request.provide(doc)?,
                            Err(error) => request.fail(error)?,
                        },
                        Ok(None) => request.unavailable()?,
                        Err(error) => request.fail(error)?,
                    };
                }

                CompilationStep::Complete(schema) => return Ok(schema),
            }
        }
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn validate_documents(
        schema: &Schematron,
        doc: &dyn crate::dom::Navigator,
        resolver: impl Fn(&str) -> Option<String>,
    ) -> crate::Result<super::ValidationReport> {
        let mut messages = Vec::new();
        for item in schema.validate(doc) {
            match item? {
                super::ValidationItem::Message(message) => messages.push(message),
                super::ValidationItem::Document(request) => match resolver(request.location()) {
                    Some(xml) => match Document::parse(StringEventReader::from_str(&xml)) {
                        Ok(doc) => request.provide(doc)?,
                        Err(error) => request.fail(error)?,
                    },
                    None => request.unavailable()?,
                },
            }
        }
        Ok(messages.into_iter().collect())
    }
}
