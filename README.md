# Exemel

Exemel is an XML library for Rust.
It reads, writes, queries, transforms, and validates XML.
It supports document trees, event streams, Rust type mapping, and XML signatures.
Exemel requires Rust 1.95 and forbids unsafe code.
It supports `no_std` with `alloc`.
File and blocking I/O adapters require `std`.

## Supported standards

Exemel implements these standards:

- XML 1.0 and XML 1.1, with Namespaces in XML and DTD validation
- XPath 1.0 and XSLT 1.0
- Canonical XML 1.0 and 1.1, and Exclusive XML Canonicalization
- XML Signature (XML-DSig Core 1.0)
- XML Schema (XSD) 1.0 and 1.1
- ISO Schematron (ISO/IEC 19757-3:2016)
- XInclude 1.1 and OASIS XML Catalogs

[CONFORMANCE.md](crates/exemel/docs/CONFORMANCE.md) gives the test corpus results for each standard, except XInclude and XML Catalogs.
It also lists every corpus case that does not pass.

## Get started

Add Exemel to `Cargo.toml`, and select the Cargo features that you need.
The default features are `std` and `derive`.
This example also enables `readwrite-dom` for editable documents and `xpath` for queries.

```toml
[dependencies]
exemel = { version = "0.1", features = ["readwrite-dom", "xpath"] }
```

```rust
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        "<list><item>a</item><item>b</item></list>",
    ))?;
    let items = XPath::compile("//item")?.select_nodes(doc.root().as_node())?;
    assert_eq!(items.len(), 2);
    Ok(())
}
```

`Document::parse` reads XML from an event reader.
An event reader produces parsed XML parts, such as tags and text, in document order.
`StringEventReader` reads a string.
With `std`, `IoEventReader` reads a file or a `std::io::Read` source.

To build a tree in code, edit a `Document` directly:

```rust
use exemel::dom::Document;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut doc = Document::new()?;
    doc.append_element_with("list", |list| {
        list.set_attribute("count", "2")?
            .append_element_with("item", |item| item.set_text("a"))?
            .append_element_with("item", |item| item.set_text("b"))
    })?;
    assert!(doc.to_xml_string()?.contains("<item>a</item><item>b</item>"));
    Ok(())
}
```

The closure returns its element view, and the outer call returns the parent for more edits.
If a closure returns an error, the edits before the error stay in the document.
These edits include the appended element.

## Document stores

Exemel has two document stores.
`Document` is an editable tree, and the `readwrite-dom` feature enables it.
`ReadOnlyDocument` is a compact tree for read-only access, and the `readonly-dom` feature enables it.
Neither store requires the other.
XPath, XSD, Schematron, and canonicalization work with either store.
To get a compact copy of an edited tree, call `ReadOnlyDocument::from_document`.

The [crate README](crates/exemel/README.md) lists every Cargo feature and shows the common tasks.
The [API documentation](https://docs.rs/exemel) gives the method contracts, examples, and limits.

## Documentation

The crate README and the API documentation describe how to use Exemel.
The documents in this table describe the design, the standards, security, and performance.
DESIGN.md describes the sans-I/O foundation.
In a sans-I/O design, the parser and the serializer do no I/O themselves.

| Document | Purpose |
| --- | --- |
| [DESIGN.md](crates/exemel/docs/DESIGN.md) | Architecture and design decisions, including the sans-I/O foundation |
| [CONFORMANCE.md](crates/exemel/docs/CONFORMANCE.md) | Standards conformance and how Exemel measures it |
| [TRACEABILITY.md](crates/exemel/docs/TRACEABILITY.md) | The tests for each normative specification feature, and the known gaps |
| [SECURITY.md](crates/exemel/docs/SECURITY.md) | Untrusted-input threat model, security guarantees, and vulnerability reports |
| [SERIALIZATION.md](crates/exemel/docs/SERIALIZATION.md) | The Rust values that XML mapping supports, and their XML forms |
| [PERF.md](crates/exemel/docs/PERF.md) | Benchmark method and results |

## Workspace layout

The workspace has one runtime crate and two crates for the derive macros.
It also has one corpus helper that Cargo does not publish.
The source of each runtime feature is in `crates/exemel/src/`.
The published crates use the MIT license.

| Package | Purpose |
| --- | --- |
| [`exemel`](crates/exemel) | The runtime crate: XML names in `model`, readers and writers in `stream`, and the `dom`, `xpath`, `xslt`, `xsd`, `schematron`, `c14n`, and `dsig` modules |
| [`exemel_derive`](crates/exemel_derive) | Derive macros for the `exemel::serialization` traits. The `derive` feature of `exemel` re-exports them. |
| [`exemel_derive_impl`](crates/exemel_derive_impl) | The code generation that the macro crate calls |
| [`exemel_test_corpus`](crates/exemel_test_corpus) | Test corpora and test helpers. Cargo does not publish this package. |

## Testing

Run all tests, including the external standards corpora:

```sh
cargo test --workspace --all-features
```

Loom tests different orders of operations across threads.
The workspace test command does not enable Loom.
Run the six synchronization models and four XPath budget models from the workspace root:

```sh
bash crates/exemel/scripts/test-loom.sh
```

The large corpus runners have separate `*_conformance` test binaries.
They cover XML, XSD, XPath, XSLT, Schematron, canonicalization, and digital signatures.
For a strict run, require both the corpora and the native libxml2 library.
Without libxml2, the XPath comparison skips even the scalar cases unless you set `EXEMEL_REQUIRE_LIBXML2=1`.

```sh
EXEMEL_REQUIRE_CORPUS=1 EXEMEL_REQUIRE_LIBXML2=1 cargo test -p exemel --all-features --test '*_conformance'
```

The normal component binaries retain the focused regression tests and small standards examples.
For example, `cargo test -p exemel --all-features --test xsd` runs the focused XSD tests.
The `*_stress` binaries retain large default-limit, headroom, and scaling checks.
They also run in ordinary full test runs:

```sh
cargo test -p exemel --all-features --test '*_stress'
```

`gamma.toml` excludes only `*_conformance` and `*_stress` binaries from mutation testing.
Compact work-charging, error-propagation, and security checks remain in the normal binaries.
The [conformance guide](crates/exemel/docs/CONFORMANCE.md) explains corpus setup and baseline updates.

## Prepare a release

The runtime crate contains the integration tests.
The macro crate uses the runtime crate to test its documentation examples.
Run all commands from the workspace root.

Use `cargo-hack` to build the library with each feature and only its prerequisites.
The command also tests the default features, all features, and no features.

```sh
cargo hack check -p exemel --lib --each-feature
```

Build the mutable store with the mapping macros and with XInclude, each without `std`:

```sh
cargo check -p exemel --lib --no-default-features --features derive,readwrite-dom &&
cargo check -p exemel --lib --no-default-features --features xinclude,readwrite-dom
```

Run the derive integration tests and the documentation examples:

```sh
cargo test -p exemel --all-features --test 'derive*'
cargo test -p exemel --all-features --doc
cargo test -p exemel_derive --doc
```

Set `version` in the root `Cargo.toml` to the release version.
Set the `=X.Y.Z` requirements of the workspace crates to the same version.
Then package all three publishable crates:

```sh
cargo package -p exemel_derive_impl -p exemel_derive -p exemel --locked
```

Cargo stages the selected workspace packages together.
So the package build can resolve sibling crates that are not on crates.io.
If packaging succeeds, publish the crates in dependency order:

```sh
cargo publish -p exemel_derive_impl --locked
cargo publish -p exemel_derive --locked
cargo publish -p exemel --locked
```

Wait until each package version is available on crates.io before you publish its dependent.
Do not upload the corpus helper. Its manifest sets `publish = false`.
After the upload, tag the published commit and push the tag:

```sh
git tag -a vX.Y.Z -m "Release X.Y.Z"
git push origin vX.Y.Z
```

Publish release notes on the GitHub Releases page for the `vX.Y.Z` tag, starting with the first release.
Describe the changes and migration steps for that version.
Link the release notes from the tag before you announce the release.
