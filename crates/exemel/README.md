# Exemel

Exemel is an XML library for Rust.
It reads, writes, queries, transforms, and validates XML.
An event stream is a sequence of parsed XML parts, such as tags and text.
Use an event stream to process input in order.
A document tree keeps the complete document in memory.
Use a document tree to navigate and edit nodes.

Queries, transformations, and validation use the same XML names and document views.
XML signatures use the cryptography and trust policy of your application.
Exemel requires Rust 1.95 and forbids unsafe code.
It supports `no_std` with `alloc`.
File and blocking I/O adapters require `std`.

Document features require 32-bit or 64-bit atomics.
With `std`, `readwrite-dom` requires 64-bit atomics.
See the [API documentation](https://docs.rs/exemel) for complete contracts and examples.

## Supported standards

Exemel implements these standards:

- XML 1.0 and XML 1.1, with Namespaces in XML and DTD validation
- XPath 1.0 and XSLT 1.0
- Canonical XML 1.0 and 1.1, and Exclusive XML Canonicalization
- XML Signature (XML-DSig Core 1.0)
- XML Schema (XSD) 1.0 and 1.1
- ISO Schematron (ISO/IEC 19757-3:2016)
- XInclude 1.1 and OASIS XML Catalogs

[CONFORMANCE.md](docs/CONFORMANCE.md) gives the test corpus results for each standard, except XInclude and XML Catalogs.
Standards support does not mean that every construct works in every streaming mode.

## Choose features

Event reading, event writing, and serialization are always available.
XML 1.0 and XML 1.1 parsing are always available.
The declared version of a document selects its parsing rules.
The default features are `std` and `derive`.
Add optional features for document trees, queries, transformations, validation, signatures, catalogs, XInclude, and Serde.

The "Also enables" column lists the other features that each feature turns on.
SIMD (single instruction, multiple data) processes several bytes in one CPU instruction.

| Feature | Default | Also enables | Use |
| --- | --- | --- | --- |
| `std` | Yes | None | Use blocking I/O adapters, shared output-memory pools, and runtime SIMD detection |
| `derive` | Yes | None | Derive XML mapping traits for Rust types |
| `dom` | No | None | Use shared document handles, references, and navigation traits |
| `readwrite-dom` | No | `dom` | Build and edit document trees |
| `readonly-dom` | No | `dom` | Load compact read-only documents |
| `xpath` | No | `dom` | Query documents with XPath |
| `xslt` | No | `xpath`, `readwrite-dom` | Transform XML with XSLT |
| `c14n` | No | `dom` | Produce canonical XML bytes |
| `xsd` | No | `xpath`, `readonly-dom` | Validate XML Schema, generate Rust types, and infer schemas |
| `schematron` | No | `xpath`, `readonly-dom` | Validate XPath-based assertions and reports |
| `dsig` | No | `c14n`, `xpath`, `readwrite-dom` | Sign XML and verify XML signatures |
| `dsig-xslt` | No | `dsig`, `xslt` | Allow XSLT transforms inside signatures |
| `catalog` | No | None | Map resource identifiers through XML Catalogs |
| `xinclude` | No | `dom` | Expand XInclude requests answered by your application |
| `serde` | No | None | Serialize positions and XSD and Schematron reports with Serde |

Optimized byte scanning is always on where Exemel needs it, without a Cargo feature.
Both document stores enable `dom`, and neither store enables the other.
`Navigator` is the trait for read access to a document tree.
XPath and canonicalization work with either store or a custom navigator.

`xsd` and `schematron` enable `readonly-dom`, not `readwrite-dom`.
Both accept any document that implements `Navigator`.
Schematron builds temporary XML fragments directly in compact storage.
XSLT and signatures enable `readwrite-dom` for their construction operations.
For signatures, these operations are signing and insertion.

To generate Rust types from a schema, enable `xsd`.
To compile the generated read and write types, enable `derive` and `readwrite-dom` in the consuming crate.

`catalog` parses events without a document store.
If your application also uses `Document`, enable `readwrite-dom` separately.

`xinclude` does not enable a store.
To expand includes, add `readwrite-dom` or `readonly-dom`.
Without a store, `xinclude` adds only its option and request types.
`dsig` does not enable `dsig-xslt`.
Enable `dsig-xslt` only when your protocol requires XSLT transforms inside signatures.
These transforms execute stylesheets that an authenticated signer chooses.

These dependencies support every example in this guide:

```toml
[dependencies]
exemel = { version = "0.1", features = ["xslt", "xsd", "readonly-dom"] }
bytesbuf = { version = "0.16", features = ["std"] }
```

The `bytesbuf` dependency supplies memory for the output example.
If your code does not use `bytesbuf` types, you do not need a direct dependency on it.
For a smaller build, disable the default features, and select the features that you need:

```toml
[dependencies]
exemel = { version = "0.1", default-features = false }
```

The minimal build reads and writes XML and maps scalar values to events.
Add `derive` for the event mapping macros.

## Read and query a document

A document stores the XML tree for repeated access.
Use `Document` with `readwrite-dom` for edits.
Use `ReadOnlyDocument` with `readonly-dom` for read-only access.
Both accept an event reader through `parse`.

```rust
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        "<catalog><book>Rust</book><book>XML</book></catalog>",
    ))?;
    let query = XPath::compile("/catalog/book")?;
    let books = query.select_nodes(doc.root().as_node())?;
    assert_eq!(books.len(), 2);
    assert_eq!(
        XPath::compile("string(/catalog/book[2])")?.evaluate_string(doc.root().as_node())?,
        "XML",
    );
    Ok(())
}
```

Compile an XPath expression once, and reuse it across documents.
`select_nodes` requires a node-set result, which is a collection of selected nodes.
The `evaluate_string`, `evaluate_boolean`, and `evaluate_number` methods convert results with XPath rules.
Use their `_with` variants to supply namespaces, variables, and evaluation context.
See the [XPath guide](https://docs.rs/exemel/latest/exemel/xpath/) for application functions and XPointer selection.

With `xinclude`, loading expands events directly into the chosen store.
Resources stay buffered until expansion and fallback finish.
An XPointer selection uses a temporary compact tree, not an editable main document.

## Edit and write XML

A node view borrows its document.
A handle keeps the identity of a node without that borrow.
Keep a handle before an edit, and resolve it when you need another read view.

```rust
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<order><item>Tea</item></order>",
    ))?;
    let item = doc.document_element().ok_or("missing order")?
        .child_elements().next().ok_or("missing item")?.handle();
    doc.edit_element(item)?.set_attribute("quantity", "2")?;
    assert_eq!(doc.resolve_element(item)?.attribute("quantity").as_deref(), Some("2"));
    assert!(doc.to_xml_string()?.contains("<item quantity=\"2\">Tea</item>"));
    Ok(())
}
```

Handles belong to their original document.
A deep copy or a compact-document conversion gets a different identity.
To copy a tree, use `Document::from_document` or `ReadOnlyDocument::from_document`.
A conversion keeps both documents in memory until you drop the source.
For XML input, `ReadOnlyDocument::parse` builds the compact document directly.
For custom trees, implement `NodeProvider`, and wrap it with `SourceDocument`.

On targets without 64-bit atomics, document identities use a 32-bit counter.
This counter issues at most 4,294,967,295 identities over the process lifetime.
At exhaustion, identity allocation fails instead of wrapping.
This failure occurs even if you dropped the documents that used those identities.

For collected output, use `to_xml_string` or `to_bytes`.
For incremental output, use `to_chunks`, and consume every slice in each returned chunk.
With `std`, `write_file` creates or truncates the named file, writes XML, and flushes it.
Do not use `write_file` for atomic replacement.
An error can leave the destination empty or partly written.

## Read events without a document tree

An event describes a document boundary, tag, text value, or other XML construct.
`StringEventReader` can borrow text from a complete UTF-8 input.
With `std`, `IoEventReader` reads encoded input incrementally from a file or `std::io::Read`.
Adjacent text events can contain parts of one text value.
If your application needs the complete value, combine these events.

```rust
use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut events = StringEventReader::from_str("<message>Hello &amp; goodbye</message>");
    let mut text = String::new();
    while let Some(event) = events.next_event() {
        match event?.kind() {
            EventKind::StartElement { name, .. } => {
                assert_eq!(name.local, "message");
            }
            EventKind::Text(value) => text.push_str(value),
            _ => {}
        }
    }
    assert_eq!(text, "Hello & goodbye");
    Ok(())
}
```

Readers manage name storage internally, and events expose borrowed name strings.
Consume each event before you advance its reader.
Copy a name or value only when your application must keep it independently.

For byte chunks that your application supplies, use `stream::ByteReader`.
Drain each returned operation with `next_item()` until it returns `None`.
Answer each external-resource request explicitly.
At the end of input, consume the reader with `finish()`, and drain its remaining items.
If you drop an unfinished operation, the session is canceled.

For output, `stream::EventWriter` produces byte chunks without I/O.
Push operations return full chunks of 65,536 bytes by default.
The writer keeps partial output between events.
Drain every operation, even when it produces no chunks.
To get partial output before completion, call `flush`.
At completion, consume the writer with `finish`, and collect its optional final chunk.

`stream::adapters::BytesWriter` collects bytes, and `IoEventWriter` writes to a blocking destination.
After an I/O failure, retry `IoEventWriter::flush` or `finish`, not the original event.
The writer keeps unwritten output and rejects other events until flushing succeeds.
See the [stream guide](https://docs.rs/exemel/latest/exemel/stream/) for parsing configuration, encoding, fragments, and cancellation.

## Map Rust values to XML

The `serialization` module maps Rust fields to XML.
DOM input uses `FromXmlElement` or `FromXmlElementBorrowed` with `dom`.
Both read from either document store or a navigator that the caller supplies.
The `from_xml` helpers require a store, and they use compact storage when only `readonly-dom` is enabled.
DOM output uses `ToXmlElement` and requires `readwrite-dom`.
Event mapping uses `FromXmlEvents` and `ToXmlEvents` without a document tree.

Enable `derive` for the macros.

```rust
use exemel::model::XmlName;
use exemel::serialization::{FromXmlElement, ToXmlElement};

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement)]
struct Book {
    #[xml(attribute)]
    id: u32,
    title: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let book = Book { id: 7, title: "Rust & XML".into() };
    let xml = book.to_xml_element_string(XmlName::new("book"))?;
    assert_eq!(xml, "<book id=\"7\"><title>Rust &amp; XML</title></book>");
    assert_eq!(Book::from_xml(&xml)?, book);
    Ok(())
}
```

Use `serialization::FromXmlEvents::from_xml_str` and `from_bytes` for complete event-based decoding.
Use `Records` for direct children of the document element.
Use `projection::Projection` to select an exact path by local names and namespace URIs.
Neither record iteration nor projection evaluates XPath.

Mapping limits cover depth, scalar sizes, collection sizes, decoded binary data, and buffered content.
Borrowed mapping can keep input text when the text is unchanged.
`Cow<str>` allocates when escapes or joined fragments prevent borrowing.
A required `&str` returns an error instead.
See the [derive reference](https://github.com/geeknoid/exemel/blob/main/crates/exemel_derive/src/xml_attributes.md) and the [value inventory](docs/SERIALIZATION.md) for representations and field configuration.

## Compile a schema and validate input

XSD, Schematron, and XSLT compilers take ownership of a loaded document.
They return either a completed value or a request for another document.
Answer each request with `provide`, `unavailable`, or `fail`.
Use `into_result()` only when you expect no referenced documents.

```rust
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="quantity" type="xs:int"/>
        </xs:schema>"#,
    ))?;
    let schema = Schema::compile(source)?.into_result()?;
    let valid = Document::parse(StringEventReader::from_str("<quantity>2</quantity>"))?;
    let invalid = Document::parse(StringEventReader::from_str("<quantity>two</quantity>"))?;
    assert!(schema.validate(&valid)?.is_valid());
    assert!(!schema.validate(&invalid)?.is_valid());
    Ok(())
}
```

A completed validation report can describe invalid input.
Inspect `is_valid()` and its findings, and do not treat `Ok` as proof of validity.
Parsing, resource, and unsupported-feature failures are separate errors.
XSD can also return type annotations through `validate_psvi`.
See the [XSD guide](https://docs.rs/exemel/latest/exemel/xsd/) for supported constraints, generation, and inference.

Schematron uses XPath assertions and informational reports.
`Schematron::validate` returns findings and auxiliary-document requests.
Consume the operation successfully before you treat its findings as a complete report.
Failed assertions make a report invalid, but informational reports do not.
See the [Schematron guide](https://docs.rs/exemel/latest/exemel/schematron/) for phases, referenced documents, and SVRL report output.

For event-based validation, compile `SchemaForStreaming` or `SchematronForStreaming`.
For event-based transformation, compile `StylesheetForStreaming`.
These types reject unsupported constructs before they process input.
They never switch to a document-tree implementation.
Their supported subsets differ, so read the restrictions of each type.

## Transform XML

Compile a stylesheet with `Stylesheet::compile`, and reuse it for multiple documents.
Compilation prepares the XPath expressions and attribute value templates of the stylesheet.
An attribute value template embeds an XPath expression in braces.
Transformations reuse this prepared syntax, but they evaluate it with each document and its parameters.
Expressions supplied to `dyn:evaluate` stay separate for each transformation.

The `transform` method borrows the input document.
It yields output chunks, messages, and document requests.
Answer each request before you advance the operation.
A byte chunk can contain several slices, so consume all of them.

```rust
use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stylesheet = Document::parse(StringEventReader::from_str(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/>
            <xsl:template match="/"><xsl:value-of select="/order/item"/></xsl:template>
        </xsl:stylesheet>"#,
    ))?;
    let stylesheet = Stylesheet::compile(stylesheet)?.into_result()?;
    let input = Document::parse(StringEventReader::from_str("<order><item>Tea</item></order>"))?;
    let memory = GlobalPool::new();
    let mut output = Vec::new();
    for item in stylesheet.transform(&input, &memory) {
        match item? {
            TransformationItem::Output(mut chunk) => {
                chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            TransformationItem::Message(message) => eprintln!("{message}"),
            TransformationItem::Document(request) => request.unavailable()?,
        }
    }
    assert_eq!(String::from_utf8(output)?, "Tea");
    Ok(())
}
```

Messages are separate from serialized output.
If an operation fails, the chunks and messages that it delivered before the failure stay delivered.
Use `TransformationOptions` to select parameters, limits, and an output-format override.
See the [XSLT guide](https://docs.rs/exemel/latest/exemel/xslt/) for host functions, referenced documents, and streaming restrictions.

## Canonical XML and signatures

Canonicalization produces a standard byte form of XML.
It does not remove every difference between equivalent documents.
Build a `CanonicalizationEngine` with the mode that your protocol requires.
Use it for complete documents, selected nodes, or event and byte streams.
See the [canonicalization guide](https://docs.rs/exemel/latest/exemel/c14n/) for examples and namespace rules.

XML signatures require independent key and algorithm policies.
Exemel requests cryptographic work, but it does not choose trusted keys or implement cryptography.
Do not trust a key because a document names it in `KeyInfo`.
Use vetted cryptographic implementations and constant-time signature or MAC verification.

After verification, inspect the validity and the coverage of the exact nodes that your application consumes.
Coverage of an element does not imply coverage of its attributes or descendants.
Do not reuse verification results after a document mutation or for another document.
`Complete` means that processing finished, not that the signature is valid.
The [signature example](examples/dsig/request_driver.rs) shows request handling, digest cleanup, insertion, and coverage.
Its public test key and legacy SHA-1 algorithms are not a production policy.

See the [signature guide](https://docs.rs/exemel/latest/exemel/dsig/) for supported references and streaming limits.

## Control resources and completion

Exemel never fetches external DTDs, entities, includes, or referenced documents automatically.
Your application decides which resources to load and which locations are allowed.
A catalog maps identifiers, but it does not grant access or load the mapped resource.
Configure parser policy on the reader.

`parse_with_options` takes `&DocumentLoadOptions` and `Option<&mut LoadHandler<'_>>` in addition to the reader.
`DocumentLoadOptions` controls document retention and XInclude, and it can supply a fallback source URI.
A URI from the reader takes precedence, and file readers supply an absolute, percent-encoded `file:` URI.
The handler answers DTD, entity, and XInclude requests through `LoadRequest`.
Without a handler, the loader answers each request as unavailable.
An `unavailable` answer permits the fallback of the protocol.

Default document loading keeps all content.
`DocumentFilter::XSD` discards comments and processing instructions, but it keeps annotations and text.
The Schematron and XSLT presets keep the content that XPath can observe.
Other filters can change the meaning of a document, even when they honor `xml:space`.

For untrusted input, select parser and processing limits for your application.
If you do not need DTDs, prohibit them.
Supplied event readers must meet the normalization, namespace, entity, and recovery requirements of the consumer.
XSLT and signature streaming also require DTD prohibition.
Do not assume that a custom reader exposes its parser configuration.

Drain every operation that the caller feeds before you submit more input.
An empty byte chunk does not end a document.
At the actual end of input, call `finish`, and drain any final iterator.
Dropping an unfinished operation cancels its session, even after its last output item.
Do not treat partial output or provisional findings as a completed result.
For signature operations, release digest contexts that you own after completion, failure, or cancellation.

## Run the examples

From the workspace root, run an example by its target name.
Each [example source file](examples) gives its Cargo command.
The features in the table below are in addition to the default features.
Examples that use `GlobalPool` or blocking I/O require `std`.

```sh
cargo run -p exemel --example reader_byte_chunks
cargo run -p exemel --features readonly-dom,xpath --example dom_read_only
cargo run -p exemel --all-features --example c14n_modes
```

| Area | Examples | Additional features |
| --- | --- | --- |
| Names and event storage | [Names](examples/core/names.rs), [retained event names](examples/core/event_names.rs) | None |
| Event reading | [Events](examples/reader/events.rs), [namespaces](examples/reader/raw_namespaces.rs), [selected fields](examples/reader/raw_tokenize.rs) | None |
| Parser policy | [Hardened reader](examples/reader/hardened.rs) | None |
| Chunks and encodings | [Encoded byte input](examples/reader/byte_chunks.rs), [UTF-16 output](examples/writer/encoded.rs) | `readwrite-dom` for UTF-16 output |
| XML 1.1 | [Character references](examples/reader/xml11.rs) | None |
| Document trees | [Construction](examples/dom/build.rs), [byte chunks](examples/dom/byte_chunks.rs), [ID lookup and edits](examples/dom/lookup_and_mutate.rs), [field queries](examples/dom/fluent_query.rs) | `readwrite-dom` |
| Read-only storage | [Direct construction and XPath](examples/dom/read_only.rs) | `readonly-dom`, `xpath` |
| Resource loading | [Catalogs](examples/dom/catalog.rs), [XInclude and recovery](examples/dom/xinclude_and_recover.rs) | `catalog`, or `readwrite-dom` and `xinclude`, respectively |
| XML writing | [Attributes](examples/writer/attributes.rs), [indentation](examples/writer/pretty.rs) | None |
| Rust field mapping | [Derive macros](examples/serialization/derive.rs), [namespaces](examples/serialization/namespaced.rs), [borrowed text](examples/serialization/borrowed.rs) | `readwrite-dom`. None for borrowed text |
| XPath | [Queries](examples/xpath/query.rs), [variables and namespaces](examples/xpath/variables.rs), [functions](examples/xpath/functions.rs) | `xpath`, `readwrite-dom` |
| XSLT | [Transformation and messages](examples/xslt/transform.rs), [keys and sorting](examples/xslt/keys_and_sort.rs), [numbered iteration](examples/xslt/for_each.rs) | `xslt` |
| Canonical XML | [Algorithms and comments](examples/c14n/modes.rs), [query and output pipeline](examples/misc/pipeline.rs) | `c14n`, `readwrite-dom`. The pipeline also requires `xpath` |
| XML Schema | [Validation](examples/xsd/validate.rs), [Rust generation](examples/xsd/generate.rs), [schema inference](examples/xsd/infer.rs) | `xsd` |
| Schematron | [Document and byte validation](examples/schematron/validate.rs) | `schematron` |
| XML signatures | [Caller-managed cryptography and coverage](examples/dsig/request_driver.rs) | `dsig` |

The file generator requires the path of an XSD file:

```sh
cargo run -p exemel --features xsd --example xsd_generate_file -- schema.xsd
```

The signature example uses a public test key and legacy HMAC-SHA1.
Do not copy its key or algorithm policy into a production application.
The examples return processing errors to the caller.
Where it applies, they make sure that the output matches the expected result.
Every example has a `run_succeeds` test, which calls the same `run` function as `main`.
`cargo test -p exemel --all-features --examples` runs these tests, so a changed result fails the test run.

## Tests

Standards test suites run when their component is enabled.
They do not require a separate Cargo feature.
To test all components, run this command:

```sh
cargo test -p exemel --all-features
```

Some tests depend on two external parts: the standards corpora and the system libxml2 library.
The corpora are stored with Git LFS.
By default, if one of these parts is missing, the test skips its comparison and prints a message.
To make a missing part fail the test, set one of these environment variables to `1`:

| Variable | Effect when set |
| --- | --- |
| `EXEMEL_REQUIRE_CORPUS` | A missing standards corpus fails the test that needs it. |
| `EXEMEL_REQUIRE_LIBXML2` | A missing libxml2 library fails the differential tests for the reader, XSD, and XPath. |

Run `cargo test -p exemel_derive_impl` to check the Rust code the macros generate and the errors they
report. The `exemel` integration tests compile and run the generated code. Doctests check that Rust
rejects invalid mappings and access to private storage without pinning compiler messages.

## Further reading

The API guides describe the supported behavior and limits of each module.
If a protocol requires specific features, use the conformance and traceability records.
Benchmark results are only in PERF.md.

| Document | Purpose |
| --- | --- |
| [DESIGN.md](docs/DESIGN.md) | Architecture and design decisions |
| [CONFORMANCE.md](docs/CONFORMANCE.md) | Standards coverage and how Exemel measures it |
| [TRACEABILITY.md](docs/TRACEABILITY.md) | Tests for specification requirements, and known gaps |
| [SECURITY.md](docs/SECURITY.md) | Threat model, security guarantees, and vulnerability reports |
| [SERIALIZATION.md](docs/SERIALIZATION.md) | The Rust values that XML mapping supports, and their XML forms |
| [PERF.md](docs/PERF.md) | Benchmark method and results |
