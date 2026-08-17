# Exemel architecture

Exemel is a pure-Rust XML stack. It has a streaming parser and writer, a mutable DOM, a compact
read-only document store, XPath 1.0, and XSLT 1.0. It also implements Canonical XML (C14N), XML
Digital Signature (XML-DSig), and XInclude 1.1. It validates documents with Schematron and with a
supported subset of XSD 1.0 and 1.1. Derive macros generate code that maps XML to Rust types. The
parser accepts XML 1.0 and XML 1.1.

The workspace uses edition 2024 and has a minimum supported Rust version of 1.95. It has four
crates:

- The `exemel` crate is the runtime.
- The `exemel_derive` crate is the proc-macro facade. It delegates to `exemel_derive_impl`.
- The `exemel_derive_impl` crate is an ordinary library that holds the code generation for the
  derive macros.
- The `exemel_test_corpus` crate is an unpublished test helper. It holds vendored corpora,
  structured generators, and timing assertions.

The runtime crate is `#![no_std]` and uses `alloc`. Every crate root has
`#![forbid(unsafe_code)]`. Unsafe code in the shipped library exists only in third-party
dependencies.

This document describes how Exemel is built and why. These documents cover related topics:

- [PERF.md](PERF.md) holds the performance measurements.
- [CONFORMANCE.md](CONFORMANCE.md) records conformance with each standard.
- [SECURITY.md](SECURITY.md) describes the security model and how to report a vulnerability.
- [TRACEABILITY.md](TRACEABILITY.md) maps specification features to tests.

## Table of contents

- [1. Overview](#1-overview)
- [2. Design principles](#2-design-principles)
  - [2.1 Sans-I/O as the foundation](#21-sans-io-as-the-foundation)
- [3. Core vocabulary (`exemel::model`)](#3-core-vocabulary-exemelmodel)
  - [3.1 Names](#31-names)
  - [3.2 Text values](#32-text-values)
  - [3.3 Node kinds](#33-node-kinds)
  - [3.4 Positions and errors](#34-positions-and-errors)
  - [3.5 Shared XML algorithms](#35-shared-xml-algorithms)
- [4. The unified type system](#4-the-unified-type-system)
  - [4.1 Event vocabulary (the interchange bus)](#41-event-vocabulary-the-interchange-bus)
  - [4.2 Navigator (the cursor and read model)](#42-navigator-the-cursor-and-read-model)
  - [4.3 Sink (the write model)](#43-sink-the-write-model)
  - [4.4 Shared value traits](#44-shared-value-traits)
- [5. Streaming reader (`exemel::stream`)](#5-streaming-reader-exemelstream)
  - [5.1 Input model](#51-input-model)
  - [5.2 Tokenizer](#52-tokenizer)
  - [5.3 Namespace resolution](#53-namespace-resolution)
  - [5.4 Encodings and XML version](#54-encodings-and-xml-version)
  - [5.5 Entities and the internal DTD subset](#55-entities-and-the-internal-dtd-subset)
  - [5.6 Character-data and normalization rules](#56-character-data-and-normalization-rules)
  - [5.7 Well-formedness, limits, and hostile input](#57-well-formedness-limits-and-hostile-input)
  - [5.8 Configuration](#58-configuration)
  - [5.9 Secure-by-default parsing (XXE hardening)](#59-secure-by-default-parsing-xxe-hardening)
  - [5.10 Raw layer, streaming adapters, and projection](#510-raw-layer-streaming-adapters-and-projection)
  - [5.11 Lenient error-recovery mode](#511-lenient-error-recovery-mode)
- [6. Streaming writer (`exemel::stream`)](#6-streaming-writer-exemelstream)
- [7. Memory and allocation strategy](#7-memory-and-allocation-strategy)
  - [7.1 The node arena (`Vec<Node>`)](#71-the-node-arena-vecnode)
  - [7.2 Leaf payloads and names](#72-leaf-payloads-and-names)
  - [7.3 Element-name index](#73-element-name-index)
  - [7.4 Read-only compact store (`ro_store`)](#74-read-only-compact-store-ro_store)
  - [7.5 What is not pooled (and why)](#75-what-is-not-pooled-and-why)
  - [7.6 Choosing an owned string container](#76-choosing-an-owned-string-container)
- [8. Document model (`exemel::dom`)](#8-document-model-exemeldom)
  - [8.1 Nodes, references, and threading](#81-nodes-references-and-threading)
  - [8.2 Composable navigation axes](#82-composable-navigation-axes)
  - [8.3 Mutation API](#83-mutation-api)
  - [8.4 Direct fluent construction](#84-direct-fluent-construction)
  - [8.5 Typed value accessors](#85-typed-value-accessors)
  - [8.6 Namespace and identity queries](#86-namespace-and-identity-queries)
  - [8.7 Complete document structure](#87-complete-document-structure)
  - [8.8 Structural comparison and order](#88-structural-comparison-and-order)
  - [8.9 Deferred (streaming) construction](#89-deferred-streaming-construction)
  - [8.10 DOM-appending sink](#810-dom-appending-sink)
  - [8.11 Load and save configuration](#811-load-and-save-configuration)
  - [8.12 Annotations](#812-annotations)
  - [8.13 XInclude](#813-xinclude)
  - [8.14 XML Catalog](#814-xml-catalog)
- [9. XPath 1.0 engine (`exemel::xpath`)](#9-xpath-10-engine-exemelxpath)
  - [9.1 Data model](#91-data-model)
  - [9.2 Language](#92-language)
  - [9.3 Compilation and evaluation](#93-compilation-and-evaluation)
- [10. XSLT 1.0 processor (`exemel::xslt`)](#10-xslt-10-processor-exemelxslt)
  - [10.1 Stylesheet model](#101-stylesheet-model)
  - [10.2 Processing](#102-processing)
  - [10.3 Typed instruction cache (interpreter fast path)](#103-typed-instruction-cache-interpreter-fast-path)
- [11. Canonicalization (`exemel::c14n`)](#11-canonicalization-exemelc14n)
  - [11.1 XML Digital Signature (`exemel::dsig`)](#111-xml-digital-signature-exemeldsig)
- [12. Code generation and shape specialization (`exemel_derive`, `exemel::xsd`)](#12-code-generation-and-shape-specialization-exemel_derive-exemelxsd)
  - [12.1 Tier 1: specialized dispatch](#121-tier-1-specialized-dispatch)
  - [12.2 Tier 2: derive macros (`exemel_derive`)](#122-tier-2-derive-macros-exemel_derive)
  - [12.3 Tier 3: schema-driven generation and validation (`exemel::xsd`)](#123-tier-3-schema-driven-generation-and-validation-exemelxsd)
  - [12.4 Schematron validation (`exemel::schematron`)](#124-schematron-validation-exemelschematron)
  - [12.5 Robustness for unexpected content](#125-robustness-for-unexpected-content)
  - [12.6 Compiled writers](#126-compiled-writers)
- [13. Vectorization in the internal scanners](#13-vectorization-in-the-internal-scanners)
- [14. Native XML mapping](#14-native-xml-mapping)
- [15. Safety model](#15-safety-model)
- [16. Crate/workspace layout](#16-crateworkspace-layout)
  - [16.1 Deliberate API-guideline deviations](#161-deliberate-api-guideline-deviations)
  - [16.2 Deliberate behavior deviations](#162-deliberate-behavior-deviations)
  - [16.3 Canonical-trait audit](#163-canonical-trait-audit)
- [17. Testing and validation methodology](#17-testing-and-validation-methodology)
  - [17.1 Conformance corpora](#171-conformance-corpora)
  - [17.2 General document corpus](#172-general-document-corpus)
  - [17.3 Methods](#173-methods)
  - [17.4 Example suite](#174-example-suite)
- [Part II: Performance design](#part-ii-performance-design)
- [18. Streaming reader and DOM optimizations](#18-streaming-reader-and-dom-optimizations)
- [19. XPath optimizations](#19-xpath-optimizations)
- [20. XSLT optimizations](#20-xslt-optimizations)
- [21. XSD optimizations](#21-xsd-optimizations)
- [22. Allocation and data-structure decisions](#22-allocation-and-data-structure-decisions)
- [23. Techniques studied from .NET `System.Private.Xml`](#23-techniques-studied-from-net-systemprivatexml)

## 1. Overview

Exemel is an XML processing stack for Rust. It provides these components under one type system:

- A streaming reader (pull parser) with near-zero allocation.
- A streaming writer (serializer).
- A mutable in-memory document model (DOM) with a query and edit API.
- An optional compact read-only document store for fast navigation.
- An XPath 1.0 query engine.
- An XSLT 1.0 transformation processor.
- XML canonicalization (C14N).
- XML Digital Signature signing and verification over canonicalized XML.
- XInclude 1.1 processing and OASIS XML Catalog resolution.
- XSD and Schematron validation.
- Code generation for shape-specialized reading and writing.

The central idea is a unified type system. Consumers write code once against shared abstractions.
The same code runs on XML from a live stream or from a materialized document. Streaming aims at
high speed with minimal allocation. The byte-level algorithms are SIMD-friendly wherever possible.

## 2. Design principles

Eight principles guide the design of Exemel. They shape both the code and the public API.
Section 2.1 explains principle 6 in detail. The principles are:

1. Three abstraction layers unify the stack. One event vocabulary, a cursor (navigator) trait, and
   a sink trait connect streaming and materialized data. So transformation code composes across
   sources and destinations.
2. Streaming allocates almost nothing. The parser reads in-memory input in place, and event
   payloads borrow directly from the input buffer. Allocation happens only when it is necessary:
   for reference expansion, transcoding, or text that crosses a chunk boundary.
3. Vectorization comes first. Byte-scanning and byte-transforming algorithms keep the common case
   branch-light and suitable for SIMD. A portable scalar fallback also auto-vectorizes well.
4. The DOM keeps allocation low. It stores nodes in an arena (`Vec<Node>`) with private
   `NodeIndex` links. It interns all names to `u32` `Atom`s, so name equality is an integer
   compare. It stores mutable character values as compact spans in one document-owned text arena.
5. Shipped code contains no unsafe code. Every first-party crate root has
   `#![forbid(unsafe_code)]`. This includes the private SIMD scanners, which are thin `memchr`
   wrappers. Unsafe code in the shipped library exists only in third-party dependencies.
   Development-only targets, such as tests, can use unsafe code with a documented safety
   justification (see `SECURITY.md`).
6. The foundation is sans-I/O, and I/O is a convenience layer. Section 2.1 describes this
   principle. It organizes the whole stack and is not only a property of the reader.
7. Tests make correctness measurable and enforce it. Conformance suites, fuzzing, and
   differential tests gate the work. The differential tests compare generated code with the
   generic path and run reader and writer round trips.
8. The core builds with `no_std`. The core types, the DOM, and the query and transform engines
   need only `core` and `alloc`. The default `std` feature adds the I/O adapters, file reading,
   and the encoded-byte sessions of the higher layers (see §16). The derive proc macro runs on the
   host with `std`.

### 2.1 Sans-I/O as the foundation

Exemel is a sans-I/O XML stack. The parser and the serializer are pure, resumable state machines.
They never perform I/O and never block. They do not know where bytes come from or where they go.
Any code that touches a slice, an `io::Read`, an `io::Write`, or an async executor is a
convenience layer on top of that core.

This principle describes the foundation. It is not an optional mode. It has these consequences
for the code and the public API:

- The core is the product, and the adapters are utilities. `StringEventReader`, `ByteReader`,
  `IoEventReader`, and `IoEventWriter` are facades. None of them holds its own parser or
  serializer logic. None of them has a code path that the core lacks. A feature that exists in
  only one adapter is a design defect.
- The caller drives the core, and the core never drives the caller. The caller feeds bytes and
  asks for progress. The core answers with events, `NeedMore`, completion, or an error. It never
  calls back into I/O for more input. This rule also covers second documents. A reader built
  with `ByteReader::with_resource_requests` does not fetch an external DTD subset or entity.
  It suspends with `ReaderItem::Resource(request)`. The caller loads the resource and answers the
  request with `provide`, `unavailable`, or `fail`. The byte-fed DOM sessions expose the same
  requests through `ParserItem::Resource`. Their requests borrow the operation and use the
  reader's single-use answer methods. Whole-document constructors answer these requests through
  a borrowed `LoadHandler`. The parser keeps no resolver callback and loads no resources itself.
  So one engine serves blocking, non-blocking, async, and I/O-free callers without a parallel
  implementation for each.
- The caller passes buffers in, and the core does not own them. The tokenizer takes the input
  buffer as a parameter and returns events that borrow from it. Because of this, zero-copy
  in-memory reading (principle 2) survives as a facade. Events from `StringEventReader<'a>`
  borrow the caller's buffer for as long as the caller holds it. `ByteReader` and
  `IoEventReader` convert event text to owned text before they reuse their internal decode
  buffers. A core that owns its buffer must copy at every chunk boundary, and zero-copy reading
  is then impossible.
- The caller owns buffering, flushing, and scheduling. The caller decides when to supply input
  and when to drain output. This makes bounded memory possible. The caller expresses
  backpressure, and the stack does not impose it.
- Support for `no_std` follows from the design. A core that performs no I/O needs no I/O traits.
  So the `std`-gated adapters only add capability (principle 8).

The practical test of this principle is simple. Every capability must be reachable without an
I/O trait. Both cores pass this test. The private `PushReader` is the parsing engine.

`EventWriter` owns event ordering and the shared serializer. `StringEventReader`,
`IoEventReader`, and `IoEventWriter` add input or output handling to these cores. Parsing,
escaping, indentation, namespace scoping, and validation all live in the cores. So a facade
cannot get behavior that the core lacks.

`PushReader` works with the token-level `RawReader` and does not compete with it. Both report
`Event`, `NeedMore`, `Eof`, or `Error` against a caller-supplied buffer. `RawReader` reports raw
tokens, and `PushReader` reports fully parsed events. `PushReader` can also report
`NeedResource`.

The private `PushWriter` implements `Sink`. So the two cores compose directly
into a byte-in, byte-out pipeline. Neither side buffers the whole document.

The rule stops at whole-artifact loading. The streaming cores meet the test above, and the rule
ends there by design. The layers above still load whole artifacts:

- XSD `import`, `include`, `redefine`, and `override` use caller-driven `Schema::compile`
  location requests. The caller answers them with parsed DOMs.
- XSLT `document()`, `xsl:import`, and `xsl:include` suspend with requests. The caller answers
  them with parsed navigators.
- OASIS catalog parsing loads referenced catalog documents through a caller-supplied resolver
  callback.
- XInclude uses a caller-driven `XIncludeSession`. The session discovers requests and resumes
  when the caller supplies XML or text.

Opt-in document loading runs an event engine after the parser reads the whole main document.
This engine shares the request and cancellation protocol with in-place expansion. It builds
either document store directly.

Resource requests carry decoded DTD or entity text. Compiler document requests carry parsed
navigators. Callers control loading and access policy at both boundaries. Nested references
produce more requests as the engine discovers them. There is no preliminary scan and no
full-document replay.

The parser remembers resource answers for the current document. So retries after a refill or a
suspension can make progress. This internal request state is not a public prefetch cache. A
caller that already holds resource text can supply it directly through `ResourceRequest::provide`.

Tree construction uses the same parsing engines. `ByteParser` and `ReadOnlyByteParser` keep each
encoded input in a scoped operation. They reuse `ByteReader` for decoding, resource requests,
cancellation, and consuming finalization. Their shared construction engine selects
`DocumentSink` or the compact builder. Finalization absorbs DTD metadata before it produces the
document.

`EventParser` and `ReadOnlyEventParser` accept borrowed, parsed events. They make sure that the
document structure is correct before filtering, and they keep the first failure. Their consuming
`finish` requires a complete document. It returns `DocumentFinish`, which yields inclusion
requests or the completed document through `next_item`. The `append_events` method on a document
or a mutable node accepts a whole document or one element subtree. No event interface invents
DTD metadata that its input does not contain.

`ReadOnlyByteParser` appends directly to compact storage. It does not build a mutable tree first.
`Document::parse` and `ReadOnlyDocument::parse` consume `EventReader` sources. They build the
matching storage directly and apply document finalization.

Both stores also provide `parse_str(impl AsRef<str>)` and `parse_bytes(impl AsRef<[u8]>)`.
The string constructor uses the native parser and default loading configuration.
The byte constructor detects the encoding, including UTF-16, before parsing.
Both constructors preserve the XML version and DTD metadata.
`StringEventReader::from_utf8` remains a UTF-8-only borrowed constructor.

`IoEventWriter` writes events to any
`io::Write` destination. Both document stores use it for `write_file`. They do not collect the
complete XML output first.

Parser sessions borrow `DocumentOptions`. Whole-document constructors borrow
`DocumentLoadOptions`. Output entry points that finish during the call borrow `WriterOptions`.
Chunk iterators keep their configuration, so `to_chunks_with_options` takes `WriterOptions` by
value.

Both stores provide byte collectors, UTF-8 string collectors, synchronous I/O, and `write_file`.
`write_file` creates or truncates the destination directly with `File::create`, writes XML through
a `BufWriter`, and flushes it. It does not perform atomic replacement; callers that need atomic
updates stage a temporary file and rename it themselves.

Whole-document output requires one top-level element by default. `WriterOptions::with_fragments`
allows empty or multi-root content without document boundaries, a declaration, or a doctype.
Byte, chunk, and file output enforce the same structural rules.

The chunk iterators borrow the source document. They return
owned `BytesView` values through caller memory. Chunks contain at most 65,536 bytes by default.
Working memory tracks the largest serialized event and the open elements.

Event traversal also
keeps namespace state. It can copy the source name table to synthesize namespace prefixes. An
output error appears once and ends iteration. Early drop does not change the document. Mutable
serialization keeps a fast path (`PrevalidatedPushWriter`) for eligible trees.

## 3. Core vocabulary (`exemel::model`)

The `exemel::model` module exposes the shared XML types that higher modules use. Its types are
always available, even without default features. Positions and errors stay at the crate root.
Reader adapters and event decoding helpers live in `stream`.

The model exports the event types `XmlEvent`, `EventKind`, `Attribute`, `Attributes`,
`NamespaceBinding`, and `Namespaces`. It also exports the metadata types `Declaration`,
`DoctypeInfo`, `AttributeDefaultDecl`, `DeclaredIdAttribute`, `EventOrigin`, and `XmlSpace`. The
name types are `QName`, `ExpandedName`, and `XmlName`. `XmlText` and `NodeKind` complete the set.

Public names borrow strings from their source. `Atom` and `Interner` are private storage types.
Public events lend name and value views. They do not copy the native interned names. The private
interner uses `internity` or `alloc`'s `BTreeMap` (§3.1), and the URI resolver uses `memchr`.

### 3.1 Names

XML names are namespace-qualified. The public API has three borrowed name types:

- The `ExpandedName { namespace: Option<&str>, local: &str }` type is the identity of an element
  or attribute after namespace resolution. All name matching in the engines (XPath, XSLT, and
  code-generation dispatch) uses expanded names. It never uses prefixes, because a scope can
  rebind a prefix.
- The `QName { prefix: Option<&str>, local: &str }` type is the lexical form as written.
  Serialization uses it to round-trip names faithfully.
- The `XmlName` type carries the local name, the namespace URI, and the prefix together. Events
  and Rust type mapping use it. Its equality includes the prefix.

Inside the crate, `QName` and `ExpandedName` have atom-based forms in `crate::name`. Their fields
are interned `Atom`s. So internal name equality is an integer compare.

Names repeat often across a document. So Exemel uses a private interner that maps each distinct
string to a small integer `Atom`. The interner has these properties:

- Interning gives O(1) integer equality and hashing, with no string compares in hot paths. It
  stores one copy of each distinct string.
- Atoms are dense `u32` indices. With the `exemel_seeded_hash` cfg, the interner is an
  `internity` lexicon: a slab of bytes plus a hash index from string to `Atom`. The read path
  resolves an atom through an offset table into the slab, not through a stored `&str`. Without
  that cfg, the interner uses an ordered map (`BTreeMap`) with shared string storage.
- Read-only documents freeze the lexicon. Freezing drops the deduplication hash table and keeps
  dense atom numbering. The frozen `LocalReader` is stored inline, with no outer allocation and
  no virtual dispatch. A sorted index of 4 bytes per atom keeps string-to-atom lookup.
- Five well-known atoms are pre-interned as associated constants. They are the empty string,
  `xml`, `xmlns`, the XML namespace URI, and the xmlns namespace URI. Code compares against them
  without a lookup.
- Each parse or document owns its interner. This bounds the interner lifetime and makes bulk
  teardown cheap. A document and the reader that produced it can share one interner to avoid
  re-interning.
- An interner can have a limit on its distinct strings and on their total bytes. A reader sets
  these limits from `ReaderOptions` (§5.8). The interner checks them only when it adds a new
  string, so a lookup of a known string does no extra work.
- Atoms are comparable only within one interner. XSLT and Schematron combine the interners of
  the source and of their working documents into one interner. They translate the atoms of each
  source (`merge_atoms`), so expanded-name equality stays an integer compare. Public navigators
  and events expose names as strings, so names from different sources compare as strings.

The interner resists hash collisions by design, at a cost. Under `std`, ahash 0.8 seeds its
`RandomState` from the entropy source of the operating system through getrandom. On the targets
where this seeding works, the interner's hash index uses that randomly seeded
`ahash::RandomState`.

On other targets, and without `std`, the interner uses a `BTreeMap` and no
hashing. One example is `wasm32-unknown-unknown`, where ahash falls back to fixed seeds.
`Cargo.toml` declares ahash, with its `runtime-rng` feature, only for the targets that getrandom
supports. For the same targets, `build.rs` sets the `exemel_seeded_hash` cfg that selects the
backend.

Element and attribute names are attacker-controlled in every parsing scenario. `SECURITY.md`
treats documents as hostile input. A fast, predictable hasher lets a crafted document degrade
interning to quadratic time.

The keyed hasher is slower than an unkeyed hasher at the interner itself. In end-to-end parsing,
the difference is small. The reason is the short-name cache in front of the lexicon
(`crates/exemel/src/interner/interner.rs`).

The cache has 256 sets of 2 ways for names of 1 to 8
bytes. It absorbs almost all interning traffic, so the hash index serves mainly the names that the
cache misses. The cache is not redundant. It makes the conservative hasher affordable. Exemel
accepts a small parse cost to keep hash-DoS resistance against untrusted names. The ordered
backend gives the same guarantee without random seeding, at the cost of O(log n) lookup.

### 3.2 Text values

Events carry text payloads as `XmlText<'a>`, a copy-on-write text representation:

```
enum XmlText<'a> {
    Borrowed(&'a str),   // points into the input buffer (zero-copy)
    Owned(Box<str>),     // produced by decoding/transcoding
}
```

Consumers see a uniform `&str` through `as_str` and `Deref`. The variant affects only ownership
and allocation. Equality and hashing compare the string content. The mutable DOM stores
character values as spans in its document-owned text arena (see §7.2).

### 3.3 Node kinds

```
enum NodeKind {
    Document, Element, Attribute, Text, CData, Comment,
    ProcessingInstruction, DocumentType, Namespace,
}
```

`NodeKind` names the kind of each node in a tree. `Namespace` models an in-scope namespace
binding as a first-class node. Navigation and XPath use these nodes to expose the namespace axis.

### 3.4 Positions and errors

Every `Error` reports a `Position { byte_offset: usize, line: u32, column: u32 }`. Line and column
start at 1, and the column counts Unicode scalar values. `Position::START` is the start of an
input.

The parser maintains only the byte offset as it consumes bytes. It derives the line and column
when it builds an error. It scans the consumed bytes from a base that it keeps at the start of its
buffer. A running per-byte counter costs parse time on well-formed input, which never reads it. A
streaming reader can discard a consumed prefix before an error occurs. So before each compaction,
the reader carries the base forward across the bytes that it drops.

`Error` is a struct with private fields. It holds a kind, a position, optional context text, and
an optional source error. With `std`, it also holds an I/O error kind and a backtrace. `Error`
keeps its fields in one box. `Error` and `Result<(), Error>` are each one pointer wide.

```
pub struct Error { inner: Box<Inner> }
struct Inner {
    kind: ErrorKind,
    position: Position,
    context: Option<Box<str>>,
    source: Option<Arc<dyn error::Error + Send + Sync>>,
    #[cfg(feature = "std")] io_error_kind: Option<io::ErrorKind>,
    #[cfg(feature = "std")] backtrace: Backtrace,
}
pub(crate) enum ErrorKind {
    UnexpectedEof, MalformedTag, MismatchedEndTag, UndeclaredPrefix,
    DuplicateAttribute, InvalidChar, InvalidEncoding, EntityLimitExceeded,
    InvalidEntityReference, InvalidXmlDeclaration, InvalidName, ...
}
#[non_exhaustive]
pub enum ErrorCategory {
    InvalidInput, UnsupportedFeature, ResourceLimit, Cancelled, InvalidState, Io,
}
```

`ErrorKind` is private to the crate. Callers identify an error with the `is_*` methods, such as
`is_malformed_tag`. They classify it with `Error::category`.

`ErrorCategory` is
`#[non_exhaustive]`, like the other growable public enums. So an added category is a compatible
API extension. `Error::with_context` adds context text, and `Error::with_source` adds a
source error. `Display` escapes control characters and shows at most 1,024 context bytes. It never
includes the backtrace.

The other error types follow one rule: `Display` never repeats the message of the error that
`source()` returns. A wrapper that adds nothing, or adds only a location or a path, is
transparent. It prints the wrapped error, and `source()` returns the source of the wrapped error.
A wrapper that adds its own description prints only that description, and `source()` returns the
wrapped error. An error that collects several errors prints all of them and returns no source.
`Error` is the exception. Its context is free text. When code converts another error into an
`Error`, the context names that error and `source()` keeps it.

### 3.5 Shared XML algorithms

Small, specification-sensitive algorithms that the crate shares live next to the root vocabulary.
They are internal modules. The modules are:

- The `chars` module is the internal XML 1.0 and 1.1 classifier for characters, names, literal
  characters, and whitespace. The reader, the writer, and the higher layers share its tables and
  predicates.
- The `escape` module defines `EscapeConfig { attr, escape_gt, ws }` and `WsEscape`. It has the
  presets `XML_TEXT`, `XML_ATTR`, `C14N_TEXT`, and `C14N_ATTR`. Its functions are `escape_byte`,
  `escape_char`, and `write_escaped`. The writer, the XSLT result writer, and the canonicalizer
  each keep their own output strategy. They share the same escaping decisions.
- The `uri` module implements a focused RFC 3986 resolver (`resolve`). C14N 1.1 `xml:base`
  fix-up, XML Catalog resolution, and XInclude use it. The reader, the DOM, and schema loading
  also resolve base URIs with it. It handles relative base chains without a general-purpose URI
  crate. Its `combine_bases` helper joins a chain of `xml:base` values. Only benchmarks and tests
  call `combine_bases`.

## 4. The unified type system

Three layers connect streaming and materialized data. They are the event vocabulary, the
`Navigator` trait, and the `Sink` trait. Public consumers program against the events and
`Navigator`, not against concrete containers. `Sink` is internal to the crate. Small shared traits
complete the system (§4.4).

### 4.1 Event vocabulary (the interchange bus)

Events are the common exchange format. The reader produces events. The writer and the DOM builder
consume them, and the DOM can replay itself as events. So read, transform, and write pipelines and
DOM-to-stream conversion all use one mechanism.

Inside the crate, the native event is `XmlEvent<'a>`. It names elements with interned atoms:

```
enum XmlEvent<'a> {
    StartDocument { declaration: Option<Declaration> },
    StartElement  { name: QName, expanded: ExpandedName,
                    attributes: Vec<Attribute<'a>>, namespaces: Vec<NamespaceBinding>,
                    empty: bool },
    EndElement    { name: QName, expanded: ExpandedName },
    Text(XmlText<'a>),
    EntityReference(XmlText<'a>),
    CData(XmlText<'a>),
    Comment(XmlText<'a>),
    ProcessingInstruction { target: XmlText<'a>, data: XmlText<'a> },
    Doctype(DoctypeInfo<'a>),
    EndDocument,
}
```

In the native event, `'a` is the lifetime of the input, not of a borrow of the reader. A native
event stays valid for as long as the input does. Code in the crate can hold it across the next
pull, collect it into a `Vec`, or keep it for the rest of the parse. Payloads still borrow the
input where they can.

`XmlText<'a>` and `Attribute<'a>` point into it. Only a value that needs
entity expansion or attribute-value normalization is copied. So this is a retainable event, not
an owned event. `PushReader::next_owned_event` converts event text to owned storage. Native names
are atoms, so a consumer resolves them with the interner of the reader that produced them.

The public event is `model::XmlEvent<'names, 'input>`. It wraps a native event and the interner
that resolves its names, or it holds a public `EventKind`. Its `kind()` method returns an
`EventKind<'_>` with borrowed names and values. Text can borrow the input for `'input`.

Names
borrow the reader for `'names`. Public readers lend their events.
`EventReader::next_event(&mut self)` returns `Option<Result<XmlEvent<'_, 'input>>>`. A caller
consumes each event before it advances the reader. `ByteReader` and `IoEventReader` yield events
with owned text.

The native `StartElement` uses two `Vec`s, although the rest of the design avoids allocation. The
`Vec`s make the retainable contract above possible. A borrowed view into a per-element scratch
area becomes invalid at the next pull. Native events then must become a lending iterator.

A
`SmallVec` keeps the contract and avoids the allocation for small elements. The measurements do
not justify that change. The reader sizes the vectors exactly, not to an upper bound. An upper
bound allocates for elements whose attributes are all namespace declarations, and those vectors
end up empty. Exact sizing lowers peak bytes and does not change the allocation count.

Inside the crate, the raw layer (§5.10) avoids materializing unused attributes. `RawReader`
yields `RawAttrs<'a>`, a lazy view over the unparsed attribute region. External callers use
`StringEventReader` for parsed events.

### 4.2 Navigator (the cursor and read model)

`exemel::dom::Navigator` is the random-access read abstraction. It requires the `dom` feature. The
mutable DOM, the read-only store, and custom trees in a `SourceDocument` all implement it. Every
read-only consumer is generic over it. The XPath engine, canonicalization, and XSD instance
validation run the same way on `Document` and `ReadOnlyDocument`. Differential tests for each of
these engines make sure that both stores give the same results.

The trait is `pub trait Navigator: StorageDispatch + Sync`. The private `StorageDispatch`
supertrait seals it. A blanket implementation covers each private `NodeStorage` type that is
`Sync`.

`Navigator` has no structural cursor methods. It has `root`, `resolve`, `as_navigator`,
`for_each_declared_id_attribute`, and document metadata such as `base_uri` and `declaration`.
Navigation goes through `NodeRef`. It offers `parent`, `first_child`, `next_sibling`, `children`,
`descendants`, `ancestors`, `qname`, `expanded_name`, `string_value`, and `document_order`.
`NavigatorExt` adds `node(handle)`, `document_element()`, and `element_by_id(id)`.

Every navigator identifies nodes by `NodeHandle`. There is no associated cursor type. Source-bound
node views (`NodeRef`) expose borrowed name strings, `pi_target`, `namespace_node_name`, and
`namespace_binding`.

The private `NodeStorage` trait keeps the interned names. It also has
overridable `element_by_id` and `descendant_elements_named` lookups. Their defaults walk the tree.
The mutable DOM overrides both with its indexes, so the fast paths survive the generalization. The
read-only store overrides `element_by_id` with its ID index.

A custom tree implements the public `NodeProvider` trait. `SourceDocument::new(provider)` wraps it
as a `Navigator`. The core of the provider protocol is:

```
trait NodeProvider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle));
    fn root_handle(&self) -> NodeHandle;
    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError>;

    // structural moves (Ok(None) if absent)
    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn next_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn first_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;
    fn next_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError>;

    // identity and order (default methods compare handles)
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> Result<bool, NodeAccessError>;
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError>;

    // data
    fn expanded_name(&self, node: NodeHandle) -> Result<Option<ExpandedName<'_>>, NodeAccessError>;
    fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError>;
    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError>; // XPath string-value
    // pi_target, namespace_node_name, namespace_binding, and metadata defaults ...
}
```

Every navigator supports node identity (`same_node`) and a total `document_order`. XPath node-set
semantics, union, `id()`, and XSLT keys and sorting depend on them. A provider overrides
`document_order` when its handle order differs from document order. The implementation contract
is:

- A `NodeHandle` stays stable for the lifetime of its node. It never silently aliases a different
  node after a removal. The read-only store is immutable, so it meets this rule trivially. The
  mutable DOM keeps each arena index for the lifetime of the document (§7) and never reuses the
  identity of a removed node.
- Both stores make sure that a handle carries their document tag before they access a node. They
  reject foreign handles. A custom provider rejects foreign or unknown handles with
  `NodeAccessError::InvalidHandle`. It keeps handles, links, names, and metadata stable while a
  `SourceDocument` holds it. It can map stable handles to separate physical storage slots.
- The read-only store is built in preorder, so its arena indices follow document order. A
  pristine mutable tree compares indices the same way. After structural edits, the mutable store
  uses cached order ranks with `std` and a structural comparison without `std`. Both stores
  reject foreign handles before they compare node order. XPath uses this comparator to sort and
  deduplicate node sets.

`Stylesheet::transform` borrows a navigator and does not copy its source tree. Whitespace
stripping hides source nodes through a view. Secondary documents and result-tree fragments use a
separate arena (§10).

For general XSLT, `Stylesheet::transform` and `transform_with_options` create a `DocTransformer`.
It borrows a navigator and implements `Iterator<Item = Result<TransformationItem>>`. Items contain
owned output chunks, owned messages, or owned document requests.

The caller answers each request
before it resumes iteration. This rule also applies when the caller loads a document across an
`await`. An unanswered request ends iteration with an error. The transformer rejects late answers
after a failure or a drop. An error appears once, and then `next()` returns `None`.

Both factories take the destination's `bytesbuf::mem::Memory` provider as their last argument.
Output chunks are owned `BytesView` values that this provider backs directly. They are not
borrowed slices or copies of serialized staging buffers. Views can outlive the driver and can be
segmented. They stay valid across subsequent iterations.

`TransformationOptions::with_output_format` selects `Xml`, `Html`, or `Text` and overrides the
stylesheet's method. Without an override, an explicit stylesheet method applies. `transform` uses
the default `TransformationOptions`, which have no override. Without either method, the serializer selects HTML
when the first element is a namespace-free `html` element.

No non-whitespace text can come before
that element. Otherwise, the serializer selects XML. The shared serializer holds leading
whitespace, comments, and processing instructions until it makes that choice. It then serializes
this prefix with the selected method before it releases output. It does not build a hidden result
DOM. Format selection belongs to `TransformationOptions`, not to a mutable driver setter.

Secondary-document requests suspend the instruction and XPath evaluation futures that need the
document. An answer resumes the retained operands and focus. It does not rerun the
transformation.

Requests own their pending answer operation, not the source navigator, so a caller
can hold them across an `await`. They accept parsed navigators. The transformer caches loaded
locations and unavailable answers. All I/O and parsing policy stays with the caller.

General XSLT has no public collecting path. XML signature processing collects its required octet
result internally. For the restricted streaming subset, `StylesheetForStreaming::transform_reader`
drives an `EventReader`. It collects output and messages into a `TransformationResult`.

The restricted `EventTransformer` accepts caller-supplied XML events through `push(&event)`. It
builds no instance DOM and no general-XSLT workspace. `StylesheetForStreaming::transform_events`
creates it. The caller keeps its reader.

`StringEventReader` and `IoEventReader` provide parsed
input. The `events()` method on a document, or on a typed document or element view, adapts either
DOM representation without reparsing. It returns `dom::Events`, a lending reader that implements
`EventReader`. Its event names borrow the reader until the next advance. Namespace repair can
extend a private name table without changes to the source document.

The caller configures reader limits and external-resource policy. The transformer enforces its
record and event limits after it receives events, not inside the reader. Each push returns a
`TransformationItems` iterator that borrows the session and the event. Its items are
`Result<TransformationItem>`.

The caller exhausts it before it supplies another event. An
`EndDocument` push yields any closing-wrapper bytes before exhaustion. After the caller drains the
iterator, retained record data does not depend on the event lifetime. `finish()` confirms that the
`EndDocument` push succeeded and closes the session. It produces no more output.

All XSLT processors yield the same `TransformationItem` enum. `Output` owns serialized bytes.
`Message` owns the string value of an `xsl:message`. Only `DocTransformer` yields `Document`
requests.

The producer suspends after each item and keeps no completed messages. Before a message,
it drains the serialized bytes that it already produced. A terminating message comes before the
terminal error. Items delivered before a failure stay valid.

The restricted compiler accepts messages in root and record templates. Message bodies accept
text, literal elements, nested messages, and record field or attribute values. Root messages
cannot select fields. Message bodies cannot apply templates. Message construction is limited to
1 MiB of cumulative text and 1,000,000 rendering steps per transformation.

The restricted byte and event factories take the same optional `OutputFormat` through
`StreamingTransformationOptions`. Callers feed reader events through `transform_events` and
deliver output chunks to their destination. All three formats use the shared result serializer.
This includes HTML void elements, boolean attributes, raw script and style text, and head
metadata.

The restricted subset has no automatic method selection. A compiled plan can lack an
output method, but then the start of a transformation requires an override. Without an effective
method, the start fails before any output. This does not widen the record grammar or the
configuration subset. Indent, encoding, doctype, CDATA-section, and media-type configuration stay
unsupported.

`ByteTransformer` (with `std`) accepts encoded byte chunks. It uses the same incremental decoder
(`DecodeBuffer`) as `ByteReader`, `IoEventReader`, streaming XSD, and streaming Schematron. Chunk
boundaries can split BOMs, declarations, or characters. Each `push(&[u8])` returns the same
output iterator type.

`finish()` also returns `TransformationItems`. It flushes decoding before
the parser reaches end of input, and it emits the closing wrapper. An error appears once, and then
the iterator stays exhausted. The session keeps its failure. Callers can await between owned items
without callbacks.

Neither factory emits items. Input iteration drives wrapper serialization and message execution.
Rendering suspends at output and message boundaries and does not accumulate a producer output
queue. This is also true within large text and attribute values.

Submitted byte slices have no
per-push size limit. Decoding uses pieces of at most 8,192 bytes. XML events stay limited to
128 KiB and retained records to 64 KiB.

Owned output views can span multiple slices. They survive subsequent iterations, the drop of the
iterator or the session, and the destruction of sources and the memory provider. Callers account
separately for bytes produced and bytes delivered. When a caller retains views or writes only part
of a view, the producer buffers no additional output.

A drop of an unpolled or unfinished input or
finalization iterator cancels the session. This is true even after the final output or message,
if the iterator is not yet exhausted. Processing and cancellation failures are sticky. Subsequent
operations keep the original error. Only caller-retained items keep completed output or messages.
Active message bodies need storage in proportion to their content and nesting, not a fixed chunk
buffer.

### 4.3 Sink (the write model)

The crate-private `Sink` trait consumes events. The streaming writer (`PushWriter`) implements it
to emit bytes. The DOM builders (`DocumentSink` and `RoBuilder`) implement it to materialize a
tree. A DOM-appending adapter (`AppendSink`) implements it to splice events into an existing
subtree. The reader emits events and any `Sink` consumes them, so transforms do not depend on the
source or the destination.

```
trait Sink {
    type Error;
    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Self::Error>;
    fn doctype(&mut self, name: &str, public_id: Option<&str>, system_id: Option<&str>) -> Result<(), Self::Error>;
    fn start_element(&mut self, prefix: Option<&str>, local: &str,
                     attributes: &[SinkAttr<'_>], namespaces: &[SinkNs<'_>]) -> Result<(), Self::Error>;
    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), Self::Error>;
    fn text(&mut self, text: &str) -> Result<(), Self::Error>;
    fn cdata(&mut self, text: &str) -> Result<(), Self::Error>;
    fn comment(&mut self, text: &str) -> Result<(), Self::Error>;
    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Self::Error>;
    fn end_document(&mut self) -> Result<(), Self::Error>;
    // event-origin hooks for the DOM builders ...
}
```

`SinkAttr { prefix, local, value }` and `SinkNs { prefix, uri }` carry borrowed strings.

### 4.4 Shared value traits

Exemel has no shared element-view trait. Generic code reaches both kinds of source through two
public traits. `EventReader<'input>` is the event source trait.

`StringEventReader`,
`IoEventReader`, and `dom::Events` implement it. So event consumers such as `Document::parse`
and `FromXmlEvents::from_events` accept a live stream or a document replay. `Navigator` (§4.2)
gives random access to either document store. For scalar values, `FromXmlValue` parses XML text.
Typed DOM accessors and derived scalar fields use it. `ToXmlValue` formats a scalar value as XML
text or as an attribute value.

## 5. Streaming reader (`exemel::stream`)

`stream::ByteReader` is the main public reader. A caller feeds it encoded bytes in chunks, and it returns XML events.
The `stream` module also exports `ReaderItem`, `ReaderItems`, `ResourceRequest`, `ReaderOptions`, and `DtdPolicy`.
The event types, attribute declarations, and whitespace metadata, such as `XmlEvent`, `EventKind`, `AttributeDefaultDecl`, and `XmlSpace`, are in `model`.

The private `reader` and `writer` modules hold the shared implementation.
Event reading, event writing, and serialization need no Cargo feature. The I/O adapters need `std`.

`stream::adapters` holds the `EventReader` trait and `StringEventReader`.
With `std`, it also holds `IoEventReader`, which reads from a blocking `io::Read` source or from a file.
The same module holds the output adapters `BytesWriter` and, with `std`, `IoEventWriter` (§6).
The `stream` module does not export these adapter types a second time.
Document builders and document I/O are in `dom`.
Mapping traits and derives for Rust types are in `serialization`.

The reader constructors process the internal DTD (Document Type Definition) subset without requesting external resources.
`ByteReader::with_resource_requests` and `EventReader::next_event_with_resources` let the caller load external resources (§5.9).
`serialization::Records` maps each direct child of the document element to a Rust value.
Its `from_reader` and `from_reader_with_options` constructors require `std`.
The second constructor takes `serialization::ReadOptions`, which holds the parser configuration and the per-record mapping limits.

The parser is a resumable state machine that reads from a buffer.
It is the sans-I/O core of §2.1. Sans-I/O means that the parser does no input or output of its own and never blocks.
The caller gives it text and asks it to make progress.
The parser answers with an event, a request for more input, a resource request, the end of the document, or an error.

Every reader in this section is a wrapper over this one core.
`ByteReader`, the in-memory `StringEventReader`, and the blocking `IoEventReader` hold the same parser with different buffering strategies.
The pull interface that most callers use is a convenience over the push engine. It is not a separate parser.

### 5.1 Input model

`PushReader` is the private parsing engine. The caller gives it a buffer and a flag that tells whether more input can follow.
It answers with a `PushReaderStep`. The five variants are `Event`, `NeedMore`, `NeedResource`, `Eof`, and `Error`:

```
impl PushReader {
    // parse the next event out of `input`; `complete` says whether more bytes may still follow
    fn next_event<'b>(&mut self, input: &'b str, complete: bool) -> PushReaderStep<'b, '_>;
}
```

The buffer is a parameter, so events borrow the caller's bytes and not a copy that the parser owns.
The buffer holds all text since the last release, not only the newest chunk.
The caller decides when to add input.
The caller also decides when to drop the text that the parser has consumed, with `consumed` and `release_consumed`.

`ByteReader` is the public push session. Each `push` returns a `ReaderItems` operation.
`ReaderItems::next_item` lends one `ReaderItem` at a time, which is an `Event` or a `Resource` request. It is a lending interface, not an `Iterator`.
Buffering grows with the largest chunk plus the largest unparsed construct, not with the complete document.
`ByteReader` works without `std`.

To use `ByteReader`, do these steps:

1. Call `push` for each chunk.
2. Drain each operation until `next_item` returns `None`.
3. After the last chunk, call `finish` and drain that operation too.

Empty chunks do not end the input. If you drop an operation before it ends, the session is cancelled.

Three more public readers cover the common cases:

- In-memory input. `StringEventReader::from_str(&str)` and `StringEventReader::from_utf8(&[u8]) -> Result<StringEventReader>` read a complete input. They are synchronous and have no refill step. Text events borrow the input when decoding does not change the text. The reader makes sure of the document size and the characters once, before its event loop, and not again for each event. It reuses its attribute and namespace vectors between events.
- Blocking input. With `std`, `IoEventReader::from_reader(source)` reads from an `io::Read` source, and `IoEventReader::from_file` reads a file. It refills and compacts a bounded internal buffer when the parser asks for more input (§5.10).
- Tree building. `dom::ByteParser` pairs `ByteReader` with the internal DOM builder and the finalization step that the tree needs. Finalization records the DTD-declared ID attributes and the unparsed-entity table, and it builds the ID index. So a caller that drives the parser by hand gets the same document as `Document::parse`, with the same indexes. Without `std`, finalization also builds the element-name index. With `std`, the document builds that index on first use. `dom::ReadOnlyByteParser` does the same for the compact read-only store, and it takes the DTD-declared ID attributes before it builds the packed ID index.

The public DOM loader borrows native events without copying their attribute and namespace lists.
It imports their names into the document's name table.
The private string parser can take ownership of the reader's name table.

`StringEventReader` attaches a private input hint to its document-start event.
The loader uses at most 256 source bytes to estimate storage and nesting depth.
These estimates reserve space only. They never change event checks or storage limits.
The loader still consumes every adapter event and keeps reader options, resource handling, filtering, recovery, and DTD metadata.
This design adds no member to `EventReader`.

`Document::from_document` clones the source name table and reserves node storage when the source provides a node count.
The copy removes parser-specific name limits so that later edits retain the destination's normal capacity.
Custom navigators without a node count keep the normal growth path.

`dom::EventParser` and `dom::ReadOnlyEventParser` build trees from events that the caller supplies.
Events do not carry the reader's DTD declarations.
`Document::parse` and `Document::parse_with_options` take any `EventReader` and read the ID and unparsed-entity metadata through that trait.
When this metadata matters, use an `EventReader` or a byte parser session, not bare events.

`ByteReader` does no I/O, so other execution models can drive it directly.
An async task feeds chunks and drains events at the points that its executor requires. A poll-driven loop does the same on its own schedule.
The caller controls backpressure, because the parser only asks for more input or returns an event.
So exemel has no runtime-specific wrapper and depends on no async runtime.

`ByteReader` and its operations are `Send` but not `Sync`.
So a task on a multi-threaded async runtime can hold one across an `.await`.
A session serves one caller at a time, and every operation takes `&mut self` (§16.1).
The parser holds `Cell` fields, so the reader is not `Sync`.

`Document::parse(stream::adapters::IoEventReader::from_file(path)?)` reads a file through a bounded buffer.
The tree does not keep the complete source text.
For bytes that are already in memory, feed `dom::ByteParser` directly.

Chunk invariance makes these readers interchangeable.
The events and errors that a document produces do not depend on where the caller splits the input, with two exceptions.
First, a text run can arrive as more `Text` events when a split falls inside it.
Second, the DTD work and incremental retry allowances (§5.8) charge input again on each retry. So small chunks can reach a limit that one complete chunk does not reach.
A differential test compares the result of every split point of each test document with the result of the complete input.

Two rules make chunk invariance hold.
A multi-byte lookahead that reaches the end of the buffer answers "not yet" and not "no".
When an attempt ends in `NeedMore`, the parser rolls back its state, including the unspent entity-expansion allowance.
So a span that the parser reads again after a refill is not charged twice against that allowance.

### 5.2 Tokenizer

The scanning layer finds token boundaries in the buffer.
The tokens are tags, names, attributes, text runs, comments, CDATA sections, processing instructions, and the DOCTYPE declaration.
The scanner is written for vectorization (§13):

- Scan to a delimiter. The functions in `reader/scan.rs` find the next byte from a small set, such as `<`, `&`, a quote, `>`, or `]`. They use the `memchr` crate and SWAR (SIMD within a register) word tests, so ordinary character runs cost little.
- Name scanning. Name runs are tested against 256-entry byte-class tables, such as `NAME_CHAR_ASCII`.
- UTF-8 validation. The readers validate UTF-8 in bulk with `str::from_utf8`, on the complete input or on each decoded chunk.
- No copies. The scans return offsets into the buffer.

The XML 1.0 text path uses one `memchr3` scan for `<`, `&`, and `\r`.
A `<` ends the run. A `&` or a `\r` marks that the run needs reference expansion or line-ending normalization.
A run with neither is borrowed directly, without a second scan.
XML 1.1 text always goes through the decoder, because XML 1.1 has more line-ending rules.

Some start tags take a single-pass path that reads the attributes and builds the event together.
The tag must be complete in the buffer, and the DTD must declare no attributes. Recovery mode and entity-reference events must be off.
This path records borrowed name and value pairs in inline storage and makes sure once that the literal names are unique.
When no attribute has a prefix, unique literal names are also unique expanded names.
Then the path builds the owned attribute vector that the event needs.

Names and values on this path can contain non-ASCII characters.
The path falls back to the general parser before it changes parser state when it finds a reference or a normalization trigger.
In an XML 1.1 document, any non-ASCII value byte is a normalization trigger.
The general parser then reads the tag again with the full rules.
So the event is the same as the general parser's event.

Each parser also keeps the attribute names that this path last read for 8 element names (`AttributeShapes`).
When a tag repeats those names in order, the parser compares each name and the byte after it with the input.
It then skips the name scan, the interner lookup, and the duplicate test.
When a tag of an element name falls back, the next few tags of that name go straight to the general parser.

A second single-pass path, `parse_simple_qualified_attributes`, handles a prefixed element name, a prefixed attribute, or a namespace declaration.
It runs only when namespace processing is on, and it reads at most 8 attributes (`QUALIFIED_ATTRIBUTE_LIMIT`) with ASCII names.
In one pass, it scans each name and value, binds the declarations, resolves each prefix, and compares each expanded name with the earlier ones.
It falls back on an error, a reference, a normalization trigger, or a non-ASCII attribute name.
It also falls back on a reserved or empty prefixed binding, a duplicate declaration, or a limit.
Before it falls back, it restores the namespace scope and both vectors, so the general parser reports any error in its own order.

An unprefixed element uses the second path only when its first or second attribute has a prefix or is `xmlns`.
The attribute-name cache does not cover this path.
A fallback from this path also sends the next few tags of that element name to the general parser.

Measurements rejected two cache extensions: qualified attribute shapes and a separate 128-byte cache for repeated 9–64-byte names.
Qualified shapes increased namespace instruction counts by about 1–2%.
The separate cache increased repeated-namespace counts by about 0.3% and deep-input counts by about 2%.
Neither extension remains in the parser.
The retained cooked reader uses about 3.28 million instructions for the 4,096-attribute control.
A public lazy-decoding or raw-slice reader remains deferred, and `EventReader` has no new members.

The structural boundary scans are in one module, `reader/scan.rs`.
It holds the next-`<` text scan, the terminator search for `-->`, `]]>`, and `?>`, the DOCTYPE extent scan, and the start-tag extent scan.
These scans are pure functions of a byte slice and an offset, and they follow quote and bracket nesting.
The crate-private `RawReader` (§5.10) and the full parser behind `StringEventReader` and `ByteReader` both use them. So the nesting rules exist in one place.

Each reader adds its own rules on top.
The full parser adds name, whitespace, and quoting validation, positions, entity and attribute decoding, and namespace resolution. `RawReader` does none of these.

A token can span a chunk boundary.
`ByteReader` and `IoEventReader` append each chunk to one decoded UTF-8 buffer (`DecodeBuffer`), and the parser waits until the buffer holds the complete token.
These two readers return owned text (`XmlText::Owned`).
They drop the consumed prefix of the buffer when it reaches 16 KiB (`COMPACT_THRESHOLD`).
`StringEventReader` returns `XmlText::Borrowed` text when decoding does not change it.

### 5.3 Namespace resolution

A layer above the scanner keeps a namespace scope stack.
On each start tag, it processes the `xmlns` and `xmlns:prefix` declarations and pushes a scope.
It resolves the element and attribute prefixes to `ExpandedName` values.
It rejects undeclared prefixes and two attributes with the same expanded name.
On the matching end tag, it pops the scope.
The `namespaces` field of the `StartElement` event carries the declarations on that tag, and the DOM records them.

### 5.4 Encodings and XML version

The reader supports XML 1.0 and XML 1.1 in all builds, with no feature flag.
The two versions differ in name characters, allowed control characters, and line-ending characters.
The `version` field of the XML declaration selects the rules.
The reader handles UTF-8, UTF-16, and legacy single-byte and multi-byte encodings:

- Detection. A BOM (byte-order mark) or a `<\0` or `\0<` byte pattern selects UTF-8 or UTF-16. Otherwise, the `encoding` field of the XML declaration selects the decoder. An unknown encoding label is an error.
- UTF-8. This is the zero-copy fast path. Text events from `StringEventReader` borrow the input directly.
- Other encodings. The reader decodes them into an internal UTF-8 buffer, so their text events are owned. ASCII and ISO-8859-1 (Latin-1) use built-in decoders. UTF-16LE, UTF-16BE, Windows-1252, and the other legacy labels of the WHATWG Encoding Standard use `encoding_rs`. That decoding is strict and never inserts the U+FFFD replacement character.
- Line endings. The parser normalizes line endings as the XML specification requires. `\r\n` and a lone `\r` become `\n`. In XML 1.1, NEL (U+0085) and LS (U+2028, the line separator) are also line endings. When normalization rewrites a run, that text is owned. A run that needs no decoding or normalization stays borrowed.

### 5.5 Entities and the internal DTD subset

The reader processes the internal DTD subset as far as entities need:

- Predefined entities and character references. The reader always expands `&lt;`, `&gt;`, `&amp;`, `&apos;`, `&quot;`, and `&#...;` or `&#x...;` references.
- Internal general entities. The reader expands entities that `<!ENTITY name "replacement">` declares, in content and in attribute values.
- Parameter entities. The reader handles parameter entities in the internal subset as far as correct entity processing needs.
- Expansion limits. `entity_expansion_limit` limits the total expanded size, and `max_entity_depth` limits the nesting depth. Both raise an error for which `Error::is_entity_limit_exceeded()` returns `true`.
- `ATTLIST` declarations. The reader also reads `<!ATTLIST>` declarations that give attributes the `ID` type or give default or `#FIXED` values. XPath `id()` and XSLT keys need to know which attributes are IDs. The reader treats `xml:id` as an ID with or without a DTD. `Document::declare_id_attribute` declares an ID attribute when no DTD is present.

`DtdPolicy` selects how the reader treats a DTD. It has three variants:

- `Parse`, the default. The reader enforces well-formedness only. It still reads ID types and default values from the internal subset.
- `Validate`. The reader processes the internal subset and any external subset that the caller supplies through a resource request. It enforces the XML validity constraints: the root element type, the element content models, the attribute declarations, and `ID`/`IDREF` integrity. It rejects a document that breaks them.
- `Prohibit`. The reader rejects any DTD with a specific error, for which `Error::is_dtd_prohibited()` returns `true`. This matches the .NET `DtdProcessing.Prohibit` setting and blocks XXE (XML external entity) attacks.

No variant fetches external resources.
The caller supplies them through resource requests (§5.9).
Without resource requests, the reader does not load an external subset.

### 5.6 Character-data and normalization rules

The reader applies these rules to character data and attribute values:

- Attribute-value normalization. The parser replaces each literal tab, newline, and carriage return in an attribute value with a space, as the XML specification requires. An `ATTLIST` declaration can give an attribute a type other than CDATA. Then the parser also strips leading and trailing spaces and collapses internal runs of spaces.
- Character-data boundaries. By default, the reader returns each CDATA section as a `CData` event, and one run of character data can arrive as several `Text` events. With `ReaderOptions::with_coalesce_character_data(true)`, the reader combines adjacent text and CDATA into one `Text` event. The DOM builders always merge adjacent text and CDATA into one text node, as the XPath data model requires (XPath 1.0, section 5.7).
- `xml:space`. The reader tracks `xml:space` down the tree. The reader and the DOM record the in-scope value, `preserve` or `default`, so that whitespace handling and later serialization can use it. `ByteReader::xml_space` returns the current value.
- Namespace undeclaration. The reader processes `xmlns=""` as an undeclaration of the default namespace. Under XML 1.1, it also processes `xmlns:p=""` as an undeclaration of prefix `p`. These undeclarations survive a read-and-write cycle.

### 5.7 Well-formedness, limits, and hostile input

The reader defends against deep, large, and hostile input:

- Bounded stack use. The parser keeps the open elements in a heap vector and does not recurse for each element. So a deep document cannot overflow the native stack, and `max_depth` gives a hard limit on element nesting. Entity expansion does recurse, and `max_entity_depth` limits that recursion.
- Other XML paths. The DOM's deep tree walks and XML canonicalization use heap stacks. XSD schema compilation, XPath expression nesting, XSLT template calls, `xsl:include` and `xsl:import` nesting, and XInclude expansion have their own depth limits. Each limit returns an error and does not overflow the stack. `max_depth` does not change these limits.
- Well-formedness constraints. The parser enforces exactly one root element, matched and nested start and end tags, and unique attributes on each element. It also enforces legal XML characters, legal names, the reserved `xml` processing-instruction target rule, and correct declaration placement.
- Hardening limits. Every limit in §5.8 is configurable and raises a specific error. So hostile input cannot cause unbounded work or memory use. Resource-limit errors have the category `ErrorCategory::ResourceLimit`. `Error::is_depth_limit_exceeded()` and `Error::is_entity_limit_exceeded()` identify the depth and entity limits.
- Hash flooding. HashDoS (hash-flooding denial of service) is an attack in which input names collide in a hash table with a known seed. `build.rs` sets the `exemel_seeded_hash` cfg when `std` is on and the target OS supplies entropy. With that cfg, the parser's namespace index, ID set, and DTD name indexes use `hashbrown` tables with `ahash::RandomState`, seeded from operating-system entropy. Without `std`, and on targets such as `wasm32-unknown-unknown`, they use `BTreeMap` and `BTreeSet`. The interner (§3.1) and the writer (§6) follow the same rule.

### 5.8 Configuration

`ReaderOptions` holds the reader configuration.
It controls character-data coalescing, entity-reference events, the report of DTD processing instructions, namespace processing, the DTD policy (§5.9), recovery mode (§5.11), and the resource limits.
`ReaderOptions::hardened()` returns a preset for untrusted input.
Each field has an accessor and a `with_*` setter. The fields, their defaults, and the preset values are:

| Field | Default | `hardened()` |
|---|---|---|
| `max_depth` (element nesting) | 512 | 256 |
| `entity_expansion_limit` (total expanded bytes) | 10,000,000 | 1,000,000 |
| `max_entity_depth` | 40 | 20 |
| `max_attributes_per_element` | 8,192 | 256 |
| `max_name_len` (bytes) | 1,024 | 1,024 |
| `max_text_len` (text, CDATA, comment, or PI data, in bytes before normalization) | 16 MiB | 16 MiB |
| `max_declaration_len` (XML declaration body, in decoded bytes) | 4,096 | 4,096 |
| `max_dtd_work` | 64 MiB | 64 MiB |
| `max_incremental_work` | 64 MiB | 64 MiB |
| `max_resource_requests` | 10,000 | 10,000 |
| `max_document_size` (source bytes) | `usize::MAX` | 32 MiB |
| `max_distinct_names` (stored names) | `usize::MAX` | 100,000 |
| `max_distinct_name_bytes` (UTF-8 bytes of stored names) | `usize::MAX` | 8 MiB |
| `coalesce_character_data` | `false` | `false` |
| `entity_references_as_events` | `false` | `false` |
| `dtd_processing_instructions` | `false` | `false` |
| `namespaces` | `true` | `true` |
| `dtd` | `DtdPolicy::Parse` | `DtdPolicy::Prohibit` |
| `recover` | `false` | `false` |

`max_dtd_work` limits the cumulative work of DTD parsing, entity expansion in declarations, and content-model matching.
`max_distinct_names` and `max_distinct_name_bytes` limit the name table of the reader (§3.1).
The table keeps each distinct element name, attribute name, prefix, and namespace URI until the application drops the reader.
A validating reader also keeps each distinct ID and IDREF value.
So without these limits, a long stream with new names uses more memory for each new name.
The counts do not include the five predefined names, such as `xml` and `xmlns`.
The reader checks the limits only when it adds a new name, so a repeated name costs nothing more.
A DOM that takes the name table of the reader removes these limits, because document edits can add names.
`max_incremental_work` limits the retained credit for lexical retries when input arrives in chunks. New input adds 8 work bytes for each decoded byte.
Complete-input parsing does not use the incremental allowance.
With `entity_references_as_events`, the reader returns each general entity reference as an `EventKind::EntityReference` event and does not expand it.
With `dtd_processing_instructions`, the reader returns each processing instruction in the DTD as an `EventKind::ProcessingInstruction` event, immediately before the `Doctype` event.
XML 1.0 §2.6 requires this report. The option is off by default, because a DOM that is built from these events stores each such instruction as a child of the document node, and the XPath data model does not include it.

### 5.9 Secure-by-default parsing (XXE hardening)

XXE attacks and entity-expansion attacks, such as "billion laughs", target parsers that fetch external DTDs, external entities, or URIs.
Exemel treats safe parsing as a built-in feature.
It matches the hardened .NET `Core.Xml` factories, which set `DtdProcessing.Prohibit` and a null `XmlResolver`.
These rules apply:

- No external fetching on the parse path. The reader has no code that fetches an external DTD, an external parsed entity, or a URI. It records `SYSTEM` and `PUBLIC` identifiers but never follows them. With `ByteReader::with_resource_requests` or `EventReader::next_event_with_resources`, the reader returns a `ResourceRequest`, and the caller decides whether to supply text. This holds for every way of driving the parser and for the DOM loader.
- DTD policy. `DtdPolicy::Parse`, the default, reads the internal subset for entities, `ATTLIST` ID types, and default values, with no external fetching. It reads ID types because XPath `id()` and XSLT keys need them. `DtdPolicy::Prohibit` rejects any `<!DOCTYPE>` with a specific error. §5.5 describes all three variants.
- Entity-expansion limits. The total expanded size and the nesting depth have limits by default (§5.5). So recursive or exponential entity attacks fail with an entity-limit error and do not exhaust memory.
- Hardened preset. `ReaderOptions::hardened()` returns `DtdPolicy::Prohibit` with tighter limits (§5.8), like the `Core.Xml` hardened factories. The default never fetches, so the preset adds DTD prohibition and tighter limits on top of that rule. For DOM loading, pass the preset to `DocumentOptions::with_reader_options` or convert it with `DocumentOptions::from`.
- Higher layers. XSLT `document()`, `xsl:include`, and `xsl:import` produce document requests and do not fetch resources. The caller decides whether and how to load and parse each document, with its own entity policy and access rules. No request reaches the network or the file system by itself.

### 5.10 Raw layer, streaming adapters, and projection

Below the public readers is a crate-private raw layer for internal fast paths and benchmarks.
External callers use `StringEventReader` or `ByteReader` for parsed events.
Typed projection (`serialization::projection::Projection`) selects values by path from parsed events, and it does not use the raw layer.
The layer and the streaming adapter work as follows:

- `RawReader` (`reader/raw_reader.rs`). This crate-private tokenizer is an `Iterator` over `Result<RawEvent>`. Its events borrow the input and carry unprocessed spans. It does no attribute parsing, no reference expansion, no namespace resolution, and no normalization. Attributes come as a lazy `RawAttrs` value, and `RawAttrs::get(name)` stops at the first match. `RawAttr::unescape_value` expands predefined and numeric references on demand and returns the borrowed value when no reference exists. DTD entities stay the job of the full parser.
- `RawReader` rules. It makes sure that each construct ends, and it leaves name and character legality, entity declarations, and namespace scopes to the full parser. Its structural scans come from `reader/scan.rs` (§5.2). It is resumable: `next_step(complete)` returns `RawStep::NeedMore` for a truncated token and leaves the cursor in place. `skip_element` skips a subtree by counting depth, with no allocation. `rewind(offset)` returns the tokenizer to a recorded event boundary, which gives cheap lookahead. The read-write DOM uses `RawReader` for a fast build path over simple input.
- `NamespaceReader` (`reader/namespace_reader.rs`). This crate-private layer adds lazy namespace resolution for unit tests and internal benchmarks. It keeps the in-scope `xmlns` and `xmlns:*` bindings as elements open and close. `resolve_prefix`, `resolve_element`, and `resolve_attribute` resolve a name to its URI only when the caller asks. It follows the reserved `xml` prefix, default-namespace inheritance, and the rule that unprefixed attributes have no namespace. An empty declaration value, `xmlns=""` or `xmlns:p=""`, removes the binding.
- Streaming adapter. With `std`, `IoEventReader` drives the resumable parser over a reusable buffer. Its first read requests 4,096 bytes (`READ_CHUNK`), and the read size doubles up to 64 KiB (`IO_READ_SIZE`). It drops the consumed prefix when it reaches 16 KiB, so memory stays bounded by the buffer and the largest unparsed construct. `next_event` returns events with owned text, and their names stay valid until the next call. To copy events, loop over `next_event` and pass each event to `IoEventWriter::push` or to a DOM `append_events` method.
- Encodings. `reader/encoding.rs` resolves any label that `encoding_rs` knows (`Encoding::Other`), such as Shift-JIS, GB18030, and the ISO-8859 family. It decodes strictly, without U+FFFD replacement, so malformed input still raises an error.

### 5.11 Lenient error-recovery mode

`ReaderOptions::with_recover(true)` turns on a best-effort mode for damaged input. Recovery is off by default.
It covers more cases than the libxml2 `recover` mode.
The recovery code is a set of `if self.options.recover()` branches at the error sites of the full parser.
When recovery is off, the parser takes none of these branches.
Recovery repairs these kinds of damage:

- A mismatched end tag that names an open ancestor. The parser closes the elements in between. It returns the first synthetic `EndElement` event and puts the rest in its queue of pending events, which later calls drain.
- A stray end tag that matches no open element. The parser drops it.
- Elements that are still open at the end of input. The parser closes them with synthetic end events.
- Extra root elements and non-whitespace text outside the root. The parser accepts the extra roots and drops the text. A document with no root element produces an empty result.
- Malformed attributes in a start tag. The parser reads an unquoted value (`b=1`) up to the next whitespace or the end of the tag. A valueless attribute (`b`) becomes `b=""`. The parser accepts missing whitespace between attributes and keeps the first of two duplicate attributes. It drops an unusable attribute name and a stray `/` that does not form `/>`.
- A malformed end tag (`</a junk>`). The parser skips the text between the name and the `>`.
- Unrecognized `<!...>` markup. The parser drops it up to its `>`.
- Illegal literal characters. The parser still rejects them. The `Char` production scan is the same in recovery mode, so NUL, terminal escapes, and other C0 control characters never reach the caller.

Every recovery path consumes at least one character, so malformed input cannot cause a loop.
Recovery can produce a forest, so a recovered `Document` can have more than one top-level element.
Recovery repairs both structural damage, such as unbalanced tags, and lexical damage, such as malformed attributes.

## 6. Streaming writer (`exemel::stream`)

The chunk-producing writer API in `stream` is `EventWriter`, `WriterChunks`, `WriterOptions`, and `OutputEncoding`.
`stream::adapters::BytesWriter` collects a complete document in memory.
With `std`, `stream::adapters::IoEventWriter` writes a complete document to an `io::Write` destination.
Typed values use the output methods of `serialization::ToXmlEvents`.
All three event writers require a complete document by default.

`WriterOptions::with_fragments(true)` turns on fragment mode.
A fragment can be empty, plain text, or several balanced root elements.
Fragment input omits the document boundaries and the doctype, which are the `StartDocument`, `EndDocument`, and `Doctype` events.
Fragment mode writes no XML declaration, but the encoding and BOM settings still apply.
XML errors stay permanent in both modes.

Like the reader, the writer does no I/O.
The shared core of the writers is the emitter. It owns the element stack, the namespace scopes, and the configuration, and it turns each emit call into bytes in a buffer.
The event writers emit directly into a `BytesBuf` that uses the caller's memory provider.
The private `PushWriter` uses the same emitter with a `Vec<u8>` buffer for internal output in the DOM, serialization, and other modules.
Both share the same event-order validation and sink forwarding, so the writer does not depend on the parser or the DOM.

`EventWriter` does no I/O, so async, poll-driven, and in-memory callers can drive it directly.
The caller pushes events and drains owned output chunks at the points that its runtime requires.
The caller controls backpressure, and exemel needs no runtime-specific wrapper.
`EventWriter`, `WriterChunks`, `BytesWriter`, and `IoEventWriter` are `Send`, so a task on a multi-threaded async runtime can hold one across an `.await`.
Like the reader sessions, they do not promise `Sync` (§16.1).
The memory provider is borrowed as `&(dyn Memory + Sync)`, because a session keeps a shared reference to it.

`EventWriter` is the caller-fed event session, and it validates every event.
`EventWriter::push` borrows an event, including its names, and returns a `WriterChunks` operation.
The operation yields owned `BytesView` chunks from the caller's memory.
It yields only full chunks, 65,536 bytes by default, and keeps partial output between operations.
The writer does not queue the complete document.

To use `EventWriter`, do these steps:

1. Call `push` for each event.
2. Drain each operation until it returns `None`, even when it yields no chunks.
3. After `EndDocument`, consume the session with `finish` and take its optional final chunk.

An error ends the session. If you drop an operation before it ends, the session is cancelled.
`flush` returns an optional partial chunk and does not require a complete document.

`push_many` takes an iterator of owned or borrowed events and does not collect the batch.
It combines small events into output chunks, and it stops reading input after the first failure.
Output extraction moves owned views and does not copy serialized bytes.
The writer still serializes a complete event before it yields that event's output.
`EventWriter` and `IoEventWriter` pick a fast implementation (`CompactMode`) for UTF-8 output without indentation, a BOM, namespace deduplication, or empty-element tags.
Other configurations use `ConfiguredMode`, and both implementations validate the XML.

`WriterOptions::with_output_chunk_size` sets the chunk size as a `NonZeroUsize`. The default is 65,536 bytes (`DEFAULT_OUTPUT_CHUNK_SIZE`).
It controls the chunks of event output and document serialization.
Other engines expose the same setting:

- C14N (canonical XML) sets it through the canonicalization engine builder.
- XSLT sets it through the transformation configuration for document output and the streaming configuration for streaming output.
- Schematron sets it through the SVRL (Schematron Validation Report Language) serializer.
- DSig (XML Signature) sets it through the signing configuration, the verification configuration, or the compiled streaming signature.

A chunk boundary can split an encoded character or an escape.
The joined output is the same for every chunk size.

`IoEventWriter<'m, W: io::Write>` drives an `EventWriter` and writes full encoded chunks after each event.
`flush` and `finish` also write any partial chunk.
It reports `exemel::Error` and keeps the native destination error as the source.
`IoEventWriter::new` and `IoEventWriter::with_options` take an owned or borrowed destination.
`IoEventWriter::create_file` and `IoEventWriter::create_file_with_options` create or truncate a file, and file output uses `IoEventWriter<File>`.

`BytesWriter` and `IoEventWriter` share the encoding and ordering state of the event writer.
Both adapters encode one event before they drain its owned chunks, and no event borrow survives a push.
After a partial write failure, `IoEventWriter` keeps the unwritten suffix of the current chunk, and the event writer keeps any later chunks. Neither step copies encoded bytes.

`flush` resumes output without writing acknowledged bytes again, and then it flushes the destination.
Until `flush` succeeds, the writer rejects new events and does not change its XML state.
After a destination error, retry with `flush`, not by pushing the same event again.

`IoEventWriter::finish(&mut self)` makes sure that the document is complete, then flushes, and does not consume the writer.
In fragment mode, it makes sure only that the elements are balanced.
A failed final flush leaves the writer available for a retry.
After a successful `finish`, `into_inner` returns the destination. Otherwise, `into_inner` returns the unchanged writer, with its pending output and errors.
Dropping the writer does not complete or flush the session.

With `std`, `IoEventWriter` also builds elements through callbacks.
`element`, `element_with`, `document`, and `document_with` pass an `ElementScope` to a generic `FnOnce` callback.
The scope can add text, CDATA, comments, processing instructions, and child elements, but it cannot close ancestors.
The writer closes each element after its callback succeeds, and full chunks reach the destination during construction.
These calls work together with the flat event API.

`BytesWriter::new` creates a UTF-8 collector, and it works without `std`.
`BytesWriter::with_options` accepts any output encoding.
`BytesWriter::with_utf8_options` rejects a non-UTF-8 configuration before it processes events.
`finish_bytes` returns owned bytes, which can be in several segments, without copying them.
`finish_string` joins UTF-8 output into an owned string, and it rejects other encodings for every constructor.
`IoEventWriter::new(Vec::new(), memory)` gives the blocking adapter over a byte vector.

`Document::to_xml_string()` and `Document::to_xml_string_with_options(&WriterOptions)` return `Result<String, Error>` with and without `std`.
They report invalid XML and do not return partial output. The second method rejects a non-UTF-8 output encoding.
For indented output, pass a `WriterOptions` value with `with_indent`.

`NodeRef::to_xml_string()` writes one node and its descendants without an XML declaration.
`ReadOnlyDocument::to_xml_string()` writes a read-only document and also reports writer errors.
Typed values use `ToXmlEvents::to_xml_string(root)`, which returns `Result<String, serialization::Error>`.

The writer has these responsibilities:

- Escaping. Vectorized scanners find the characters that need escaping, and the writer copies a clean run in one block. Dense escapes go through a 256-byte stack buffer, so many small appends become one append. The internal `escape` module makes the per-character decisions. XSLT result output and C14N use the same module.
- Lexical validation. The writer is a public API that a caller can drive directly, so it validates its input. Element and attribute local names and prefixes must be `NCName` values, which are XML names without a colon. The version and encoding of the XML declaration must match `VersionNum` and `EncName`. The `DOCTYPE` name and `PUBLIC` identifier must be well formed.
- Safe DOCTYPE literals. The writer quotes `SYSTEM` and `PUBLIC` literals so that they cannot end early. It uses `'` when the system identifier contains `"`, and it rejects a literal that contains both quote characters. This rule stops a parse-and-serialize pipeline from turning a single-quoted system literal that contains `"` into a live internal DTD subset. Such a subset is an XXE payload that the input did not contain.
- Prevalidated output. When a `Document` is unedited and the crate's own parser built it, `Document` uses a prevalidated writer (`PrevalidatedPushWriter`) that skips validation. The parser must have had namespace processing on, recovery off, and XML 1.0 rules. Reader events carry this mark. Caller-built events, recovered documents, and XML 1.1 documents use the validating writer. XML 1.1 documents need it because their restricted and line-end characters need character references.
- Structural well-formedness. An end tag must name the innermost open element, and an element must be open. Two attributes on one element cannot share an expanded name. Unprefixed attributes are in no namespace, so they collide only with each other. `a:x` and `b:x` collide when both prefixes resolve to the same URI, which the qualified names do not show. After the document element closes, the writer rejects another top-level element and non-whitespace text.
- One-root rule in document mode only. The writer applies the last rule only after a `StartDocument` event. Without that event, the writer serializes a fragment, and a fragment can be a forest. Canonicalizing a subtree and emitting an XSLT result fragment both produce forests. The reader has the same asymmetry, because recovery can also produce a forest.
- Namespace declarations. The writer writes the `xmlns` declarations that each start event carries, and it tracks the in-scope bindings. It rejects an element or attribute prefix that no binding declares. With `with_omit_duplicate_namespaces(true)`, it omits a declaration that repeats an in-scope binding. The in-scope bindings are in one flat vector (`BindingStack`), and a parallel vector holds one start mark for each open element. An end tag truncates the bindings back to its mark. A lookup scans the flat vector in reverse, so its cost depends on the live bindings and not on the nesting depth.
- Binding index. While at most 2 bindings are open (`LINEAR_SCAN_LIMIT`), lookups use the reverse scan and the writer builds no index. Above that, the writer adds a prefix index and a list of shadowed bindings. The index stops a hostile document with hundreds of prefixes on one element from making lookups quadratic. Under the `exemel_seeded_hash` cfg, the index is a `hashbrown` map with `ahash::RandomState`. Otherwise, it is a `BTreeMap`, as in the parser (§5.7). When one element has more than 32 namespace declarations, the test for two declarations of one prefix also uses a seeded `AHashMap` or a `BTreeMap`.
- Encoding. `OutputEncoding` selects UTF-8, UTF-16LE, or UTF-16BE. UTF-8 is the direct path, and the writer transcodes UTF-16 on output. When the XML declaration names an encoding, the writer writes the name of the output encoding in its place.
- Indentation. `WriterOptions::with_indent` sets the indent unit for each nesting level. The writer processes events in order and cannot read ahead. So it can insert line breaks before it finds that an element also contains text. After an element receives direct text, the writer leaves the rest of that element's content unchanged. The top level follows the same rule. Each element, comment, processing instruction, and `DOCTYPE` at the top level starts on a new line, but the first output gets no line break. After top-level text in a fragment, the writer adds no more line breaks at the top level. Indentation adds whitespace-only text, so keep it off when whitespace matters.
- Empty-element tags. With `WriterOptions::with_self_closing_empty_elements(true)`, the writer writes an element with no content as `<a/>`. An element has no content when its end tag directly follows its start tag. Empty text is content. The writer writes each start tag without its `>` and keeps a flag. The next event writes `>`, or the end tag writes `/>`. An explicit flush writes the `>`, so flushed output never ends inside a start tag. Internal chunk boundaries do not write it. The option is off by default, because canonical XML requires `<a></a>`. C14N has its own serializer and does not read this option.

`WriterOptions` has these fields, and each field has a `with_*` setter:

- The `indent` field holds the indent unit, or `None` for no indentation. The default is `None`.
- The `write_declaration` field selects whether to write the XML declaration from `StartDocument`. The default is `true`.
- The `write_bom` field selects whether to write a byte-order mark. The default is `false`.
- The `encoding` field holds the `OutputEncoding`. The default is UTF-8.
- The `omit_duplicate_namespaces` field selects whether to omit declarations that repeat an in-scope binding. The default is `false`.
- The `output_chunk_size` field holds the chunk size. The default is 65,536 bytes.
- The `fragments` field selects fragment mode. The default is `false`.
- The `self_closing_empty_elements` field selects the `<a/>` form for an element with no content. The default is `false`.

Writer constructors keep the configuration, so they take `WriterOptions` by value.
`serialization::ToXmlEvents::to_bytes_with_options` collects encoded output without `std`.
`serialization::ToXmlEvents::to_writer_with_options` keeps the configuration and the native write or flush errors.
These helpers take `serialization::WriteOptions`, which combines `WriterOptions` with mapping limits.
The output methods borrow the value and take a `model::XmlName` root first.
Each non-`None` root component of a derived type overrides the matching supplied component.

The complete-document helpers reject fragment mode before they call the encoder or the destination.
Ordinary output errors use `serialization::Error`.
Chunk callback errors from `to_chunks` and `to_chunks_with_options` use `serialization::StreamWriteError<E>`.

## 7. Memory and allocation strategy

A `NodeHandle` identifies one node in one document. It holds a document identity tag and a 32-bit node index (`NonMaxU32`). Equality, ordering, and hashing use both values in every build. On 64-bit targets, a handle occupies 16 bytes. The private `NodeIndex` is a four-byte arena index, and arena links store it instead of public handles.

A borrowed `NodeRef` occupies 16 bytes for a concrete source and 24 bytes for a `dyn Navigator` source. Handle collections therefore cost more than collections of internal indices.

Each linked copy of Exemel assigns document identities from one atomic counter. Different crate versions can have separate counters and distinct `NodeHandle` types. The counter is an `AtomicU64` when the target has 64-bit atomics, and an `AtomicU32` otherwise. The counter never wraps and never recycles an identity. At 1,000 identities per second, the 64-bit counter lasts about 584.5 million years. Exhaustion returns `NodeAccessError::CapacityExceeded` for that copy of Exemel. For this reason, document, parser, and handle-factory constructors return a `Result` and do not implement `Default`.

Custom `NodeProvider` implementations keep a `DocumentIdentity`. Its `handle(index)` method issues owned handles and allocates no nodes. Its `resolve(handle, node_count)` method makes sure that a handle belongs to the identity and is in bounds before storage access. An identity cannot be cloned, so a copied tree needs a fresh identity and fresh handles. The test-only `TinyDocument` owns separate rows with `String` names and an identity, and it uses only public APIs.

### 7.1 The node arena (`Vec<Node>`)

The mutable `Document` keeps its nodes in one growable arena, `Document.nodes: Vec<Node>`. Private `NodeIndex` values connect the nodes inside that arena:

- Fixed-size nodes. Each `Node` holds a `NodeData` payload, seven `Option<NodeIndex>` links, and an `attribute_count: u32`. The links are `parent`, `prev`, `next`, `first_child`, `last_child`, `first_attr`, and `first_ns`. On 64-bit targets, `Node` is 56 bytes and `NodeData` is 24 bytes. Const assertions in `src/dom/node.rs` enforce both sizes.
- Linked children. Child order is a doubly linked list of indices, so insert, remove, and move cost O(1). Attributes and namespace nodes hang off their element in separate singly linked chains.
- Index order is document order in a pristine tree. A pristine tree is a tree with no structural edit since parsing. The parser allocates an element, then its namespace and attribute nodes, then its children depth-first. So index order equals document order, and each subtree occupies a contiguous index range.
- Two flags track that invariant. The `mutated` flag records a structural edit, such as a move, insertion, or removal. It turns off the element-name index (§7.3) and the subtree range assumptions. The `doc_order_intact` flag is cleared only by mid-tree insertion, attribute addition, or namespace materialization. While it is set, document-order comparison is one integer comparison. After it is cleared, comparison uses lazy `OrderRanks` with `std`, or an ancestor walk without `std`.
- Bulk teardown. `Node` has no drop glue, so dropping a `Document` frees the arena in one deallocation.

The implicit `xml` namespace node occupies slot 1 of the arena. Namespace axes report it last.

### 7.2 Leaf payloads and names

The mutable store keeps leaf values and names outside the fixed-size nodes:

- Character values use a document-owned text arena. Text, CDATA, comment, and attribute values carry a 32-bit `TextId`. A `TextId` selects a `TextValue { start, len }` entry in `text_values`. That entry addresses a span of one shared `text_arena: String`.
- Processing-instruction and doctype payloads use side tables. The `pis: Vec<PiData>` and `doctypes: Vec<DoctypeData>` tables hold `CompactString` fields. An inline payload makes every node larger and gives `Node` drop glue.
- An edit appends text. Rewriting a value appends the replacement to the arena and updates only the span of that value. The superseded bytes count as garbage. Compaction runs when the garbage reaches 64 KiB and also reaches half of the arena length. This threshold stops small edits from repeated copies of the arena. An explicit `shrink_to_fit` always compacts.
- Capacity is explicit. The `text_values` table holds at most `u32::MAX` entries, and each start offset and value length must fit in `u32`. So the live text can reach about twice `u32::MAX` bytes, about 8 GiB. Growth makes sure that both fields fit before it writes. Compaction can place the longest value last, which keeps every start offset representable. A failed conversion returns `NodeAccessError::CapacityExceeded` and does not truncate.
- Names are interned `Atom`s. Element and attribute local names, prefixes, and namespace URIs are interned through `internity`. The Exemel `Interner` is an `internity::LocalLexicon` with a small short-name cache. An `Atom` is a dense `u32`, so name equality is one integer comparison. The interned bytes live once in the arena of the interner. The reader's interner becomes the document's interner, so parsing never interns a name twice.

### 7.3 Element-name index

The mutable `Document` can keep an element-name index, an `ElementNameLookup`. Its `names: Vec<(Atom, Range<usize>)>` field maps each local-name atom to a range of its `nodes: Vec<NodeIndex>` field. In a pristine tree, each range lists the elements with that name in document order. The index lives in a `NameIndexCell`.

With `std`, the cell is a `OnceLock`, and the first indexed query builds the index. Without `std`, `finalize_parse` builds the index eagerly. In that build, `core::cell::OnceCell` is not `Sync`, and `Document` must stay `Send + Sync`. A const assertion in `src/dom/name_index_cell.rs` enforces that bound.

XPath uses the index in `try_descendant_name_index` for a descendant step with an exact element-name test. It finds the name's range, then binary-searches that range for the contiguous subtree range of the context node. So it does not visit every descendant. A structural edit sets `mutated`, which disables the index. `Document::has_element_name_index()` reports whether queries can use the index. `Navigator::has_element_name_index` gives generic code the same hint.

The public `descendant_elements_named` axis filters `descendants()` and does not use the index. `ReadOnlyDocument` has no element-name index. This index is the Exemel analog of the .NET `XPathNode._idxSimilar` field (see §23).

### 7.4 Read-only compact store (`ro_store`)

The `readonly-dom` feature adds `ReadOnlyDocument`, a compact store for workloads that navigate and do not mutate. It packs each node into a fixed-size `NodeRow` of 52 bytes. A row holds the node kind, a 28-byte `NodeLinks`, the namespace atom, the qualified name, and a text span. `NodeLinks` holds `parent`, `first_child_or_next`, `next_sibling`, `prev_sibling`, `first_attribute`, `first_namespace`, and `attribute_count`. Const assertions enforce both sizes on 64-bit targets.

The store keeps these parts:

- The row table, `rows: Vec<NodeRow>`, in preorder.
- The preorder list `child_order: Vec<(NodeIndex, u32)>`. It serves descendant traversal through `descendant_range` and `local_descendant_nodes`.
- The text buffer, `text_buf: String`. It holds all text, attribute, comment, PI, and namespace-URI values. One allocation for all values gives better locality than a `Box<str>` per node.
- The metadata fields `id_index`, `doctypes`, `unparsed_entities`, `entity_origins`, and `limits`.

The store is built in preorder, so index order is document order. Comparison makes sure that both nodes belong to the store, then compares indices. No separate order column exists. `ReadOnlyDocument` implements `Navigator`, so XPath, XSLT, XSD validation, and c14n run over it unchanged.

The top text offset is reserved. A `(u32, u32)` span has no presence bit, so the offset `u32::MAX` (`NO_TEXT`) means "no value". A value at that offset reads back as absent, which is silent data loss. So the largest valid offset is `u32::MAX - 1`. The store compares the node count and the text length with its limits before each write. The sentinel offset is therefore unreachable.

The store has three build paths:

- `ReadOnlyDocument::parse` and `parse_with_options` build the store directly from the event stream of a reader.
- `ReadOnlyByteParser` and `ReadOnlyEventParser` grow the store as events arrive, with no intermediate mutable tree.
- `from_document(&(impl Navigator + ?Sized))` copies any navigator. The source can be a concrete store or a trait object. `TryFrom<&Document>` delegates to it. No infallible `From<&Document>` conversion exists.

Navigator conversion pre-sizes the rows. Native stores report `storage_copy_capacity`, and for other sources the conversion counts reachable nodes first. It does not assume dense source handles. It creates its own implicit `xml` namespace node, even when the source exposes none. The copy is iterative, and `copy_one` is `#[inline(always)]` to keep the per-node kind dispatch and row writes in one hot loop.

Copies preserve the XML declaration, doctype details, declared ID attributes, and unparsed entities that the source exposes. Copies between native stores also preserve entity origins. Typed annotations are not copied. `for_each_declared_id_attribute` exposes each ID declaration as borrowed namespace and local-name text.

Both stores expose `root`, `document_element`, and `resolve` as inherent methods, and the axes live on `NodeRef` (§8.2). Values come back as `Cow<str>`, borrowed from native stores. The output methods are `to_xml_string`, `to_bytes`, `to_chunks`, and, with `std`, `write_file`. For programmatic construction, edit a mutable `Document`, then call `ReadOnlyDocument::from_document`. The mutable intermediate can increase peak memory.

Both stores return explicit capacity errors. The mutable store reports `NodeAccessError::CapacityExceeded` for node, text, name, and identity limits. Parser paths convert that error to `Error`, which keeps the `is_capacity_exceeded()` classification. The compact store reports the same classification from parsing, `from_document`, and `TryFrom<&Document>`.

The mutable store makes sure that an edit fits before it changes the tree:

- Copies and complete start-tag events make sure that all required nodes, names, and text spans fit before they change the destination. `append_document` tests the capacity of the whole copy first.
- Value and attribute replacements keep the existing content when a capacity test fails.
- Replacing element children allocates the replacement before it detaches the old children.
- Namespace materialization writes nodes into the arena and cuts the arena back if a subsequent element does not fit. A failed call leaves the tree unchanged.

The real ceilings need about four gigabytes of text or four billion nodes. No test can allocate that much through a public path. So `ReadOnlyDocument` keeps an injectable `Limits` value that only `#[cfg(test)]` code can lower. A test drives the same comparisons against a five-byte arena. Production construction always uses `Limits::MAX`.

### 7.5 What is not pooled (and why)

In the mutable store, three things use arenas:

- The node structs, in `Vec<Node>`.
- The character values, in the document text arena.
- The string bytes of the interner.

Transient XPath and XSLT working data, such as node-set `Vec`s, `Context` maps, and output `String`s, uses the global allocator. Exemel has no program-wide pool allocator and no custom `#[global_allocator]`. §22 records the alternatives that the design does not adopt, with their reasons. They are a fixed-slot object pool, a DST "struct-hack" node with an inline name, and a per-evaluation bump arena. In short, a DST cannot live in the `Vec<Node>` arena and needs `unsafe` code. Interning already solves the problem of variable-length names.

### 7.6 Choosing an owned string container

The DOM payload choice (§7.2) extends to the rest of the crate. Each internal owned string follows one rule, applied per field:

| Container | Size | Use for | Why |
| --- | ---: | --- | --- |
| `CompactString` | 24 B | Values that are usually short: names, prefixes, QNames, variable names, enumeration values, facet literals, and local-name map keys | Values of at most 24 UTF-8 bytes are stored inline with no heap allocation. Longer values spill to the heap. `Option<CompactString>` is also 24 B. It is never worse than `String`, because it has the same size and needs one heap allocation only for a long value. |
| `Box<str>` | 16 B | Write-once values of any length: XPath expression source text, algorithm URIs, and message text | It drops the capacity word of `String`. It fits a value that is never appended to. |
| `String` | 24 B | Growing buffers, public report types, and namespace-qualified map keys | See the four cases below. |

Examples of `CompactString` fields are the namespace map and variable map of the XPath `Context`. The XPath AST uses it in `Literal(CompactString)` and `Var(CompactString)`. In `exemel::xsd`, `notations` is a `BTreeSet<CompactString>`. In `exemel::dsig`, the parsed reference `uri` in `model.rs` is a `CompactString`. Examples of `Box<str>` fields are the dsig `canon_method` and `sig_method` URIs and the Schematron rule `context_src`.

`String` stays in four cases:

- Growing buffers. Examples are `Document.text_arena`, `ReadOnlyDocument.text_buf`, and the buffer that dsig `build_signed_info` fills. These buffers grow by repeated appends, so they need the amortized capacity of `String`.
- Public report types. `ValidationMessage`, `Diagnostic`, `Property`, and `ManifestReference` store private `String` fields behind `&str` accessors. The `id` of a `Diagnostic` or a `Property` is an `Arc<str>`.
- A public boundary that already forces the allocation. An API that takes `impl Into<String>` receives the caller's `String` allocation anyway. A `CompactString` behind it adds a copy. For example, `XIncludeSession::set_base_uri(impl Into<String>)` keeps an owned `String` and does not copy it. Converting a field whose producer is a public `Into<String>` boundary is a pessimization, not an optimization.
- Expanded-name keys. `expanded_key(ns, local)` in `exemel::xsd` embeds a namespace URI, so the result almost always exceeds the 24-byte inline limit. A `CompactString` key allocates on the heap anyway and gains nothing. So the `*_ns` registries (`complex_types_ns`, `simple_types_ns`, `notations_ns`) keep `String` keys. Content-model matching uses `expanded_key_compact`, which returns a `CompactString`.

Two more rules apply:

- `Box<str>` does not shrink an enum whose largest variant is bigger. The Schematron `MsgPart::Text(Box<str>)` variant saves no space, because the `ValueOf` variant holds a larger `XPath` value. It uses `Box<str>` for consistency, not for size.
- Fix the producer, not the consumer. An `.into()` or `.to_string()` call at a call site keeps the allocation and defeats the purpose. The gain comes from a change to the return type of the producing function. An example is `attr()` in `exemel::xsd`, the central attribute-value producer, which returns `Option<CompactString>`.

## 8. Document model (`exemel::dom`)

The `exemel::dom` module builds a mutable tree on the storage of §7. It consumes events through a builder `Sink` and emits events through a traversal. It implements `Navigator` and exposes an editing and query API.

### 8.1 Nodes, references, and threading

`Document` owns the node storage and the interner. `NodeRef` borrows a node from either document store or from a compatible custom navigator. `ElementRef`, `AttributeRef`, and the other kind-specific views guarantee the node kind. Their constructors are private, so only navigation and fallible conversions create them. `NodeMut`, `ElementMut`, and `AttributeMut` borrow the mutable document exclusively.

Tree walks use explicit stacks to avoid native-stack overflow on deep trees. This includes serialization, event emission, structural comparison, and XInclude expansion. XInclude separately limits nested resources, because the depth limit of the reader applies to each resource independently.

A `Document` is both `Send` and `Sync`. The per-node annotation map stores `Box<dyn Any + Send + Sync>`, so `add_annotation` requires `T: Any + Send + Sync`. That bound keeps both auto traits. A whole tree can therefore move to a worker thread or be shared behind an `Arc`. Mutation requires `&mut Document`, so the type system excludes concurrent mutation without locks.

`ReadOnlyDocument` (`readonly-dom` feature) is the preferred shared form. It is a compact, immutable projection that is also `Send + Sync` and implements the same `Navigator` trait. So `Navigator`-based readers such as XPath, XSLT, and c14n can run concurrently on `&ReadOnlyDocument`. All read views support either document store. Edit views support only `Document`.

Element-owned nodes have no siblings. Attribute and namespace nodes belong to their element and are not its children. So `NodeRef::next_sibling` and `prev_sibling` return `None` for them in both stores. The `following-sibling` and `preceding-sibling` axes are empty from them (XPath 1.0 §2.2). The read-only store gets this rule from its dedicated `next_sibling` and `prev_sibling` links. The mutable store threads attributes onto the same `next` link that children use, so it tests `is_owned_by_element()` explicitly.

Chain iterators for children, attributes, and namespaces walk that raw link through a crate-private accessor. So attribute iteration still works. The rule holds in the source, not in each consumer. So generic `Navigator` code can be written once. This includes code outside this crate.

Each retained handle identifies one node in one document. `resolve` and `edit` reject foreign handles before they read node storage, in every build. `ElementHandle` also keeps the element-kind guarantee. The low-level navigator methods reject invalid cursors in release and debug builds. Document identities never wrap, as §7 describes.

Arena slots are never reused, so detaching a node does not invalidate its handle. Moving a document keeps its identity. `clone_deep` and compact-store conversion create distinct identities. Processor workspaces remap handles explicitly when they copy a tree. Synthetic namespace and composite nodes have identities separate from their source nodes.

### 8.2 Composable navigation axes

Node references expose lazy iterator axes. So queries compose with ordinary iterator adapters such as `.filter()`, `.map()`, and `.take()`. `NodeRef` provides these axes:

- Ancestors: `ancestors()` and `ancestors_and_self()`.
- Descendants: `descendants()`, `descendants_and_self()`, and `descendant_elements_named(name)`.
- Children: `children()`, `child_elements()`, `child_elements_named(name)`, and `child_elements_expanded(name)`.
- Siblings: `following_siblings()`, `preceding_siblings()`, `following_sibling_elements()`, and `preceding_sibling_elements()`.
- Document order: `following()` and `preceding()`.

Element views add `attributes()` and `namespaces()`, and they provide attribute lookup. These iterators are the primary lightweight query mechanism, and XPath is the heavyweight one. The iterators keep the source borrow. `child_elements_named` and `descendant_elements_named` look up the requested name atom once with `interner().get`. They match only names without a namespace.

Both stores expose borrowed nodes through the inherent methods `root`, `document_element`, and `resolve`. Generic sources and trait objects use `Navigator::root()` and the `NavigatorExt` methods `node`, `document_element`, and `element_by_id`. Read views use `Navigator` directly.

The kind-specific read views are `ElementRef`, `AttributeRef`, `CDataRef`, `CommentRef`, `DocumentRef`, `DocumentTypeRef`, `NamespaceRef`, `ProcessingInstructionRef`, and `TextRef`.
Read views use `as_node()` for general node operations. They do not implement `Deref`.
Their source parameter defaults to `dyn Navigator` under every feature combination.
Native document factories return views with the concrete document type.
Use `NodeRef<'_, Document>` when an explicit annotation must match a mutable document factory.
`DocumentFinish<D>` and `ParserItem<'_, D>` require an explicit document type.

Edit views also use explicit node conversions instead of `Deref`.
Use `as_node_mut()` for a borrowed edit view and `into_node()` to consume the typed view.

`string_value` returns a `Cow<str>`. It borrows the text of a single stored run, and it returns owned text when it must join runs. `kind` and `document_order` are `NodeRef` methods, and `declaration` is `Navigator` metadata. Public axes return opaque `impl Iterator` types, and the concrete iterator types stay private.

### 8.3 Mutation API

`Document::edit` and `Document::edit_element` resolve a retained handle for an exclusive edit. Node factories such as `create_element` and `create_text` return exclusive views. `into_handle` ends the borrow and keeps the selection. `NodeMut` returns a `NodeHandle`, `ElementMut` returns an `ElementHandle`, and `AttributeMut` returns an `AttributeHandle`.

`NodeMut::try_into_element` and `try_into_attribute` return the original mutable view on a kind
mismatch. The caller can try another conversion or continue editing that node. The existing
`into_element` and `into_attribute` methods instead report `NodeAccessError::WrongKind`.

Element views provide `set_attribute`, `remove_attribute`, `set_text`, and `rename`. General node views provide structural edits such as `append_child`, `insert_before`, and `detach`. Rejected child kinds, foreign handles, cycles, and an attribute rename to the expanded name of another attribute return `NodeAccessError` before they change the tree. Document-level handle mutators are `pub(crate)`.

### 8.4 Direct fluent construction

`Document::append_element` and `append_element_ns` return the added child for editing. `append_element_with` and `append_element_ns_with` configure a child through a closure, then return the parent. `ElementMut`, `DocumentMut`, and `NodeMut` expose the same methods. `set_attribute`, `set_attribute_ns`, and `set_text` return the element view.

The `_node` variants `set_attribute_node`, `set_attribute_ns_node`, and `set_text_node` return the attribute or text view instead. Use a loop to add children from an iterator:

```rust
let mut doc = exemel::dom::Document::new()?;
doc.append_element_with("report", |report| {
    report.set_attribute("generated", "now")?;
    for name in ["Ada", "Lin"] {
        report.append_element_with("person", |person| person.set_text(name))?;
    }
    Ok(report)
})?;
```

The closure takes `&mut ElementMut` and returns `Result<&mut ElementMut, NodeAccessError>`, so fluent calls need no `Ok(())`. The methods report construction errors. When a closure fails, the added child and the earlier edits stay in the tree. These direct editable methods require `readwrite-dom`.

For read-only output, build a mutable `Document`, then call `ReadOnlyDocument::from_document`. The mutable intermediate can increase peak memory. Read-only parsing and event parser sessions build the compact store directly. `append_events` appends parsed content to mutable trees through the private `AppendSink` insertion engine (§8.10).

### 8.5 Typed value accessors

Typed accessors convert between the string content of a node and Rust scalar types. They do not depend on the XPath type system. The read and write sides work as follows:

- Read. `NodeRef::value_as::<T>()` returns `Result<T, ParseValueError>`, and `ElementRef::attribute_as::<T>(local)` returns an `Option` of that result. `T` is any `FromXmlValue` type. Implementations exist for `String`, `char`, `bool`, all integer types, `f32`, and `f64`. A `bool` accepts `true`, `1`, `false`, and `0` after whitespace trimming. Floats also accept `INF`, `-INF`, and `NaN`.
- Custom types. Callers can implement `exemel::serialization::FromXmlValue` for their own types.
- Write. `set_value(impl fmt::Display)` writes the `Display` text of a value. It exists on `NodeMut`, `AttributeMut`, and the typed character-data edit views. For an element, it replaces the children with one text node. Document, doctype, and namespace nodes return `NodeAccessError::NotContentNode`.

### 8.6 Namespace and identity queries

Element views provide `namespace_for_prefix(Option<&str>)`, `prefix_for_namespace(uri)`, and `default_namespace()`. They resolve against the in-scope bindings of the element. `namespace_for_prefix` also exists on `NodeRef`. `prefix_for_namespace` returns `""` for the default namespace and `"xml"` for the XML namespace. The internal prefix resolver, `local_resolve_prefix`, honors the implicit `xml` prefix.

`element_by_id(id)` resolves an ID to its element. It exists on `Document`, `ReadOnlyDocument`, `NodeRef`, and `NavigatorExt`. ID attributes come from three sources:

- The `xml:id` attribute.
- Attributes that DTD `ATTLIST` declarations type as `ID`.
- Attributes that the caller declares with `Document::declare_id_attribute(namespace, local)`, for documents without a DTD.

`declare_id_attribute` returns `NodeAccessError::InvalidMetadata` for an invalid name. XPath `id()` resolves IDs through these sources.

### 8.7 Complete document structure

The model represents the full document, not only elements:

- The XML declaration, `Declaration { version: Option<String>, encoding: Option<String>, standalone: Option<bool> }`, from `declaration()`.
- The doctype node, with a name, a public ID, and a system ID. `DocumentTypeRef::declaration()` and `NodeRef::doctype_info` return these values. The model keeps no internal subset text.
- The document `root()` node, with document-level comments and processing instructions.

The stores keep one document URI, from `base_uri()`, and no per-node base URI. An `xml:base` attribute stays an ordinary attribute (§8.11).

### 8.8 Structural comparison and order

`NodeRef::deep_equals(other)` compares two subtrees structurally and returns `Result<bool, NodeAccessError>`. The other node can come from a different source. Names compare by namespace URI and local name, so prefixes do not matter. The order of attributes and namespace nodes does not matter either. Declarations and annotations are not compared, and the comparison is iterative.

`NodeRef::document_order(other)` returns `Result<Ordering, NodeAccessError>`. It gives a total order within one source. It returns `NodeAccessError::DifferentSource` for a node from another source. `NodeRef::in_document_order(nodes)` sorts and deduplicates views from the same source in document order.

### 8.9 Deferred (streaming) construction

`exemel::dom` has no deferred-construction builder. DOM serialization always starts from a stored tree. To produce a large document from a query without a tree, write events with the streaming writer `exemel::stream::EventWriter` (§6).

### 8.10 DOM-appending sink

`Document`, `DocumentMut`, `ElementMut`, and `NodeMut` expose fluent `append_events(source)`, which returns `exemel::Result<&mut Self>`. The source implements `stream::adapters::EventReader`, which pairs each event with its current interner. DOM `.events()`, `StringEventReader::from_str`, and `IoEventReader::from_reader` produce such readers. `NodeMut` rejects a node that cannot hold children with `NodeAccessError::NotContainer`.

Insertion accepts one complete document or one element subtree. `drive_document_events` validates the structure of each event before it forwards the event to a private `AppendSink`. It uses no temporary tree or collected event list. Document boundaries are validated but not inserted. Earlier insertions stay applied when the source, structural validation, or storage fails. XML declarations, DTD ID declarations, and unparsed-entity metadata are not imported.

### 8.11 Load and save configuration

Both stores provide `parse(reader)` over an `EventReader`. They also provide `parse_with_options(reader, &DocumentLoadOptions, Option<&mut LoadHandler>)`. The handler answers resource requests. Without a handler, the loader answers each request as unavailable, so `parse` reads the same events as `StringEventReader::next_event`. No referenced resource loads implicitly. Whole-document constructors accept string, file, and blocking-reader adapters.

The source reader controls parsing and recovery. Loading configuration controls filtering and inclusion, and `WriterOptions` controls formatting. File I/O requires `std`. Parser sessions accept bytes or events:

- `ByteParser` and `ReadOnlyByteParser` accept encoded chunks. Their `push` and `finish` return `ParserItems` or `ReadOnlyParserItems`, which expose `next_item` and `set_base_uri`.
- `EventParser` and `ReadOnlyEventParser` accept parsed events through `push` and `push_many`. Their `finish` returns a `DocumentFinish`, which exposes `next_item`.
- `ParserItem::Resource` suspends for a caller-provided resource. With `xinclude`, `ParserItem::Include` carries an inclusion request. Finalization ends with `ParserItem::Complete`.

`DocumentOptions::with_xinclude` turns on inclusion loading for byte and event parsers. It is off by default. Inclusion requests start only after the parser accepts the entire main input. The shared `LoadBuilder` has two forms. `LoadBuilder::Direct` sends events through the retention filter, `FilteredSink`, straight to the store. `LoadBuilder::Include` wraps an `EventLoadBuilder` that expands inclusions before the filter.

Both stores build directly even with expansion enabled, with no intermediate mutable tree. Filtering runs after expansion, so selection sees complete resources. Retained whitespace follows the final `xml:space` scope. Loading preserves the DTD ID declarations and unparsed entities that the reader provides. Finalization yields consuming `ParserItem::Include` requests and returns the document only after expansion. `parse_with_options` answers these requests through the caller's `LoadHandler` (§8.13).

Both stores and every `NodeRef` provide `to_bytes`, `to_xml_string`, and `to_chunks(memory)`. The `_with_options` forms borrow `WriterOptions`. `to_chunks` returns `WriterChunks`, which writes encoded bytes directly into caller-provided memory and yields owned chunks. `WriterOptions::with_output_chunk_size(NonZeroUsize)` sets the chunk limit, which defaults to 65,536 bytes. Output buffering follows the largest serialized event, not the complete document.

`Navigator::base_uri()` exposes the source URI of the document when it is known. Both stores keep the reader's URI, or the fallback from `DocumentLoadOptions::with_base_uri`. The reader's URI takes precedence. Copies, namespace views, and document event readers preserve this metadata. Inherited `xml:base` attributes and external entity origins do not change the stored document URI.

XSD compilation combines these sources to resolve schema references. Each supplied schema uses its retained URI, or the requested location when no URI is retained.

### 8.12 Annotations

Each node of a `Document` can carry typed user data in a side table keyed by node index. `NodeMut::add_annotation(value)` requires `T: Any + Send + Sync`. `NodeMut::annotation::<T>()` and `NodeRef::annotation::<T>()` read the data, and `NodeMut::remove_annotation::<T>()` removes it. Annotations serve tooling and multi-pass transforms. They are out-of-band, so they do not serialize, and copies do not keep them.

The DOM has no mutation-observer callbacks (change events). They conflict with the Rust ownership model and add a cost to every mutation. Multi-pass processing uses explicit traversal or annotations instead.

### 8.13 XInclude

The `xinclude` feature requires `dom`, the shared navigation layer, and not either public document store. `Document::xinclude_session` and `XIncludeSession` also require `readwrite-dom`. Both engines expand `xi:include` elements under XInclude 1.1, and neither engine performs I/O. The caller supplies every resource through consuming requests.

Document loading expands events before the selected builder stores them. Events before the first include go straight to the store. The loader or the parser already validated their structure, so the builder does not validate them again. At the first include, the builder starts structure validation of the expansion. It copies the validation state of the loader, or it rebuilds that state from the open element names when the byte parser has none. This validation follows the recovery configuration of the reader, as the loader's validation does.

The builder buffers the remaining main events until parsing succeeds. Each resource and fallback uses a buffer until its expansion succeeds, so failed content never enters the final store. Pointer selection builds a temporary `ReadOnlyDocument` of the resource with the ID declarations of the main document. Compact loading does not build an editable main document. Resource `StartDocument`, `EndDocument`, and `Doctype` events do not enter the final tree. The resource parser still expands its declared entities before inclusion.

`Document::xinclude_session(&XIncludeOptions)` returns an `XIncludeSession<'_>` that expands includes in place. The caller supplies XML or text through consuming requests and controls all resource I/O. An XML resource is parsed under an attached temporary `__xinclude__` holder element. A text resource becomes one text node, verbatim. The engine discovers nested includes iteratively and detects loops through active ancestor requests.

An include loops when an ancestor request has the same include location and the same `xpointer`, as XInclude 1.0 §4.5 defines. The include location is the `href` resolved against its base URI. Missing resources, malformed XML, and failed selections can activate `xi:fallback`. Loops, capacity errors, and expansion-limit errors stay fatal, even when fallback content exists.

Expansion limits bound the nesting depth to 64, the inclusion count to 10,000, and the cumulative resource size to 16 MiB. An XML text answer counts against the size budget by the larger of its length and its parsed size. So entity expansion inside a resource cannot bypass the budget. Supplied XML events count by their materialized payload, because their original byte count is unknown. Resources use the reader configuration of the loader unless `XIncludeOptions::with_reader_options` sets another one.

Sub-resource selection accepts these pointer forms in the DOM alone:

- An `xpointer` barename.
- The `element()` scheme, with absolute (`element(/1/2)`) or ID-based (`element(id/2)`) child sequences.
- The ID and child-sequence subset of the `xpointer()` scheme: `xpointer(id('x'))`, `xpointer(/1/2)`, and `xpointer(id('x')/2)`.

XInclude 1.1 `fragid` serves as the pointer when `xpointer` is absent, and an explicit `xpointer` wins. For an expression that the built-in support rejects, the session yields another `IncludeRequest` after nested inclusions finish. Its `selection()` returns an `IncludeSelection` with a borrowed `holder` and `expression`. The caller evaluates the expression and answers with `provide_selection(nodes)`, or calls `unavailable()` to activate fallback. The DOM accepts no injected XPath callback. `xpath::resolve_xinclude_selection(request)` supplies XPath evaluation.

The request owns the suspended engine while its holder is borrowed, and it keeps no runtime borrow guard across caller code. The engine validates every selected handle before any fix-up or splice. It rejects foreign nodes, the holder itself, attributes, namespaces, and nodes outside the holder. The same protocol works during byte and event document finalization. In-place expansion attaches the resource holder to the editable tree and removes it afterward. Event-based loading keeps the resource holder in a separate compact tree.

The engines validate the XInclude 1.1 `accept` and `accept-language` attributes. Content negotiation stays the job of the resolver. The engines implement `set-xml-id` for XML inclusions. `xml:base` and `xml:lang` fix-up is opt-in through `XIncludeOptions::with_fixups()`, and it is off by default. `with_base_fixup(bool)` and `with_lang_fixup(bool)` control each fix-up alone.

Base fix-up sets `xml:base` on each top-level included element to the final resource URI or the resolved `href`. Language fix-up copies inherited `xml:lang` onto the elements that `xpointer` or `fragid` selects. Neither fix-up replaces an attribute that the element already carries.

The session supports asynchronous and incremental resource loading. It is a `FusedIterator` of `Result<IncludeRequest>` values, with no public request IDs. Each request exposes `location`, `href`, `base_uri`, `parse_mode`, `xpointer`, `accept`, `accept_language`, and `selection`. The caller answers with `provide` (a parsed navigator), `provide_events`, `provide_xml`, or `provide_text`. Each answer processes the supplied content immediately. To load a resource in chunks, the caller sends each chunk except the last with `push_xml` or `push_text`. The session then yields a continuation request, and the caller sends the last chunk with `provide_xml` or `provide_text`. `unavailable` activates `xi:fallback`, and `fail(error)` ends the operation and keeps that error.

`XIncludeSession::set_base_uri` sets an optional document base URI. `IncludeRequest::set_resource_uri` sets the final URI of a resource after redirects. Together they let requests expose the correct URI for nested relative references and `xml:base` chains. `push_xml(chunk, complete)` and `push_text` supply a resource in chunks, and each chunk consumes its request. An incomplete resource produces another request with `is_continuation()` set. Subsequent iterations discover nested includes.

Requests can survive an `await`. Resuming without an answer produces one terminal error. Dropping the session cancels outstanding requests and leaves the partial document. `XIncludeSession::finish` requires every inclusion to be supplied and expanded.

In-place expansion parses a complete XML string with `StringEventReader` and appends it through `AppendSink`. Both engines parse XML chunks with the incremental `PushReader`. Event-based loading still returns a complete document.

`XIncludeSession` and `IncludeRequest` are push-session types that are `Send`. So a task on a multi-threaded async runtime can hold one across an `.await`. The crate does not promise `Sync` for them (§16.1). The session keeps its state in an `Arc<LockCell<_>>`. Each pending request holds a `Weak` reference to that state.

### 8.14 XML Catalog

`exemel::Catalog` parses an OASIS XML catalog and maps external identifiers to local resource URIs. A caller can redirect `SYSTEM`, `PUBLIC`, `schemaLocation`, and `href` references to trusted local copies. The catalog is a pure mapping layer with no I/O. `Catalog::parse(xml, resolver)` takes a loader closure, `FnMut(&str) -> Result<Option<String>>`, for referenced catalogs. `resolve_system`, `resolve_public`, and `resolve_uri` return `Option<String>`.

System and URI resolution apply entries in this order:

1. An exact `system` or `uri` entry.
2. The longest matching `rewriteSystem` or `rewriteURI` prefix.
3. The longest matching `systemSuffix` or `uriSuffix` suffix.
4. The longest matching `delegateSystem` or `delegateURI` prefix.
5. The catalogs that `nextCatalog` references.

Public resolution applies an exact `public` entry, then `delegatePublic`, then `nextCatalog`. Relative entry URIs resolve against the in-scope `xml:base`, also inside `group` elements. Pair the catalog with a URI-to-text loader to answer any resource request of the crate. This includes external entities, XInclude, and XSD `schemaLocation`.

`rewriteSystem`, `rewriteURI`, `delegateSystem`, and `delegateURI` start strings match only at a component boundary. A start string matches when it ends in `/`, `?`, `#`, or `:`. It also matches when the rest of the identifier is empty or starts with `/`, `?`, or `#`. So `http://a.com` does not match `http://a.com.evil`. An empty delegate start string still matches every identifier.

`delegate*` and `nextCatalog` entries load referenced catalogs through the caller's closure. Catalog nesting is limited to 16 levels, and the loader runs at most 256 times. A missing or malformed referenced catalog is skipped. The `catalog` feature enables no document store. `Catalog::parse` reads catalog XML as events from a `StringEventReader` and builds no `Document`.

## 9. XPath 1.0 engine (`exemel::xpath`)

XPath is a query language that selects nodes and computes values over an XML tree.
The `exemel::xpath` module compiles XPath 1.0 expressions and evaluates them over any `Navigator`.
The XSLT processor (§10) and the XML Signature transforms (§11.1) use this engine.
CONFORMANCE.md reports the test-suite results.

### 9.1 Data model

XPath 1.0 has four value types. The `Value` enum represents them with these variants:

- `Nodes(Vec<NodeHandle>)` holds a node-set. A node-set is a group of nodes without duplicates.
  Exemel keeps each node-set in document order.
- `Bool` holds a boolean.
- `Num` holds an IEEE 754 double.
- `Str` holds a string.

Two more variants serve other modules. `Value::Seq` holds the sequence values that schema
assertions use. `Value::Rtf` holds an XSLT result-tree fragment (§10.2).
This is not the XPath 2.0 type model.

A conversion of a `Seq` value uses its first item.
Schema type annotations and inherited attributes are crate-internal context data.
They have no public builders.

### 9.2 Language

- Axes: all 13 XPath axes. These are child, descendant, parent, ancestor, following-sibling,
  preceding-sibling, following, preceding, attribute, namespace, self, descendant-or-self, and
  ancestor-or-self.
- Node tests: name tests, including `prefix:*` and `*`, and the kind tests `node()`, `text()`,
  `comment()`, and `processing-instruction()`. A `processing-instruction()` test can name a target.
- Predicates: any expression, with positional semantics for `position()` and `last()`.
- Operators: `|` (union), `and`, `or`, `=`, `!=`, `<`, `<=`, `>`, `>=`, `+`, `-`, `*`, `div`,
  `mod`, and unary minus. Comparisons follow the XPath rules for node-set operands.
- Function library: the XPath 1.0 core library, in four groups.
  - Node-set functions: `last`, `position`, `count`, `id`, `local-name`, `namespace-uri`, and `name`.
  - String functions: `string`, `concat`, `starts-with`, `contains`, `substring-before`,
    `substring-after`, `substring`, `string-length`, `normalize-space`, and `translate`.
  - Boolean functions: `boolean`, `not`, `true`, `false`, and `lang`.
  - Number functions: `number`, `sum`, `floor`, `ceiling`, and `round`.

`id()` looks up IDs in the document of the context node (§8.6).
It finds `xml:id` attributes and declared ID attributes.
An unknown ID gives an empty node-set, not an error.

### 9.3 Compilation and evaluation

- Compile: a lexer and a parser turn the expression text into an abstract syntax tree (AST).
  Compile an expression once and reuse it for many evaluations.
- Context: `Context` supplies namespace bindings, variables, an optional default element
  namespace, and an optional root for absolute paths. Its builders are `with_namespace`,
  `with_default_element_namespace`, `with_context_root`, `with_variable`, `with_position`, and
  `try_with_position`. `with_position` panics on an invalid position and size.
  `try_with_position` returns an error. The accessors `namespace`, `variable`, and
  `default_element_namespace` read bindings without exposing their storage.
  `XPath::evaluate_at` and `BoundXPath::evaluate_at` also reject an invalid position and size.
  `Context` is `Send + Sync`, so threads can share one context.
- Host functions: `FunctionRegistry::register(name, arity, handler)` adds a host function.
  It rejects a name that is not a lexical QName, a duplicate name, and an invalid arity range.
  Handlers must be `Send + Sync`. A registered function overrides a built-in function with the
  same name. `XPath::bind` takes an `&Arc<FunctionRegistry<S>>` and returns a `BoundXPath<S>`.
  Binding rejects a call to a registered function with the wrong number of arguments.
  Each evaluation passes the host state `&S` to the handlers.
  Function names match by their lexical form. Variable lookup also accepts an expanded name,
  resolved against the context namespaces.
- Evaluate: evaluation takes a `NodeRef` as the context node, and uses the position, size, and
  variables of the context. Any `Navigator` can supply the node. So the engine runs the same way
  over the mutable DOM and the read-only store. Each evaluation has a cumulative allowance of
  64 MiB for intermediate strings, value copies, and string-value work.
- Result helpers: `select_nodes` returns an error for a value that is not a node-set.
  It does not hide the type mismatch as an empty selection. The string, boolean, and number
  helpers convert the result with the `Value` rules. Bound and unbound expressions offer the same
  helpers.
- XPointer: XInclude uses XPointer expressions to select nodes in an included resource.
  The holder is the container element of that resource. `try_resolve_xpointer` returns an error
  when compilation or evaluation fails. It returns `Ok(None)` when no selected node remains in the
  holder subtree. `resolve_xpointer` is a callback adapter that maps both outcomes to `None`.
  To reuse an expression or bind namespaces, use `XPath::try_resolve_xpointer` or
  `XPath::try_resolve_xpointer_with`.
- Optimizer: `optimize.rs` rewrites the AST once at compile time. Each rewrite keeps the value of
  the expression unchanged. The rewrites are these:
  - `//foo` is `descendant-or-self::node()/child::foo`. The optimizer collapses it into one
    `descendant::foo` step. This happens only when every predicate on the child step keeps the
    same nodes in any node-set. So `//foo[@a]` becomes `descendant::foo[@a]`. A positional
    predicate, as in `//foo[1]`, blocks the collapse.
  - Adjacent predicates that are provably boolean and not positional merge into one `and`
    predicate. After host functions are bound, `XPath::bind` merges the predicates again.
  - Arithmetic (`+ - * div mod`) and negation over number literals fold to a constant.
    For example, `3 + 4 * 2` becomes `11`. The folding uses the same IEEE 754 `div` and `mod`
    rules as the evaluator. Comparison and logical operators are not folded, because their
    operands are converted at evaluation time.
  - The optimizer removes filter wrappers that have no effect. It walks operator chains with an
    explicit stack.

## 10. XSLT 1.0 processor (`exemel::xslt`)

XSLT is a language that transforms one XML tree into another tree or into text.
The `exemel::xslt` module is an XSLT 1.0 processor built on the XPath engine (§9).
It reads the source tree through `Navigator`, so the source can be the mutable DOM or the
read-only store. It returns the result as an iterator of serialized output chunks.
CONFORMANCE.md reports the OASIS test results.

### 10.1 Stylesheet model

A stylesheet is itself an XML document. Compilation turns it into template rules and top-level
declarations:

- templates, with match patterns, names, modes, and priorities
- parameters and variables
- keys
- output declarations (`xsl:output`)
- attribute sets
- whitespace declarations
- imports and includes, with import precedence

`Stylesheet::compile` and `Stylesheet::compile_with_options` take the stylesheet as an owned
`impl Navigator + Send + 'static`. They return
`Result<CompilationStep<Stylesheet, CompilationError>, CompilationError>`.
`CompilationStep` comes from `exemel::compile` and has two variants.
`Document(DocumentRequest)` asks the caller for an included or imported module.
`Complete(Stylesheet)` holds the finished, reusable stylesheet.

A `DocumentRequest` holds the suspended compiler. Its `location()` and `base_uri()` describe
the requested module. `provide`, `unavailable`, and `fail` each consume the request and return the
next step. Dropping a request abandons compilation.

An unavailable or failed module stops
compilation with `CompilationError::Loading`. Compilation keeps include order, import precedence,
module identity, and cumulative limits across requests. Each answer resumes compilation where it
stopped.

The caller loads and parses each module, and can do this asynchronously.
`StylesheetOptions` holds only compilation limits. It has no resolver callback.
The defaults are 256 include and import requests and 32 MiB of stylesheet tree data.
The getters `max_stylesheet_requests` and `max_stylesheet_tree_bytes` return these limits.

`CompilationError` has four variants:

- `Streaming`: the stylesheet cannot use the record-streaming engine (§10.2).
- `Stylesheet`: a declaration or expression is invalid.
- `Loading`: caller-controlled loading or parsing failed, or a required module is absent.
- `ResourceLimit`: compilation exceeded a budget. The budgets are request count, tree data,
  include and import depth, navigator nodes, and import-precedence levels.

Loading and stylesheet errors keep their original cause.

Compilation and transformation are separate operations. Answer all compilation requests first.
Then call `Stylesheet::transform` or `transform_with_options` with the source navigator and a
`&(dyn Memory + Sync)` memory provider. Configure parsing limits and entity resolution when
you load each document. The transformation configuration does not control XML parsing.

A compiled `Stylesheet` is `Send + Sync` in standard-library builds and in allocation-only builds.
Allocation-only builds use the spin-based `OnceSlot` cache in place of `std::sync::OnceLock`.
`DocTransformer`, `EventTransformer`, `ByteTransformer`, and `TransformationItems` are `Send`
but not `Sync`. A `DocumentRequest` is `Send + Sync`. So a task on a multi-threaded async runtime
can hold any of them across an `.await`. Threads can share one `Stylesheet` and run separate
transformations.

### 10.2 Processing

- Template matching: patterns match nodes. Import precedence and priority resolve conflicts.
  The engine also supports default templates and modes.
- Control instructions: `apply-templates`, `apply-imports`, `call-template`, `for-each`, `if`,
  `choose`/`when`/`otherwise`, `sort`, `variable`, `param`, `with-param`, `message`, and
  `fallback`.
- Result instructions: `value-of` (including `disable-output-escaping`), `copy`, `copy-of`,
  `element`, `attribute`, `attribute-set`, `text`, `comment`, `processing-instruction`, and
  `number`.
- Attribute value templates (`{expr}` in attributes).
- Keys: `xsl:key` and `key()`, with an index built over the source tree.
- Whitespace control: `xsl:strip-space`, `xsl:preserve-space`, and the default stripping of
  stylesheet whitespace.
- XSLT functions, in addition to the XPath library: `current`, `document`, `key`,
  `format-number` (with `xsl:decimal-format`), `generate-id`, `unparsed-entity-uri`,
  `system-property`, `function-available`, and `element-available`.
- EXSLT: EXSLT is a set of community extension functions for XSLT 1.0. The engine includes the
  `math`, `sets`, `strings`, `common`, and `dynamic` modules. It leaves out the functions that
  return result-tree fragments and the functions that read the clock.

Secondary documents. A secondary document is any source document other than the main one.
`document()` loads secondary documents, and `document('')` returns the stylesheet module.
The engine never fetches a document.

For each location, it yields a
`TransformationItem::Document(DocumentRequest)`, and the caller answers it.
The request reports the location and the base URI for relative references.
The engine caches each answer, and `document('')` needs no request.
By default, a transformation accepts at most 128 secondary documents with 16 MiB of cumulative
tree data.

Composite navigator. A composite navigator presents the borrowed main source and an auxiliary
arena as one tree. The arena holds secondary documents and result-tree fragments.
The composite has its own interner (§3.1), and it translates source and arena names into it.
An append translates only the names that the composite has not interned yet.
Existing name mappings and node handles do not change.

Host arguments and extension functions. `TransformationOptions` connects the transformation to
the application:

- `with_param(name, value)` sets a top-level `xsl:param` to a string value. The value overrides
  the declared default. This is the role of `XsltArgumentList` in .NET and `--stringparam` in
  xsltproc.
- `with_functions(&'a (dyn ExtensionFunctions + Sync))` supplies namespaced host functions.
  Each declaration has a namespace, a local name, an argument count, and a stable ID.
  Built-in and EXSLT functions take precedence over host functions.
- `with_work_meter(&'a (dyn Fn(u64) -> Result<()> + Sync))` replaces the default work limit.
  A work meter is a callback that receives work units and returns an error to stop the operation.
  The default limit is 10,000,000 units. `without_work_limit` removes the limit for trusted
  stylesheets and sources.
- `with_output_format` and `with_output_chunk_size` control serialization.

XPath evaluations and copied values in one transformation share a separate 64 MiB data limit.

Result-tree fragments. A result-tree fragment is the tree that a variable body constructs.
The engine executes each body once and captures its string value and node operations.
When the stylesheet can observe fragment nodes, the engine replays those operations into the
auxiliary arena. It does not parse serialized markup. Each fragment tree has a detached host
element, which `node-set()` exposes as its root.

These trees stay outside `descendants(root)` and
outside `xsl:number level="any"`. The engine accepts `node-set()` with no prefix or with any prefix.
For stylesheets that use only scalar values, the engine skips the replay and discards the captured
operations. The engine keeps fragment trees when the stylesheet uses `copy-of`, node-set
conversion, dynamic evaluation, or `generate-id`. It also keeps them when host functions are
configured. This optimization does not delay body execution, messages, document requests, or
errors.

Output. A `DocTransformer` is an iterator of `Result<TransformationItem>`.
Each item is one of three kinds:

- `Output(BytesView)`: a chunk of serialized output, at most 65,536 bytes by default.
- `Message(String)`: the text of an `xsl:message`.
- `Document(DocumentRequest)`: a request for a secondary document.

The internal `ResultWriter` serializes the result. It does not use the streaming writer (§6),
but it uses the shared `EscapeConfig` escaping tables. It supports the `xml`, `html`, and `text`
output methods. It applies indentation, `cdata-section-elements`, `omit-xml-declaration`,
`standalone`, `encoding`, `doctype`, and `media-type`.

`OutputFormat` (`Xml`, `Html`, or `Text`)
overrides `xsl:output/@method`. Without either one, the serializer selects HTML for a first
element named `html` with no namespace. It selects XML in all other cases.

Numeric sort keys. `xsl:sort data-type="number"` converts each key with the XPath 1.0 `number()`
rules. It does not use the Rust `f64` parser. Rust accepts exponents (`1e5`), a leading `+`, and
the spellings `Infinity` and `NaN`.

The `number()` function converts all of these to `NaN`.
`NaN` keys sort first. So a parser that accepts these spellings changes the output order. The conversion is one
crate-internal function in `exemel::xpath`. Sort keys and the EXSLT `math` functions both use it.

Record streaming. The record-streaming subset transforms input without a source tree (§4.2).
A record is one direct child of the input root. `StylesheetForStreaming` compiles a stylesheet
for this subset.

`EventTransformer` accepts XML events, and `ByteTransformer` accepts encoded bytes with `std`.
`StylesheetForStreaming::transform_reader` reads from an `EventReader`. Each record keeps at most
64 KiB of data. Each serialized event holds at most 128 KiB, twice the record limit, so one event
can carry a full record and its markup.

### 10.3 Typed instruction cache (interpreter fast path)

The interpreter walks the stylesheet tree, but it does not parse that tree again for every source
node. Compilation does the static work once per stylesheet. This resembles the QIL compiler in
.NET, but it applies to dispatch, not to full compilation. The caches are these:

- Instruction classification: `Stylesheet::from_document` classifies every `xsl:*` element into
  the typed `Instr` enum at compile time. The cache is keyed by the ordinal of the stylesheet node.
  Each `Instr` carries its static attributes. Examples are the `select` and `test` operands,
  `disable-output-escaping`, `terminate`, and the pre-collected `xsl:choose` branches.
  An `xsl:call-template` target is pre-resolved to a `NodeHandle`, with its `with-param`
  elements. `xsl_instruction` dispatches on the cached value. It does not match the local name as
  a string or scan the attributes again.
- Body programs: `BodyPrograms` classifies the children of each instruction body at compile time.
- Literal result elements: on first use, each literal result element caches its information in
  `LiteralElementInfo`. This holds the rendered name, the namespace bindings to declare, the
  `use-attribute-sets` value, and the literal attributes.
- Prepared expressions: `PreparedStylesheet` prepares XPath expressions, attribute value
  templates, patterns, sort specifications, and number formats at compile time. It keys each
  entry by its expression text.

Evaluation of XPath expressions and attribute value templates against each context node still
happens at instantiation.

## 11. Canonicalization (`exemel::c14n`)

Canonicalization converts XML into one standard byte form. Two documents with the same logical
content then give the same bytes. XML signatures (§11.1) and comparisons use this form.
The `exemel::c14n` module produces canonical bytes from any `Navigator`, from XML events, or from
encoded bytes. CONFORMANCE.md reports the related test results.

- Algorithms: `CanonicalizationMode` selects inclusive Canonical XML 1.0 (`InclusiveXml10`, the
  default), inclusive Canonical XML 1.1 (`InclusiveXml11`), or Exclusive XML Canonicalization 1.0
  (`Exclusive`). Each one runs with or without comments, which gives six variants.
- Rules: namespace declarations come first, then attributes sorted by namespace URI and local
  name. Namespace declarations propagate or drop according to the mode. Line endings and attribute
  values are normalized. A fixed escaping profile applies, and empty elements always get an end tag.
- `xml:base` fix-up in Canonical XML 1.1: the fix-up applies at the apex of a subtree or subset.
  The apex is a topmost included element. The fix-up combines the whole chain of `xml:base` values,
  from the outermost ancestor to the apex. It does not use only the nearest ancestor value.
  - A chain with one value stays unchanged.
  - Absolute parts resolve with the internal RFC 3986 resolver in `uri.rs`. Its tests include the
    RFC 3986 §5.4 normal and abnormal examples.
  - A chain of relative references joins at directory boundaries and keeps leading `..` segments.
  - Relative joins keep empty path segments, so `a//c` stays different from `a/c`.
  - Query and fragment parts stay separate from path normalization. A slash in a query cannot
    change the parent path.
  - Canonical XML 1.1 does not inherit `xml:id`. Canonical XML 1.0 inherits it at the apex.
- Subset order: subset canonicalization sorts the children of each parent with the document-order
  comparison of the navigator. It does not sort by numeric handle. So moved or reparented DOM nodes
  keep the correct canonical order.
- Iterative walks: the document, subtree, and subset walks use an explicit stack on the heap.
  They walk in pre-order and push a `Close` frame under the children of each element.
  The frame carries the end tag and the namespace marks to restore. So a deep tree cannot
  overflow the native call stack.

The engine. `CanonicalizationEngine::builder()` returns a `CanonicalizationEngineBuilder`.
The builder sets the mode, comments, inclusive prefixes, and output chunk size.
Its `build()` cannot fail and creates an immutable, reusable `CanonicalizationEngine`.

Only the builder changes the configuration. The engine has getters for each value and implements
`Clone`, `Eq`, and `Hash`. Operations copy the configuration, so they do not borrow the engine.

Tree operations. `canonicalize`, `canonicalize_subtree`, and `canonicalize_subset` borrow their
source and return a `DocCanonicalizer`. This iterator returns canonical chunks or an error.

`canonicalize_subset` consumes an iterator of `NodeHandle` values at once. It stores them in a
private set, removes duplicates, and emits the nodes in document order. The operation does not
borrow the selection iterator or its source collection. An invalid handle fails before any
canonical bytes are emitted.

Memory and output. Each operation takes a `&(dyn bytesbuf::mem::Memory + Sync)` memory provider.
Each output view owns its storage and holds at most 65,536 bytes by default. A view can span
several slices and can outlive its operation and source. Namespace scopes, attribute metadata,
encoder scratch space, subset indexes, and parser storage have separate memory costs.

Push sessions. A push session accepts input in parts and returns output after each part.

- `canonicalize_events` creates an `EventCanonicalizer` for one whole document. Its `push` and
  `push_many` accept events. Its `finish` makes sure that the document is complete and returns no
  output.
- With `std`, `canonicalize_bytes` creates a `ByteCanonicalizer` for encoded input.
  `canonicalize_bytes_with_options` takes `ReaderOptions`, which keeps reader policy separate from
  canonicalization configuration. Its `finish` finalizes the decoder and parser, then returns
  output chunks.
- Each push returns `CanonicalizationChunks`, a fallible iterator that borrows its input and
  session. Read it to `None` before the next push.
- Dropping an unfinished iterator cancels the session, even after the last output chunk.
  The iterator returns a processing error once. Each session call after that returns the same
  error.

The sessions suspend tree walks and token output with boxed futures. The module uses no `unsafe`
code. A no-op waker polls each future, so the sessions need no async runtime and replay no work.
`DocCanonicalizer`, `EventCanonicalizer`, `ByteCanonicalizer`, and `CanonicalizationChunks` are
`Send` but not `Sync`.

Collected output. `canonicalize_reader` reads an `EventReader` to its end. It returns the complete
output as one `BytesView` and works without `std`. The engine has no public method that writes to
an output stream. The caller writes each chunk.

Signature support. XML signatures use crate-internal walks that collect output into `Vec<u8>`
chunks. Allocation-only builds have no allocator-backed memory provider for `bytesbuf`, so this
buffer stays private. Signature code charges each chunk before it keeps the chunk, and it
propagates errors.

Canonicalization has its own serialization rules. It does not use the streaming writer (§6).
Navigator operations do not copy the source tree. Contextual selections keep ancestor information
and separate membership for attribute and namespace nodes.

### 11.1 XML Digital Signature (`exemel::dsig`)

XML Signature signs XML content and verifies the signature. `exemel::dsig` implements W3C XML
Signature 1.1 over navigable trees and the canonicalizer (§11). It needs the `dsig` feature and
works with `no_std` plus `alloc`. CONFORMANCE.md reports the merlin test results.

These terms apply in this section:

- A digest is a cryptographic hash of content.
- A transform changes referenced content before hashing.
- A `Reference` element names the signed content, its transforms, and its digest.
- `SignedInfo` lists the references and algorithms. The signature value covers `SignedInfo`.

Verification parses existing `ds:Signature` elements. Signing builds a signature for references
that the caller supplies. Both support these forms:

- same-document references: `URI=""`, `#id`, and the supported XPointer forms
- the enveloped-signature transform
- inclusive Canonical XML 1.0 and 1.1 and Exclusive canonicalization, with or without comments,
  for references and for `SignedInfo`

Verification also accepts XPath filter transforms and base64 transforms. Verification reads the
`ec:InclusiveNamespaces/@PrefixList` parameter of Exclusive canonicalization. WS-Security and SAML
signatures use this parameter. Signing does not write it.

External references. Exemel never fetches an external `Reference` URI or a key-retrieval URI.
Verification records an external reference as unresolved and still verifies the in-document
references. `Verification::external_references_unresolved()` then returns true, and `is_valid()`
returns false. Signing rejects external references.

Coverage. Verification reports what was signed, not only that a signature is valid.
XML Signature Wrapping is an attack that moves the signed element.

The signature still
verifies, but the application reads other, unsigned content. So a boolean verdict alone is not
safe. `Verification::references()` returns a `SignedReference` for each `Reference`.
`SignedReference::anchor()` gives the first selected node, and `nodes()` gives the coverage after
transforms. `Verification::covers(node)` tells whether the signature covers a node.

- Use `is_valid()` together with `covers()` for each node that the application reads.
- `suspicious_wrapping()` flags common wrapping shapes. It is a hint and does not change
  `is_valid()`. The reliable defense is `covers()`.
- An invalid verification covers nothing.
- Coverage is per node. Coverage of an element does not imply coverage of its attributes or
  descendants.
- Results are snapshots of the unchanged source. After an edit to a verified `Document`, its
  coverage queries return false. Do not use a result with another navigator.

The verifier borrows the caller's `Navigator`. A namespace-axis view adds only synthetic namespace
nodes. Any temporary transform workspace stays separate from the original node handles.

Authentication order. Verification authenticates `SignedInfo` before it runs any
attacker-controlled processing. Phase 1 canonicalizes `SignedInfo` with a subtree walk over the
borrowed source. It then yields a `Verify` request.

Only a `true` answer lets phase 2 run.
Phase 2 resolves references, builds a namespace-axis view when XPath needs one, runs transforms,
and computes digests. An enveloped transform uses a borrowed view that hides the signature subtree.
It does not copy the referenced tree. So an unauthenticated attacker cannot reach these parts:

- the XPath filter
- the XSLT engine
- node-set canonicalization
- the enveloped transform

Verification limits:

- A reference can chain at most 32 transforms.
- XSLT transforms need the `dsig-xslt` feature, which the `dsig` feature does not enable. They also
  need `VerificationOptions::with_xslt_transforms(true)`.
- `verify` verifies one selected `ds:Signature`. `verify_first` verifies the first one in document
  order. `verify_all` verifies all of them, up to 64 by default.
- Each entry point has a `_with_options` form that takes `&VerificationOptions`.
- A `TransformBudget` limits transform work, with a default of 268,435,456 steps. The references of
  one signature or manifest share it.
- `verify_all_with_options` resets the budget for each signature and adds an aggregate operation
  budget.
- The per-signature budget does not cover parsing, the first `SignedInfo` canonicalization, or
  caller cryptography. Navigator verification limits canonical `SignedInfo` to 1 MiB.

Signing configuration. Signing uses three separate method types: `CanonicalizationMethod`,
`DigestMethod`, and `SignatureMethod`. A digest algorithm cannot be used as a signature method.
`SigningOptions::new` sets both required algorithms.

`SigningOptions::default()` is an incomplete
configuration with neither algorithm. The getters return `Option` values for unset algorithms,
not empty strings. Signing rejects these problems before it requests cryptography:

- a missing algorithm or reference
- inclusive canonicalization without a declared signature parent or detached placement
- incomplete key metadata

`SignReference` and `SigningOptions` implement `PartialEq`, `Eq`, and `Hash`. Verification reports
have no `Default`. `KeyInfo`, `X509Data`, and `ManifestVerification` support borrowed and consuming
iteration. Iteration does not interpret metadata or change trust policy.

Cryptography requests. Exemel contains no cryptographic code and depends on no async runtime.
Each operation returns `Result<SignatureStep<'a, T>>`. A `SignatureStep` is either
`Crypto(CryptoRequest)` or `Complete(T)`. A `CryptoRequest` has six variants: `Digest`, `Sign`,
`Verify`, `DigestStart`, `DigestUpdate`, and `DigestFinish`.

- The caller reads the algorithm URI and the input bytes from the request.
- The caller does the cryptography. Then `provide` resumes the operation, or `fail` stops it.
  Each answer consumes the request.
- The caller can await an external service before it answers. Exemel does not block on that
  service.
- A mismatch is `VerifyRequest::provide(false)`. A service failure goes to `fail`, so it stays
  different from an invalid signature.
- Errors stay outside `SignatureStep`. `Complete` means that the operation finished, not that a
  signature is valid.
- Dropping a request cancels the operation and releases its document borrow. It does not retry an
  external operation.

`SignatureStep` is `Send` when `T` is `Send`. `CryptoRequest` and each request type are `Send`.

Algorithms and key information. The crate provides the URIs of the XML Signature 1.1 SHA-2 digests
and of the RSA-SHA2 and ECDSA signature algorithms. `DigestMethod` and `SignatureMethod` also accept
custom URIs. A value in these enums is not an approval.

Truncated HMAC. Verification accepts one signature-method parameter, `ds:HMACOutputLength`, and
rejects every other parameter. The parameter truncates an HMAC signature to its leftmost bits.
Exemel accepts it only for the five HMAC methods of XML Signature 1.1. `model::parse` rejects these
lengths before any request:

- a length that is not a multiple of 8
- a length below the larger of half the hash length and 80 bits
- a length above the hash length
- a length that differs from the decoded `SignatureValue` length

`VerifyRequest::hmac_output_length` gives the checked length to the caller, who compares only those
bits. A length equal to the full hash length gives `None`, because no truncation applies. The
streaming profile accepts the parameter and uses the same checks.

The caller selects trusted keys and
approved algorithms. `KeyInfo` parsing and building have typed support for the 1.1 additions
`X509Digest`, `DEREncodedKeyValue`, and `KeyInfoReference`. `KeyInfo` is untrusted metadata, not
permission to trust a key. `DigestValue`, `SignatureValue`, and key-value payloads use the strict
`STANDARD` engine of the `base64` crate. It requires canonical padding and accepts XML whitespace.

Collected and incremental digests. Navigator operations come in two forms:

- `sign`, `verify`, and the other collected forms send each complete reference in one `Digest`
  request.
- `sign_incremental`, `verify_incremental`, and the other incremental forms send `DigestStart`,
  `DigestUpdate`, and `DigestFinish` requests. They take a `&(dyn Memory + Sync)` memory provider.
- Each update holds at most 65,536 bytes by default.
- Incremental verification streams node selections after XPath or enveloped filters and an
  optional final canonicalization transform. Other transform chains use collected `Digest`
  requests, so the caller must handle both forms.

The caller owns the hash state. Each digest identifier is local to its operation.
After completion, failure, or cancellation, the caller releases that state.
Both forms use the same canonicalization code.

The signature result. Signing completes with an immutable `Signature`, not with serialized source
XML. Its accessors return the computed values. `Signature::to_xml` and `Signature::write_xml`
serialize it and keep the signed `SignedInfo` text. The result stays valid only for the placement
declared before signing.

`sign_and_insert` takes the placement context from the actual parent. It keeps an exclusive borrow
of the document across cryptography requests. It appends the signature as the last child only after
a successful final answer. A failure or a dropped request leaves the document unchanged.
It rejects an insertion inside referenced content unless that reference uses the
enveloped-signature transform.

Event profile. The event path signs and verifies XML events without a payload tree. The payload is
the signed content. The signature metadata stays separate from the payload, as a detached
signature.

- `SignatureForStreaming::compile` consumes a standalone metadata navigator. It keeps the accepted
  fields and the canonical `SignedInfo` bytes.
- `SignatureForStreaming::verify_events` authenticates `SignedInfo` before it accepts payload
  events. If `EventVerifier::signature_valid()` is false, skip the payload. Then call `finish()` to
  get the invalid verdict.
- `sign_events` makes sure that the detached signing configuration is valid before it accepts
  payload events.
- With `std`, `sign_bytes` and `SignatureForStreaming::verify_bytes` accept encoded XML chunks.
- `sign_reader` and `SignatureForStreaming::verify_reader` read from an `EventReader` and answer
  requests through a borrowed `CryptoHandler`.

The sessions use the canonicalizer and send incremental digest requests. Each update holds at most
65,536 bytes by default. The sessions keep open-element context, ID uniqueness data, interned names,
and signature metadata. They do not keep a payload tree. Text events have no separate
transport-size limit. The `exemel::dsig` module documentation lists the other limits of this
profile.

The profile accepts empty references and bare-ID references. Each reference has no transform or one
canonicalization transform, in any of the six variants. The profile rejects these forms:

- `KeyInfo`, and method parameters other than `HMACOutputLength`
- external and XPointer references
- XPath, XSLT, and enveloped transforms

Empty and bare-ID references exclude payload comments, even with a method that keeps comments.
Selected processing instructions stay included. Subtree canonicalization includes the inherited
namespaces and `xml:*` attributes that apply. No hidden buffering or fallback to the navigator path
extends this profile.

Event spans. Event verification reports event spans, not document handles. A span is a one-based,
inclusive range of event positions.

- An empty reference spans `StartDocument` through `EndDocument`.
- A bare-ID reference spans its selected start tag through its matching end tag.
- A span identifies a selection. It does not authenticate comments, declarations, DTDs, or
  whitespace outside the root.
- Inherited canonicalization context can come from outside a span.
- A final mismatch removes all reference coverage.

The result is available only after the whole event document and every digest are complete. This
includes the search for duplicate IDs.

Signing `SignedInfo` as built. Signing signs the `SignedInfo` text that `build_signed_info`
produces. It does not parse and canonicalize that text again, because the text is already
canonical:

- It has no self-closing tags and no whitespace between elements.
- It has one namespace declaration on the root and at most one attribute on each element.
- Attribute values use `EscapeConfig::C14N_ATTR`, and text uses `EscapeConfig::C14N_TEXT`.
  The canonicalizer uses the same tables.
- In attribute values, `>` stays literal. Tab, line feed, and carriage return become hexadecimal
  character references.

With Exclusive canonicalization or a detached placement, signing uses the built bytes as they are.
With inclusive canonicalization under a parent, only the start tag changes. It renders the
namespaces and `xml:*` attributes that `SignedInfo` inherits from the parent.

The type system does not enforce this equality. Bytes that are not canonical give a signature that
other implementations cannot verify. The test `the_built_signed_info_is_already_canonical_under_every_method`
in `src/dsig/sign.rs` pins the equality. It parses the built text, canonicalizes it, and compares
the result. It covers all six canonicalization methods and several fragment shapes.

## 12. Code generation and shape specialization (`exemel_derive`, `exemel::xsd`)

When the shape of a document is known ahead of time, Exemel uses generated code.
The shape is the expected element and attribute structure.
Generated code specializes name dispatch, field binding, and serialization.
The tokenizer stays generic and uses the scanners in §13.
Generated readers consume DOM `Navigator` views or XML events.
Generated writers produce XML text, DOM documents, or XML events.

### 12.1 Tier 1: specialized dispatch

The derives in §12.2 share one dispatch design for input.
An expanded name is a namespace URI plus a local name.
For each type, the generated reader does these things:

- It matches each child by its expanded name, with a Rust `match` on string pairs.
- It stores each matched value directly in its target field, without an intermediate tree.
- It skips content that the type does not map, as §12.5 describes.

The DOM derive matches `(child.local_name(), child.namespace_uri())` and finds all child fields in one dispatch pass.
The event derive matches the namespace and local name of each start tag and each attribute.
An interner maps name strings to small integer atoms.
The match uses only strings that the derive writes into the code, so it does not depend on runtime interner atoms.
The event decoder skips an unknown subtree with a depth counter.
It ignores comments and processing instructions between fields.

The dispatch uses no perfect hash, length buckets, or trie.
The tokenizer under the generated code is the same for all types.

### 12.2 Tier 2: derive macros (`exemel_derive`)

The `exemel_derive` crate provides six derive macros:

- `ToXmlElement` writes a value as an element, either as XML text or into a DOM `Document`.
- `FromXmlElement` reads a value from a DOM element.
- `FromXmlElementBorrowed` reads a value that borrows text from a DOM document.
- `FromXmlEvents` builds a push decoder, which the caller feeds one event at a time.
- `ToXmlEvents` supports a lazy event encoder and direct writing for complete byte and string output.
- `FromXmlEventsBorrowed` reads a value that borrows text from the event source.

All six derives use the same `#[xml(...)]` attributes.
`crates/exemel_derive/src/xml_attributes.md` documents every option.
Field options map a field to an attribute, a child element, or text content.
Other options set names, namespaces, defaults, aliases, flattening, hooks, and unknown-content handling.
`Option` fields are optional, and `Vec` fields are repeated.
The borrowed derives accept named-field structs and newtypes, and borrowed fields use `#[xml(borrow)]`.

The traits and their derives are in `exemel::serialization`.
The derives need these features:

- `ToXmlElement` needs `derive` and `readwrite-dom`.
- `FromXmlElement` and `FromXmlElementBorrowed` need `derive` and `dom`.
- The three event derives need only `derive`. They need neither `dom` nor `std`.

The default features are `std` and `derive`.
Both `readonly-dom` and `readwrite-dom` enable `dom`.
The event traits and the scalar conversion traits are always available.
DOM input traits accept either DOM store.
`FromXmlElement::from_xml` parses into editable storage with `readwrite-dom`, and otherwise into compact storage with `readonly-dom`.

The push decoder from `FromXmlEvents::decoder` holds the partial Rust value, pending scalar text, and active nested state.
`Decoder::push` takes a borrowed `model::XmlEvent`.
Each event carries its own names, so the caller does not pass a separate interner.
After the last event, `finish` returns the value.
`ToXmlEvents::encoder` returns an `EventEncoder`, whose `next_event` lends one event at a time.
The encoder formats a field only when the caller requests its events, and it returns formatting errors as errors.

Complete byte and string output use the hidden, defaulted `ToXmlEvents::write_direct` hook.
Named-field derives and collection mappings override it to write into a `DirectWriter`.
Other mappings use the existing event source through the default hook.
Both paths share mapping limits, namespace state, and scratch text.
Blocking writer output stays lazy and forwards native events through `next_raw`, without conversion into public events.

`element_decoder` and `element_encoder` handle one subtree without document markers.
Helper methods drive the same engines:

- `from_events` and `read_element` read from an `EventReader`.
- `Records` iterates over the record elements under the root of an `EventReader`.
- `from_reader` reads from an `io::Read` source and needs `std`.
- `from_byte_chunks` reads byte chunks with a caller-supplied `ByteReader` and a handler for external-resource requests. The caller answers each request before the document succeeds.
- `to_xml_string` and `to_bytes` return a complete document. `to_chunks` passes owned output chunks to a callback.
- `to_writer` writes to an `io::Write` sink and needs `std`.

Non-strict `FromXmlElement` roots delegate to their generated field decoder.
This avoids two source copies of the same decoder for each navigator type.
Strict roots retain their separate unknown-content checks.
The non-LTO downstream fixture changed executable text from 1,469,752 to 1,444,852 bytes, a reduction of about 1.7%.
Its total executable size fell from 1,501,306 to 1,476,742 bytes.
These measurements do not establish a compile-time speedup.

Every derived type implements its mapping trait, so a nested field can be a generic type parameter.
The derives infer `where` bounds for each generic parameter.
A scalar field gets `ToXmlValue` or `FromXmlValue`.
A `#[xml(nested)]` field gets the matching DOM or event trait.
`bound(read = "...", write = "...")` replaces the inferred bounds for one direction.

Generated code names the crate `::exemel`.
DOM derives use the `dom` module of that crate for document types, mapping traits, and support code.
Event derives use its `stream` module, and the `serialization` module for mapping support.
If a caller renames the `exemel` dependency, `#[xml(crate = "path")]`, or its alias `crate_path`, gives the crate root.
All derives resolve `dom`, `model`, and `serialization` beneath that root.
The derives do not detect a renamed dependency, because the detection adds a manifest parser to every build that uses them.

The derives reject some errors at compile time.
An NCName is an XML name without a colon.
Each `rename`, `prefix`, `tag`, `content`, and `alias` value must be a valid NCName.
The derives also reject namespace bindings that XML forbids, such as the `xmlns` prefix or an empty namespace.
A second child for a single-value field is a run-time error, `Error::DuplicateField`.

### 12.3 Tier 3: schema-driven generation and validation (`exemel::xsd`)

The `exemel::xsd` module supports XSD code generation, schema inference, instance validation, and type annotation.
Validation covers supported XSD 1.0 features and the XSD 1.1 features that this section lists.
It does not claim complete standards conformance.

`exemel::xsd::generate(&doc)` turns an XSD into Rust source code.
The source defines structs with `ToXmlElement` and `FromXmlElement` derives, so §12.2 supplies their readers and writers.
The function borrows the navigator and does not need ownership, thread safety, or a `'static` lifetime.
Generation is most useful when a large, stable schema governs the data.
A build script can run it, and the `xsd_generate` and `xsd_generate_file` examples show the workflow.

`GeneratedCode::issues` lists the problems that the generator found:

- Omitted declarations and omitted constructs.
- Ignored attributes.
- Lossy types and lossy occurrence ranges.
- Namespaces that the code does not represent.
- Name collisions and invalid identifiers.

`GeneratedCode::is_complete()` means that the list is empty.
It does not mean that the schema is valid.

`Schema::compile(doc)` takes ownership of a parsed navigator and starts compilation.
It returns `Result<CompilationStep<Schema, CompilationError>, CompilationError>`.
`CompilationStep::Complete` holds the compiled, reusable `Schema`.
`CompilationStep::Document` holds an owned `compile::DocumentRequest` for a referenced schema document.
References from `include`, `import`, `redefine`, and `override` all produce requests.
`compile_with_options` also takes a `SchemaOptions` value.

The caller answers each request in one of three ways:

- `provide` supplies an owned navigator for the requested document.
- `unavailable` reports that the document is not available.
- `fail` reports a loading error.

Each answer consumes the request and returns the next step directly.
Referenced navigators can have different concrete types, and the caller does not box them.
Exemel keeps the main and referenced navigators without copying their trees.
The open request owns the compilation state, so compilation cannot complete while a request is open.
Dropping an unanswered request stops compilation and releases its documents.
A loading failure returns `CompilationError::Loading` with the original error and the requested location.

No separate finalization call exists.
Size limits count the serialized UTF-8 bytes of each navigator.
A counting sink counts them incrementally, without building the XML text.
`extract_hints_from_document` extracts the schema hints that an instance names.
To use them, pass them through `SchemaOptions::with_hints` when you compile.

Keep the compiled `Schema` and reuse it for many instances.
`Schema::validate(&doc)` takes any `Navigator` and returns `Result<ValidationReport, AssessmentError>`.
`ValidationReport::is_valid` tells whether the instance conforms, and `findings` lists the findings.
`ValidationReport::into_result` converts the report to `Result<T, ValidationErrors>`.
`validate_with_workspace` reuses a `ValidationWorkspace` across calls.
Load XML text, bytes, events, or I/O into a `Document` or `ReadOnlyDocument` first.

Validation supports these structures:

- The `sequence`, `choice`, and `all` compositors, including the relaxed XSD 1.1 `xs:all` occurrence rules.
- Element and attribute `ref`, named `group` and `attributeGroup`, and `mixed` content.
- Type derivation by `simpleContent` and `complexContent` extension and restriction.
- Abstract types and elements, `block` and `final` derivation control, and substitution groups.
- The `nillable`, `xsi:nil`, `xsi:type`, `fixed`, and `notation` features.
- The XSD 1.1 `xs:assert`, `xs:assertion`, `xs:alternative`, `xs:openContent`, `xs:defaultOpenContent`, and `xs:override` features.

The `any` and `anyAttribute` wildcards support XSD 1.1 `notNamespace` and `notQName`.
Element and attribute wildcards enforce `notQName` with explicit QNames, `##defined`, and `##definedSibling`.
The test `wildcard_defined_and_defined_sibling_exclusions_apply` in `crates/exemel/tests/xsd/wildcards.rs` covers these exclusions.

Simple types support `list` and `union`.
They support the `enumeration`, `length`, `minLength`, `maxLength`, `totalDigits`, `fractionDigits`, `whiteSpace`, and `pattern` facets.
They also support `minInclusive`, `maxInclusive`, `minExclusive`, and `maxExclusive`.
Patterns accept Unicode category escapes and escapes for recognized Unicode blocks.
`RegexProfile` selects the pattern grammar.
`UnknownBlockPolicy` selects the meaning of an unknown `\p{Is<Block>}` name: the empty set (the default), an error, or all characters.

Built-in lexical types enforce value ranges, including integer bounds and calendar and clock field ranges.
Exemel recognizes the XSD 1.1 built-ins `dateTimeStamp`, `yearMonthDuration`, `dayTimeDuration`, and `error`.
Compilation does not classify or reject every unsupported construct in a uniform way.

Identity constraints (`unique`, `key`, and `keyref`) use XPath for selectors and fields.
Their value keys apply the whitespace and equality rules of each field type.
Decimal keys keep their precision, Boolean spellings share one value, and `xs:string` keeps surrounding whitespace.
General and streaming validation share these atomic value rules.
General list keys keep their item types, and union keys use the accepted member type.
A `keyref` matches a key only when both values are equal in the same value space.

Calendar equality keeps integral seconds and normalized fractional digits.
`xs:time` normalizes every accepted zero-fraction midnight spelling before timezone adjustment.
`xs:dateTime` keeps next-day rollover.
XSD 1.1 assertions and alternative `test` expressions run on the XPath 1.0 engine.
Their arithmetic uses IEEE-754 doubles, not XPath 2.0 typed or arbitrary-precision arithmetic.

`Schema::with_max_validation_work` sets one work budget for each validation, with a default of ten million units.
Assertions, alternatives, identity-constraint expressions, `pattern` facets, and content-model searches share the budget.
Exhaustion is a resource failure, `AssessmentError::Processing`.
It is not a failed assertion, a false alternative, or a pattern mismatch.

A compiled schema keeps some immutable execution metadata for reuse.
The metadata uses more schema memory to reduce allocations during repeated validation.
Instance caches, namespace bindings, and PSVI state stay local to each validation.
Compiled schemas are `Send + Sync`, with or without `std`.

An attribute set with at least 32 attribute declarations gets a hash index of its declaration slots.
The index is a `hashbrown` `HashTable` with a fixed, unkeyed hash.
Smaller sets and sets with duplicate declaration names use linear lookup.
General and streaming validation keep declaration order and diagnostic order.
Streaming validation records present declared attributes in a `u128` bitmap, including sets below the hash-index threshold.
A type with more than 128 attributes allocates a temporary `Vec<u128>`, so fewer comparisons do not always mean fewer allocations.

`Schema::validate` accepts caller-supplied navigators.
To validate an `EventReader` or an `io::Read` source in full, parse a `Document` and call `Schema::validate`.
`SchemaForStreaming` provides the byte, event, and reader validation APIs.
Its `compile` and `compile_with_options` use the same request protocol, with `CompilationStep<SchemaForStreaming, CompilationError>`.
After references resolve, compilation tests whether the schema fits the streaming subset.
If it does not fit, compilation returns `CompilationError::Streaming` with diagnostics.

Streaming validation never approximates and never falls back to a DOM.
The caller decides whether to parse a document instead.
The streaming subset covers atomic string, token, Boolean, integer, int, and decimal types with their supported facets.
It also covers declared attributes, direct unambiguous sequences, and restricted identity constraints.
It rejects assertions and alternatives.

Both `Schema` and `SchemaForStreaming` also provide `validate_str(impl AsRef<str>)` and `validate_bytes(impl AsRef<[u8]>)`.
These methods validate complete input and return a report.
The byte method detects the encoding.
Generic reader and event interfaces keep their document-structure checks.
The full-schema helpers build a compact document.
The streaming helpers consume native parser events without a second document-structure check.

On the same `records3000` input, streaming `validate_str` uses 15,366,499 instructions, versus 22,186,130 for `validate_bytes`.
This saves about 31% when the caller already has decoded text.
Prepared DOM validation uses 8,622,288 instructions, and prepared event validation uses 9,033,567.
Those two controls exclude input parsing, so these results do not establish a streaming win over DOM construction plus validation.
The string path allocates 175,356 bytes in 3,007 blocks, versus 151,844 bytes in 3,013 blocks for the byte path.
The string path therefore reduces instructions, not allocated bytes.

Three private streaming plan tables use the shared secure map implementation.
Their keys are stable pointer identities, not addresses to dereference.
The map uses seeded hashing on supported targets and ordered lookup elsewhere.
Native 100-document measurements with 10, 100, and 1,000 prepared types reduced instructions by about 0.9%, 1.5%, and 4.5%.
The 72 attribute-width controls stay within 2% of their baseline instruction counts in either direction.
The implementation retains the map and presence tracking for their larger-schema benefit and uniform missing-attribute checks.

A compiled `SchemaForStreaming` offers these sessions:

- `byte_validator()` and `byte_validator_with_options(&reader_options)` create a `ByteValidator`. These byte APIs need `std`.
- `ByteValidator::push(chunk)` accepts XML byte chunks, and its consuming `finish()` returns the report.
- `validate_events()` creates an `EventValidator` with `push(&XmlEvent)`, `push_many`, and a consuming `finish()`.
- `validate_reader(reader)` validates an `EventReader`, such as `IoEventReader` or `StringEventReader`.
- The `*_with_workspace` variants reuse a `ValidationWorkspace`.

The byte validator drives the same event evaluator as the event validator.
It uses the crate-private `PushReader` and `DecodeBuffer`, which is the decoder that `IoEventReader` also uses.
The decoder detects the encoding, joins split characters and declarations, and finishes before the parser finishes.
Exemel releases consumed decoded text and keeps neither the encoded nor the decoded instance in full.
Sessions build no DOM and keep only parser and validation state.
External resources are not supported, whatever the parser options.

A streaming failure is final.
Each `push` or `finish` after a failure returns the original error.
Event sessions need a complete document envelope and a final `finish`.
Successful `push` calls alone are not a verdict.
`with_max_validation_work` sets one work budget that all pushes of a session share.

`exemel::xsd::infer(&doc)` derives a permissive XSD from an example document.
It fills the role of .NET `XmlSchemaInference`.
Unqualified elements merge by local name.
Simple content narrows to the tightest of `boolean`, `int`, `long`, `integer`, `decimal`, `double`, and `string`.
A parent's children become an `xs:sequence` when their order is consistent and no child repeats.
Otherwise they become an unbounded `xs:choice`.

Lax `##other` wildcards admit namespaced elements and attributes, because an unqualified declaration does not match them.
The root element must have no namespace.
The result accepts the example, but it does not infer a business contract.
Review the inferred types, occurrence models, and wildcards before you accept other documents with it.

PSVI type annotations are the types that validation assigns to nodes.
`Schema::validate_psvi(&doc)` validates a caller-held navigator and returns `ValidationReport<Psvi>`.
It fills the role of the .NET `XmlSchemaValidator` PSVI augmentation.
The `Psvi` value is available only after successful validation.
It maps node handles to `TypeInfo` values, through `element_type` and `attribute_type` lookups.
It honors `xsi:type` overrides and conditional type selection.

`TypeInfo` gives the local type name, the namespace URI, and the `Simple` or `Complex` kind.
An anonymous type has no name and no namespace, and built-in types use the XML Schema namespace.
Exemel returns a separate annotation map and does not change the DOM annotation store.
This is not a complete W3C PSVI, because it does not rewrite the instance or add default attributes.

Caller-controlled XML parsing returns `exemel::Error`.
XSD compilation returns a `CompilationError` with five variants:

- `Schema` holds a list of `CompilationDiagnostic` values.
- `Streaming` holds the `ValidationErrors` from the streaming subset test.
- `Loading` holds the requested location and the original loading error.
- `ResourceLimit` names the `CompilationResource`, the limit, and the location.
- `Navigator` holds the location and the original navigator error.

Each `CompilationDiagnostic` holds one finding.
It has the `message()`, `location()`, `path()`, `position()`, and `category()` accessors.
Applications build a diagnostic with `new`, `with_location`, `with_path`, `with_position`, and `with_category`.
Loading and navigator failures expose their original errors through `source()`.
The contract does not include constraint codes or a uniform class for unsupported features.

A `CompilationResource` names one of these budgets:

- The serialized bytes of the main document.
- The count and serialized bytes of schema documents, and the count of requests.
- The type-derivation depth and the compositor depth.
- The component expansions and the regex instructions.

`SchemaOptions` has getters and builders for five budgets.
They are schema documents, schema serialized bytes, schema requests, component expansions, and regex instructions.
Type-derivation depth has a fixed limit.

Document and streaming validation both return `Result<ValidationReport, AssessmentError>`.
`AssessmentError::Parse` reports a reading, decoding, or parsing failure, or an invalid event sequence.
`AssessmentError::Processing` reports a resource or feature restriction that stopped validation.
Schema violations are findings in the report, not errors.
Each `ValidationError` has a `kind` (`Schema` or `Instance`), a machine-readable `category`, a `message`, and an optional `path` and `position`.

DOMs do not keep source positions, and event findings give paths.
So an unknown position is `None`, not `Position::START`.
Parsing errors still carry their real positions.

The crate-private `xsd::convert` module converts between XSD lexical forms and Rust values.
It provides `to_bool`, `to_i8` through `to_i128`, the `to_u*` functions, `to_f32`, `to_f64`, and the `from_*` functions.
The conversions follow XSD strictly.
For example, `to_f64` accepts `INF`, `+INF`, `-INF`, and `NaN`, but rejects the Rust spellings `inf` and `infinity`.
The module also collapses whitespace and encodes and decodes names in the style of .NET `EncodeName` and `DecodeName`.
Name encoding round-trips exactly and escapes ambiguous `_xHHHH_` underscores.

No public standalone XSD lexical or name conversion API exists.
For validation, external callers use `Schema::compile`, `Schema::validate`, and `SchemaOptions::with_hints`.
For schema generation, they use `generate` and `infer`.

Two places diagnose schema correctness faults.
`parse::compile` rejects faults while it builds each component.
`check::schema_errors` then walks the assembled schema.
Compilation computes its findings once per compiled schema, and validation puts them before the instance findings.
All four reports of `check::schema_errors` are reachable through public `Schema` validation.
For two of them, it is the only diagnosis.

UPA (Unique Particle Attribution) is the rule that one particle matches each element.
A Glushkov automaton is a finite automaton built from a content model.
The four reports are these:

- A UPA violation. The compiler runs the exact Glushkov UPA test itself, unless a schema document contains `xs:redefine` or `xs:override` or a resource budget runs out. `check::schema_errors` runs the test only when the compiler did not.
- A substitution-group member whose type does not derive from the head type. The compiler misses this fault when the head type is a union. In that case, a member type derives from the union only by being one of its named members.
- A derivation from a `final` base. The compiler covers `complexContent` extension and restriction and `simpleContent` extension. For `simpleContent` restriction, `check::schema_errors` is the only diagnosis.
- An undeclared substitution-group head. The compiler rejects a missing head. If an `xs:import` does not resolve, the compiler cannot tell a missing head from a head in the unfetched schema. So it leaves the case to `check::schema_errors`.

The last three cases are gaps in the compiler, not a deliberate division of work.
If the compiler closes them, the matching parts of `check::schema_errors` become dead code.
These tests reach the cases through the public validation API:

- `element_substitutes_for_union_typed_head_via_named_member` in `crates/exemel/tests/xsd/substitution_groups.rs`.
- `undeclared_substitution_group_head_is_diagnosed_when_an_unresolved_import_could_have_held_it` in the same file.
- `final_base_is_diagnosed_by_the_schema_check_pass_for_simple_content_restriction` in `crates/exemel/tests/xsd/complex_types.rs`.
- `upa_violation_in_choice_is_reported` and `upa_cross_nullable_sequence_is_reported` in `crates/exemel/tests/xsd/content_models.rs`. The compiler can report these UPA faults first.

The unit test `schema_error_checker_covers_final_substitution_and_upa_paths` in `crates/exemel/src/xsd/validate/check.rs` calls `schema_errors` directly.
It therefore cannot detect a public path that stops reaching `check::schema_errors`.

XSD 1.1 separates equality from identity for `xs:float` and `xs:double`.
The two relations disagree for exactly two cases.
`NaN` is identical to itself but not equal to itself.
`+0` and `-0` are equal but not identical.
Bounds facets use equality, and `enumeration` uses identity.

Exemel follows this rule for `NaN`.
An instance `NaN` matches an `enumeration` that names `NaN`.
It satisfies no range facet, because a comparison with `NaN` is never true.
The internal comparison returns `None` for incomparable values.
An explicit test makes `None` fail each range facet, so `NaN` cannot pass any bound.

Exemel deviates for signed zero on purpose.
`+0` and `-0` share one `enumeration` key, so `enumeration` uses equality, not identity.
As a result, a schema cannot admit one zero and reject the other, and no known schema needs that.
The alternative makes enumeration keys disagree with bounds keys for two values that print the same in every diagnostic.
`crates/exemel/tests/xsd/facets.rs` tests the whole matrix, for both `NaN` and signed zero.

### 12.4 Schematron validation (`exemel::schematron`)

ISO Schematron is a rule language of XPath assertions about a document.
`exemel::schematron` validates documents against Schematron rules, with the Exemel XPath engine.
It is not a complete ISO Schematron implementation.
It does not add the PSVI, inference, or code generation of XSD.

`Schematron::compile(doc)` compiles a `<schema>` in the ISO or legacy namespace.
It and `compile_with_options` return `Result<CompilationStep<Schematron, CompilationError>, CompilationError>`.
A request takes an owned navigator and returns the next compilation step.
Exemel requests each distinct base-relative `include` or `extends` href once, depth-first.
An unavailable reference is a final error.
XML parsing and resource I/O stay the caller's responsibility.

`CompilationError` has five variants:

- `Schema` holds diagnostics with a message and an optional source href and path.
- `Streaming` reports a schema outside the streaming subset.
- `Loading` and `Navigator` keep the original error and its location.
- `ResourceLimit` names the resource, the set or fixed limit, and the location.

`SchematronOptions` sets three compilation limits.
They are the main document serialized bytes, the referenced documents (default 256), and the referenced serialized bytes (default 32 MiB).
The referenced budgets exclude the main schema, which has its own limit.
Discovery and expansion share fixed limits of 100,000 work units and 32 MiB of logical content.
Cached includes and abstract-rule copies use the same allowance before expansion.
These limits do not depend on source document counts, byte limits, or nesting depth.

Each rule `context` is an XPath pattern.
Exemel splits a union context into its branches.
It keeps an absolute path unchanged and adds `//` before a relative path.
Within a pattern, the first rule that matches a node claims it, and the following rules skip that node.

`validate(&doc)` returns a `DocValidator` iterator.
Each matched rule evaluates the `test` of its `assert` and `report` elements at the matched node.
A false `assert` test and a true `report` test each produce a `ValidationMessage`.
The message has a kind, `id`, `role`, test source, and rendered text with `value-of` and `name` output.
`is_valid()` is true when no `assert` failed, because reports are informational.
Operational failures are `Error` values, not assertion messages.

XPath sees `<ns>` prefix bindings and `<let>` variables at schema, phase, pattern, and rule level.
Unprefixed XPath element names match only elements in no namespace.
The instance default namespace and schema `xmlns` declarations do not replace explicit `<ns>` bindings.
When several `<ns>` elements bind one prefix, the last binding in schema order applies.
Both `Schematron` and `SchematronForStreaming` follow this rule.
The test `duplicate_ns_prefixes_resolve_to_the_last_binding_in_dom_and_streaming` in `crates/exemel/tests/schematron/streaming.rs` covers it.

Exemel supports phases, abstract patterns and rules, includes, external extensions, diagnostics, and properties.
It also supports auxiliary documents at validation time.
Element-content `<let>` values can expose comments and processing instructions to XPath.
When you filter sources, use the lossless `DocumentFilter::SCHEMATRON` policy.

For document validation, the phase selector is a validation-time choice:

- `#DEFAULT` uses `@defaultPhase`, or all patterns when that attribute is absent.
- `#ALL` runs all compiled patterns.
- A named phase activates its pattern IDs.

An unknown selector is an error.

Parse each instance yourself, then borrow it through `validate`.
`validate_with_options(&doc, options)` takes ownership of a `ValidationOptions` value.
`ValidationOptions` selects the phase and sets the work limit and the referenced-document count and byte limits.
The default work limit is 10,000,000 units.
Both methods return an iterator of `Result<ValidationItem>`, with no outer `Result`.
The primary navigator stays borrowed until completion or abandonment.

`Navigator` has `Sync` as a supertrait, so the iterator that borrows it is `Send`.
`ValidationItem::Message` owns one finding.
`ValidationItem::Document` owns a `compile::DocumentRequest` with a local continuation.
Requests do not borrow the iterator, so they can stay alive across an `await`.
Answer each request before you advance the iterator.
An unanswered or dropped request causes a final error, and Exemel rejects answers that arrive after the iterator drops or fails.

`provide(navigator)` supplies an owned navigator, and evaluation resumes on the next iteration.
`unavailable` and `fail` are final.
`fail` keeps the original error for the next iteration.

A lossless workspace maps the borrowed main navigator and the owned auxiliary navigators into one cursor space.
It does not serialize or reparse them.
It keeps namespace axes, ID lookup, comments, and processing instructions.
It caches each URI once.
Each input tree has its own atom translation table, built once.
Tables from different source interners cannot share a translation prefix.

Translation slots use the shared materialization allowance.
Each table charges the interner length times the size of one atom.
Interner string storage is not part of that slot accounting.
An internal future suspends at requests and findings, and it does not repeat evaluation or findings when it resumes.
Main findings use ordering buffers across patterns.
Auxiliary findings follow them, and each auxiliary document has its own ordering buffer.

No eager report wraps the iterator.
Request budgets exclude the main document and count serialized UTF-8 XML, not source bytes.
These navigator APIs work without `std`.

Materialization is the copying of values into owned storage.
Each validation operation shares a 64 MiB allowance for cumulative materialization work.
It covers XPath values, copied bindings, finding content, generated fragments, and location caches.
The allowance is a conservative count, not a physical heap limit, and it does not reset after a yield.
Document validation computes sibling ordinals in one forward scan when it first needs a location.
It caches rendered paths within the operation.

XSD, Schematron, and XSLT loading steps share `DocumentRequest<'a, Step, E, C>`.
`DocumentRequest`, `CompilationStep`, and `CompilationDiagnostic` have one public path, the `exemel::compile` module.
That module and `Error::diagnostics()` exist when at least one of the `xsd`, `schematron`, or `xslt` features is enabled.
The compiler modules and the crate root do not reexport these types.
The default `C` parameter stores a boxed `Send + Sync` one-shot continuation, so every request is `Send + Sync`.
Match the `Document` variant of a step to avoid naming that storage type.

Request debug output shows the location but not the suspended session.
`Schematron` validates caller-supplied navigators only.
Only `SchematronForStreaming` provides byte and event sessions.

`SchematronForStreaming` evaluates a narrower subset of rules from start tags.
Contexts are QName paths, such as `item`, `order/item`, or `/order/item`, and unions of them.
Tests use attribute presence, attribute comparison with a literal, `true()`, `false()`, `not(...)`, `and`, and `or`.
Variables, auxiliary documents, navigational XPath, predicates, and dynamic message expressions are rejected.
`compile` and `compile_with_options` return `CompilationStep<SchematronForStreaming, CompilationError>` with caller-answered requests.
The support test covers inactive patterns too, and it rejects an unsupported schema before any instance input arrives.

There is no automatic DOM fallback.
For an unsupported schema, compile a general `Schematron` instead.
A completed streaming schema owns its state.
`SchematronForStreamingOptions` fixes its phase and its work limit.

`byte_validator` and `byte_validator_with_options(&reader_options)` create a `ByteValidator`, which needs `std`.
`ByteValidator::push(&[u8])` borrows input and returns `Result<ValidationMessages<'_>>`.
Draining this iterator decodes, parses, and evaluates the available events.
The consuming `finish(self)` finalizes the decoder before the parser.
It returns the completion findings as `Result<ValidationMessages>`.

`validate_events()` returns an `EventValidator`.
Its `push(&XmlEvent)` returns `Result<ValidationMessages<'_>>`, and each event carries its own names.
`push_many` takes several events, and the consuming `finish()` returns `Result<()>`.
Drain the `EndDocument` push before you call `finish`.
`validate_reader` validates an `EventReader` and returns `Result<ValidationReport>`.
Byte and event sessions share one event evaluator, including the document envelope rules.

Both `Schematron` and `SchematronForStreaming` provide `validate_str(impl AsRef<str>)` and `validate_bytes(impl AsRef<[u8]>)`.
These methods validate complete input. The byte method detects the encoding.
The full Schematron methods return an error if validation requests an auxiliary document.
Use the caller-driven document validation interface when you must answer those requests.

A private async driver suspends after each message, also within one event or byte chunk.
Each message owns its storage and can stay alive across an `await`.
Drain each iterator until it returns `None`.
Dropping an iterator early cancels the session, even after its last finding.
Operational failures are sticky and appear once, and assertions stay findings.
The event evaluator renders a location only after an assertion fires.

The shared `DecodeBuffer` and `PushReader` keep split encodings and reclaim consumed prefixes.
Cumulative encoded-byte limits survive reclamation.
Sessions do not keep findings.
Nesting, incomplete constructs, and name and sibling indexes still use memory, so memory use is not constant.
Streaming input accepts at most 4096 distinct interned names.
Each rule context and each assertion test is limited to 4096 bytes.

Diagnostics and properties are extra rendered text in assertion reference order.
`xml:lang` is metadata and does not select a locale.
`role` does not affect validity.
Main-instance findings come in node order.
Findings from `@documents` follow, ordered within each referenced document.

SVRL (Schematron Validation Report Language) is the standard XML report format.
`ValidationReport::to_svrl` returns `Result<String>` containing escaped SVRL with failed assertions,
successful reports, diagnostic references, and property references. It rejects characters
forbidden in XML, including NUL.
It does not include `active-pattern` or `fired-rule` elements.
Collect owned messages into a `ValidationReport` for report accessors or a complete SVRL string.
`to_svrl` writes XML 1.1 when a finding contains a control character that XML 1.0 forbids.

`SvrlSerializer` writes SVRL incrementally into caller-supplied memory.
`push(&message)` borrows one finding and returns `SvrlChunks`.
It rejects a finding that contains a control character that XML 1.0 forbids.
`finish()` writes the closing element, or the complete empty document when there are no findings.
Each chunk holds at most `output_chunk_size` bytes, 65,536 by default, and `with_output_chunk_size` changes the size.

The serializer and `to_svrl` share token generation and escaping.
Tokens borrow finding values, so escaping does not build a serialized finding.
Drain each iterator until it returns `None`.
An early drop cancels serialization, and each following call returns the same error.
Call `finish()` only after successful validation.
After a failure, drop the serializer and treat the delivered XML as incomplete.

Document validation and SVRL serialization need allocation but not `std`.
Read-only navigators need `readonly-dom`.
The streaming subset works without `std`, and the caller chooses the reader parsing policy.
Findings stay provisional until input processing and finalization succeed.
A failure does not withdraw findings that were already yielded.

### 12.5 Robustness for unexpected content

Generated readers tolerate content that the type does not expect.
They accept child elements in any order.
They ignore comments and processing instructions between fields.
Missing optional fields stay `None`, and `Vec` fields collect repeated children.
A second child for a single-value field returns `Error::DuplicateField`.

Each type selects one policy for unknown content:

- By default, the reader ignores unknown attributes and child elements and skips the unknown subtrees.
- A `#[xml(catch_all = "attributes")]`, `#[xml(catch_all = "children")]`, or `#[xml(catch_all = "text")]` field captures unknown content into `UnknownAttributes`, `UnknownChildren`, or `UnknownText`.
- `#[xml(deny_unknown)]` rejects unknown content after the known fields and catch-all fields claim their content.

Binding always uses expanded names, so prefix rebinding does not break generated readers.
`MixedContent` keeps the order of text and child elements, and it can keep comments and processing instructions.

### 12.6 Compiled writers

The `ToXmlElement` derive generates a writer for each type.
The output structure is known at build time, so the derive turns constant markup into string literals.
The generated writer does these things:

- It writes each scalar element field with literal open and close tags. A constant namespace declaration is part of the literal open tag.
- It writes each attribute field with a literal ` name="` prefix.
- It declares the namespace of each prefixed attribute field once, on the container element.
- It reserves the output string once, with `String::with_capacity`.
- It writes the container element name, which the caller supplies, at run time.

The capacity estimate is the length of the literal markup plus fixed slack values.
The slack is 32 bytes for the container tags and 8 bytes for each scalar value.
Each other field adds 16 bytes.
The estimate is only a hint, because the string grows on demand.

Every scalar value goes through `Context::write_text` or `Context::write_attribute`.
These functions reject characters that XML forbids, enforce `Limit::ScalarBytes`, and escape the text.
Long values use bulk character validation and adaptive escape scanning.
Short values retain the scalar path.
The escape loop copies each run of safe bytes with one `push_str`.
Numbers and Booleans use the same path, and `ToXmlValue::xml_value` formats them with `Display`.
Optional and repeated fields branch at run time.

The private integer-formatting candidate regressed short-record benchmarks and was removed.
Integer formatting flags and float spelling remain unchanged, and `ToXmlValue` has no new methods.
For 64 KiB values, bulk validation and escaping reduced plain-text instructions by about 90% and dense-escape instructions by about 25–29%.
The short scalar controls add about 0.7–1.2% for selection between scalar and bulk paths.
The 500-contact element writer adds about 0.6%.
These small costs are accepted for the large-value gains without a new scalar API.

The `ToXmlEvents` derive also writes directly through the hook in §12.2.
Its lazy encoder remains available, and both paths use the stream writer's escaping rules.
Prepared 500-record byte and string output used about 32–45% fewer instructions.
The contacts fixture reduced allocations from 3,524 to 22, mostly fixed output and name-table costs.
Blocking writer forwarding reduced instructions by about 2–4% without reducing allocations.
The complete serialization benchmark executable stayed within 0.1% of its baseline size.

## 13. Vectorization in the internal scanners

Exemel speeds up byte scanning with the `memchr` crate and with SWAR code.
SIMD instructions process several bytes with one instruction.
SWAR (SIMD within a register) tests all bytes of one integer word at once.
First-party code has no SIMD intrinsics and no `unsafe` code (§2 principle 5, §15).
The vector code and its `unsafe` blocks are inside `memchr`.

The `memchr` crate selects its vector code by target:

- On x86_64 with the `std` feature, Exemel enables `memchr/std`. Then `memchr` selects AVX2 at run time when the CPU has it, and SSE2 otherwise.
- On x86_64 without `std`, `memchr` uses SSE2.
- On aarch64, `memchr` uses NEON. On wasm32, it uses simd128 when the target enables that feature.
- Other targets use the portable fallback in `memchr`.

No first-party code calls `is_x86_feature_detected` or uses `core::arch`.

The reader has its own scanners in `crates/exemel/src/reader/scan.rs`:

- `find_byte`, `find_byte2`, and `find_byte3` test the first 4 words with SWAR. If they find no match, they call `memchr`, `memchr2`, or `memchr3`.
- `find` searches for multi-byte delimiters such as `-->`, `]]>`, and `?>`. It tests up to 8 matches of the first byte, then calls `memchr::memmem`.
- `token_end` and `quoted_value` find the end of a token or a quoted value with SWAR. `quoted_value` also reports whether the value needs normalization.
- `start_tag` finds the boundaries of a start tag with `token_end` and `find_byte3`, and it skips `>` inside quoted values.
- `doctype_extent` finds the end of a DOCTYPE with a SWAR delimiter scan.
- `ascii_name_run` and `ascii_ncname_run` measure runs of name bytes with 256-entry lookup tables over whole words.

Other modules call `memchr` directly.
They include the parser, entity decoding, DTD handling, encoding detection, URI handling, DOM code, and `writer/checked_text.rs`.
The reader updates line and column numbers with `memchr2_iter` over carriage returns and line feeds.

The private `crates/exemel/src/simd` module holds the scanners that the writers share:

- `find_byte` calls `memchr`.
- `first_text_escape` calls `memchr3` for `&`, `<`, and `>`. Callers handle carriage returns separately.
- `first_attr_escape` finds the first of seven bytes: `&`, `<`, `>`, `"`, tab, line feed, and carriage return. `memchr` searches for at most three bytes, so this function uses a SWAR `hasvalue` test on each `usize` word.
- `find_byte3` calls `memchr3`. It exists for canonical XML (c14n), benchmarks, and tests.

The other functions of the module exist only for tests and benchmarks.
Differential tests compare each scanner with a scalar reference in `simd::scalar`.

The writer in `crates/exemel/src/writer/emit` escapes text in these steps:

- If a text or attribute value has no byte to escape, the writer copies the value in one bulk copy.
- For UTF-8 output, after the first escape, `staged_escape.rs` scans 64-bit words with SWAR. It stages output in a 256-byte stack buffer and appends each full buffer as one block.
- After 8 clean words in a row, the staged scan returns to the `simd` scanners for the long clean run.
- For other output encodings, the writer calls the `simd` scanners again after each escape.

Dense escapes leave short runs between escapes.
A vectorized scan costs more to start than such a short run, so the staged scan uses word-sized SWAR steps.
The stack buffer also replaces one pooled append per piece with one append per block.

Canonical XML output uses `find_byte3` and `find_byte` from the `simd` module.
`c14n/chunk_output.rs` and the XSLT result writer use `first_attr_escape`.
Scans that `memchr` and SWAR do not cover use plain loops over byte slices.

## 14. Native XML mapping

Exemel maps Rust types to XML through its own traits and derive macros (§12.2).
`serialization::FromXmlElement` and `serialization::ToXmlElement` operate on DOM elements.
`serialization::FromXmlEvents` and `serialization::ToXmlEvents` operate on XML events.
These APIs use `#[xml(...)]` attributes and the `model::XmlName` type.
`crates/exemel_derive/src/xml_attributes.md` lists the supported mappings.

Serde does not map Rust types to XML in Exemel.
The optional `serde` feature adds Serde as a runtime dependency only for the report types (§16.1).
Development tools also use Serde and `serde_json` to read JSON fixtures and measurement reports.

## 15. Safety model

Every first-party crate root has `#![forbid(unsafe_code)]`.
The first-party crates are `exemel`, `exemel_derive`, `exemel_derive_impl`, and `exemel_test_corpus`.
The rule includes the private scanners in §13.
Two tests in `crates/exemel/tests/core/forbid_unsafe.rs` enforce it.
`every_first_party_crate_forbids_unsafe_code` finds each crate root and requires the attribute.
`no_first_party_crate_contains_unsafe` searches every `src/` tree for `unsafe` code.

Third-party dependencies hold all `unsafe` code that Exemel runs.
Examples are `memchr`, `internity`, `compact_str`, and `encoding_rs`.
The `unicode-general-category` crate has only safe tables.

Development targets outside the `src/` trees can use `unsafe` code.
`crates/exemel/docs/SECURITY.md` requires a documented safety justification for each such operation.
These targets use `unsafe` code:

- The libxml2 differential harnesses in `crates/exemel/tests/reader/differential_libxml2.rs` and `crates/exemel/tests/xsd/differential_libxml2.rs`. They load libxml2 with `libloading` and call it through `unsafe extern "C"`.
- The counting allocators in `crates/exemel/tests/derive/allocations.rs`, `crates/exemel/tests/xsd/allocations.rs`, and `crates/exemel/benches/support/alloc.rs`.
- An inotify probe through `libc` in `crates/exemel/tests/xsd/security.rs`.

These targets are tests and benchmarks, and Exemel does not ship them.

Malformed input does not make the reader panic.
These tests enforce that property:

- The bolero property tests in the `test_property` module of `crates/exemel/src/reader/mod.rs`. Examples are `reader_never_panics_and_terminates`, `reader_byte_entry_points_never_panic`, `reader_recovery_never_panics_and_terminates`, and `reader_entity_expansion_never_panics`.
- `does_not_panic_on_arbitrary_prefixes` in `crates/exemel/tests/reader/robustness.rs`.
- The exploit regression tests in `crates/exemel/tests/reader/security.rs`.

`cargo bolero test` also runs the property tests as fuzz targets, as `SECURITY.md` describes.
The test `reader_depth_is_bounded` makes sure that the depth limit holds.

`ReaderOptions` bounds resource use, and every limit has a default:

- Element depth is 512, or 256 with `ReaderOptions::hardened()`.
- The entity expansion limit is 10,000,000, or 1,000,000 with `hardened()`. Entity nesting depth is 40, or 20 with `hardened()`.
- Attributes per element are 8192, or 256 with `hardened()`.
- Name length is 1024, text length is 16 MiB, and declaration length is 4096.
- DTD work and incremental work are 64 MiB each.
- External resource requests are 10,000.
- Document size is unbounded, or 32 MiB with `hardened()`.
- Distinct names are unbounded, or 100,000 names and 8 MiB of name bytes with `hardened()`.

`hardened()` also sets `DtdPolicy::Prohibit`.
Validators have their own work limits, such as `Schema::with_max_validation_work` (§12.3) and the Schematron `ValidationOptions` (§12.4).

Numeric widths fit the adversarial extreme, not the typical case.
Input controls these counters, and `max_document_size` is unbounded by default.
So each counter is either wide enough for any input that a document can express, or it saturates.
The reader's `line` and `column` are `u32` values that saturate at `u32::MAX` and do not wrap.
A clamped position is imprecise, but a wrapped position points near the start of a file for an error near its end.

`xs:duration` stores its signed calendar month count as an arbitrary-precision integer (`IBig`).
It keeps seconds exact as an arbitrary-precision integer with a separate fractional part.
A duration can name an arbitrarily large number of years.
Rounding either quantity through `f64` or clamping months to a fixed-width integer would make
distinct durations compare as equal, inverting a `minInclusive` or `maxInclusive` result and
accepting a value that the facet excludes.
Calendar comparison therefore adds the arbitrary-precision month count without narrowing or
clamping it; only the resulting day of each reference date clamps to the last day of the target
month (following proleptic-Gregorian leap-year rules), per XSD duration ordering.

Exemel is secure by default against XXE (XML external entity) attacks, as §5.9 describes.
No parse path fetches an external DTD, an external entity, or a URI.
When the reader needs external DTD or entity text, it yields a `ResourceRequest`, and the caller decides whether to answer it.
`DtdPolicy::Prohibit` rejects any `<!DOCTYPE>`, and `ReaderOptions::hardened()` gives a hardened preset in one call.
XSLT `document()`, `xsl:include`, and `xsl:import` yield document requests that the caller answers.
Exemel itself never reads the network or the file system to answer them.

## 16. Crate/workspace layout

The workspace uses Rust edition 2024 and a minimum supported Rust version (MSRV) of 1.95. It
contains four crates:

- The `exemel` crate is the runtime crate. It is the single runtime package, and it contains
  every feature-gated module that this section lists.
- The `exemel_derive` crate is the proc-macro target for the derive macros (§12.2). It runs on the
  host and emits code that compiles without `std`.
- The `exemel_derive_impl` crate contains the expansion code that `exemel_derive` calls.
- The `exemel_test_corpus` crate is an unpublished helper (`publish = false`). It owns all
  conformance archives and first-party fixtures, and the runtime tests get them through its API.

Each runtime component is a module of the `exemel` crate, for example `exemel::dom::Document` and
`exemel::stream::adapters::StringEventReader`. There are no separately published runtime component
crates. Code that the derive macros generate uses the same module paths. Top-level entry points,
such as `XPath::compile`, accept `impl AsRef<str>` when they do not need ownership. Borrowed
constructors and hot accessors keep concrete types.

The `std` feature is on by default. If you disable it, `exemel` builds as `no_std` with `alloc`.
Every public module compiles without `std`. This includes the event readers and writers,
serialization, both document stores, XPath, XSLT, c14n, XML Signature, XSD, and Schematron. Their
event sessions work without `std`, with the same supported subsets and completion rules. The XSD,
Schematron, and XSLT streaming types also compile schemas and stylesheets without `std`.

The `std` feature adds these items:

- The blocking I/O adapters in `stream::adapters`: `IoEventReader` with
  `IoEventReader::from_reader`, `IoEventWriter`, and `ElementScope`.
- The file writers `Document::write_file` and `ReadOnlyDocument::write_file`.
- The encoded-byte sessions of `c14n`, `dsig`, `xsd`, `schematron`, and `xslt`, for example
  `c14n::ByteCanonicalizer` and `xslt::ByteTransformer`.
- The `bytesbuf` pools and the runtime SIMD detection in `memchr`.

`stream::ByteReader` and the DOM byte parsers do not need `std`. Without `std`, builds with the
`xpath` feature use `libm` for floating-point math. The `xslt` and `xsd` features enable `xpath`.

Event reading, writing, and serialization are always available. The default features are only
`std` and `derive`. Document and processing features are opt-in, so you must enable each optional
feature explicitly. XML 1.0 and XML 1.1 parsing are always available, and the declared version of
a document selects its parsing rules. The optimized byte scanners are internal, and they need no
Cargo feature. The table lists the features in `crates/exemel/Cargo.toml`.

| Feature | Enables | Adds |
| --- | --- | --- |
| `default` | `std`, `derive` | Standard-library support and the XML mapping macros |
| `std` | `bytesbuf/std`, `dep:ahash`, `memchr/std` | I/O adapters, `bytesbuf` pools, and runtime SIMD detection |
| `dom` | None | Shared document navigation through `Navigator` |
| `readwrite-dom` | `dom` | The mutable `Document` store |
| `readonly-dom` | `dom` | The compact read-only `ReadOnlyDocument` store |
| `xpath` | `dom` | The XPath 1.0 engine |
| `xslt` | `xpath`, `readwrite-dom` | The XSLT 1.0 processor |
| `c14n` | `dom` | Canonical XML |
| `derive` | `dep:exemel_derive` | The derive macros |
| `xsd` | `xpath`, `readonly-dom`, `dep:ibig`, `dep:unicode-general-category` | XSD validation, code generation, and schema inference |
| `schematron` | `xpath`, `readonly-dom` | ISO Schematron validation |
| `dsig` | `c14n`, `xpath`, `readwrite-dom` | XML Signature |
| `dsig-xslt` | `dsig`, `xslt` | XSLT transforms inside XML signatures. `dsig` does not enable it. |
| `catalog` | None | OASIS XML Catalog resolution (`exemel::Catalog`) |
| `xinclude` | `dom` | Caller-driven XInclude 1.1 expansion |
| `internal-bench` | None | Unsupported helpers for the benchmarks of the crate |

When default features are disabled, enable `derive` explicitly to use the XML mapping macros.
The `xsd` feature does not enable them.
The `catalog` feature parses events without a document store.
If your application also uses `Document`, enable `readwrite-dom` separately.
Production derive compilation does not enable `proc-macro2/span-locations`.
The derive implementation enables that feature only for its tests.

The `dom` feature supplies shared document navigation. Each store enables `dom`, but neither store
enables the other. XPath and c14n need only shared navigation, and XInclude loading works with
either store. XSD and Schematron enable `readonly-dom`, and their schema and instance inputs use
generic navigation. Schematron builds its temporary XML fragments in compact read-only storage.
XSLT and signatures enable `readwrite-dom` for their construction operations.

The `xsd` feature alone can generate Rust types.
The crate that compiles the generated read and write types needs `derive` and `readwrite-dom`.
The docs.rs build documents every feature except `internal-bench`.

The table lists the public modules in `crates/exemel/src/lib.rs`.

| Module | Feature | Contents |
| --- | --- | --- |
| Crate root | Always | `Error`, `ErrorCategory`, `Position`, and `Result`. With `catalog`, also `Catalog`. |
| `model` | Always | Names, `XmlText`, node kinds, XML events, and reader metadata |
| `stream` | Always | Incremental parsing and serialization, and the `adapters` submodule |
| `serialization` | Always | The XML mapping traits, the derive macros, and typed record readers |
| `compile` | Any of `xsd`, `schematron`, `xslt` | `CompilationStep`, `DocumentRequest`, and `CompilationDiagnostic`, which the three compilers share |
| `dom` | `dom` | The `Navigator` trait, node views, and the document stores |
| `xpath` | `xpath` | The XPath 1.0 engine over `Navigator` |
| `xslt` | `xslt` | The XSLT 1.0 processor over `Navigator`, with output as chunks |
| `c14n` | `c14n` | Canonicalization over `Navigator`, with output as chunks |
| `dsig` | `dsig` | XML Signature 1.1 sign and verify over the DOM and c14n |
| `xsd` | `xsd` | The schema-driven code generator (§12.3) and the instance validator |
| `schematron` | `schematron` | ISO Schematron validation over XPath |

With `internal-bench`, the crate also exposes the hidden `uri` module and the hidden `bench_core`,
`bench_reader`, `bench_simd`, and `bench_writer` re-exports. They exist only for the benchmarks,
and they are not supported API.

`exemel::model` contains the names `QName`, `ExpandedName`, and `XmlName`, and also `XmlText`, node
kinds, XML events, and reader metadata. It needs no feature. Positions and errors are at the crate
root. Interners, namespace-scope machinery, and the shared character, escaping, and URI algorithms
are internal.

`exemel::stream` contains incremental parsing and serialization. `ByteReader` accepts encoded
input. `EventWriter` accepts events and produces encoded chunks. The `stream::adapters` module
contains `StringEventReader` for borrowed input, the `EventReader` trait, and `BytesWriter`. With
`std`, it also contains `IoEventReader` for blocking input and `IoEventWriter` for blocking output.
`WriterOptions::with_fragments` lets an event writer accept balanced fragments.

The XML event types are in `model`, and the typed record reader `Records` is in `serialization`.
The low-level reader and writer implementations are crate-private. The internal `simd` module does
byte scanning for the reader and writer with `memchr`, and it has no public scanner API. The
crate-level `#![forbid(unsafe_code)]` covers the module, so all `unsafe` code is inside `memchr`.

`exemel::dom` contains the `Navigator` read trait, which both stores implement. With
`readwrite-dom`, it contains the mutable `Document` store. A `Document` keeps its nodes in a
`Vec<Node>` arena with stable `NodeHandle` handles. It also owns an arena for character values and
an index of element names. With `readonly-dom`, the module contains the compact
`ReadOnlyDocument` store. With `xinclude`, it contains the XInclude types.

The `dom` module also covers navigation axes, mutation, fluent construction, typed accessors, and
namespace and ID queries. Further topics are document structure, comparison and order, deferred
construction, event appending, load configuration, and annotations. The `dsig` module uses
caller-supplied crypto request handling and `base64` for XML Signature values. The `xsd` module uses
`exemel::xpath` for identity constraints and for XSD 1.1 assertions and alternatives. It uses `ibig`
for arbitrary-precision comparisons in numeric value spaces and facets.

The derive macros and their traits appear in `exemel::serialization`. The traits are
`FromXmlElement`, `FromXmlElementBorrowed`, `ToXmlElement`, `FromXmlEvents`,
`FromXmlEventsBorrowed`, and `ToXmlEvents`. Runnable examples and integration tests are grouped by
capability under `crates/exemel/examples/` and `crates/exemel/tests/` (see §17.4).

Public APIs take namespace URIs before local names, including name matching, attribute lookup,
and derive support helpers. `None` means no namespace; it is distinct from `Some("")`.
Streaming entry points that accept both operation options and reader options take operation
options first, then reader options, then memory.

### 16.1 Deliberate API-guideline deviations

The workspace follows the Rust API Guidelines (`C-*`) and the Pragmatic Rust Guidelines (`M-*`).
The deviations in this section are intentional. The section records them so that nobody "fixes"
them by mistake:

- The extension-point traits are unsealed (`C-SEALED`). `EventReader`, `NodeProvider`,
  `FromXmlValue`, and `ExtensionFunctions` are extension points for downstream event sources,
  document models, value types, and XSLT extension functions. `Navigator` is not an extension
  point. Its crate-private `StorageDispatch` supertrait seals it.
- Plain-data structs have public fields (`C-STRUCT-PRIVATE`). Examples are `Position`, `QName`,
  `ExpandedName`, `XmlName`, `Declaration`, and `DoctypeInfo`. This is an intended trade-off for
  plain data. Configuration structs, such as `ReaderOptions` and `WriterOptions`, have private
  fields and `with_*` methods.
  `xslt::ExtensionFunction` also keeps public fields. Applications construct these declarations,
  often in static arrays. The record has no hidden state or invariants.
  The library-produced `GeneratedCode`, `GenerationIssue`, and `TypeInfo` records are
  non-exhaustive. Callers can read their fields, but cannot construct them with struct literals.
- Seven public error types remain enums (`M-ERRORS-CANONICAL-STRUCTS`):
  `dom::NodeAccessError`, `schematron::CompilationError`, `serialization::Error`,
  `serialization::StreamWriteError<E>`, `xsd::AssessmentError`, `xsd::CompilationError`, and
  `xslt::CompilationError`. Their variants expose distinct failures and retain typed causes.
  `StreamWriteError<E>` also separates encoding failures from the caller's destination error.
  Opaque wrappers do not reduce their size without changing storage. Backtraces are not added
  to every classification layer. Wrapped library errors retain their existing diagnostic data.
  `IoEventWriter::into_inner` keeps its allocation-free ownership return. Its
  `into_inner_reportable` companion returns an error that retains the unfinished writer for retry.
- Canonicalization type names retain their prefix (`M-SHORT-NAMES`).
  `CanonicalizationEngine`, `CanonicalizationEngineBuilder`, `CanonicalizationMode`,
  `CanonicalizationChunks`, `CanonicalizerError`, and `CanonicalizerErrorKind` remain clear
  when imported without their module.
  `xslt::StreamingTransformationOptions` controls one transformation run.
  `schematron::SchematronForStreamingOptions` controls schema compilation.
  Their different names reflect different roles, not interchangeable configuration.
- Three `schematron` type names repeat the module name (`M-SHORT-NAMES`). They are
  `SchematronOptions`, `SchematronForStreaming`, and `SchematronForStreamingOptions`. These names
  come from the main type `Schematron`, not from the module. Each module that compiles an artifact
  uses the same pattern, for example `xsd::SchemaOptions`, `xsd::SchemaForStreaming`, and
  `xslt::StylesheetForStreaming`.
- Public enums that can gain variants are `#[non_exhaustive]`. Examples are `ErrorCategory`,
  `CanonicalizationMode`, `OutputEncoding`, and `DtdPolicy`. Downstream matches must keep a
  fallback arm, so the crate can add specification and API cases compatibly.
- The compiled XPath AST keeps `Vec`, not `Box<[T]>` (`M-BOX-DST`). `Expr::Path::steps`,
  `Expr::Filter::predicates`, and `Step::predicates` do not change after compilation, so the
  guideline asks for boxed slices. The compiled XSLT `Stylesheet` follows the guideline. Its
  `templates`, `namespaces`, `keys`, `strip_space`, `preserve_space`, `globals`, and
  `xml_space_scopes` fields become boxed slices with `into_boxed_slice()`. This happens at the one
  point where the compiled form is built.

  The XPath AST cannot be frozen the same way, because the optimizer rewrites it after the parser
  builds it. `collapse_descendant_or_self` removes steps, and `merge_predicates` drains and replaces
  a predicate list. Boxed slices need a separate freeze pass over the finished tree. A recursive
  pass is what this AST avoids. `Expr` has a hand-written `Drop` that moves children to an explicit
  worklist, because the derived recursive drop glue aborts the process on a left-deep chain.

  The parser accepts such chains, for example `a|a|a|…`. A recursive rebuild brings back that
  overflow on valid input. An iterative post-order rebuild over a dozen recursive variants is a
  large amount of delicate code. It saves one word per node on a structure that is compiled once
  and then only read. The saving does not pay for the risk, so the `Vec` fields stay.
- Ownership of configuration values follows `C-CALLER-CONTROL`. An entry point that keeps a
  non-`Copy` configuration value in the value that it returns takes the configuration by value.
  Examples are the writer constructors, `to_chunks_with_options`, and the `dsig::sign*` functions.
  Other examples are `compile_with_options` on `Schema`, `Stylesheet`, and the streaming compilers,
  `transform_with_options`, and `Schematron::validate_with_options`. The caller decides whether to
  clone.

  An entry point that reads the configuration only during the call borrows it.
  `ReaderOptions` and `SchematronOptions` are also borrowed. Mapping `Limits` and projection
  `Options` implement `Copy` and `Hash`; mapping APIs that retain limits take them by value.
  One deviation exists. Some entry points finish during the call
  but drive a writer or signer that owns its configuration. These entry points borrow the
  configuration and clone it internally.

  They are `to_bytes_with_options`, `to_xml_string_with_options`, and `write_file_with_options` on
  the document types. They are also `serialization::ToXmlEvents::to_writer_with_options` and
  `to_chunks_with_options`, and `dsig::sign_reader`. Callers do not see the clone. So if a writer
  borrows its configuration in a future release, these signatures do not change. The
  `WriterOptions` clone allocates only when an indent string is set.
- Compiled XPath expressions, XSD schemas, XSLT stylesheets, and Schematron schemas implement
  cheap `Clone`. Their streaming forms share their compiled plans too. Clones share compiled
  data and synchronized caches; validation limits remain local to each clone. Projection and
  collection clones copy their borrowed path handles without requiring the value type to clone.
  `FunctionRegistry` clones share handlers. Registration uses copy-on-write metadata, so existing
  clones and bound queries keep their registrations. Binding borrows a registry and retains a
  shared handle; callers do not need to wrap it in `Arc`.
- Async future sizes are not tracked (`M-ASYNC-STACK-SIZE`). The crate returns no futures to
  callers. Its caller-driven sessions and the XSLT engine use private async functions as resumable
  routines. These routines let work stop at each message, chunk, or callback request. The crate
  boxes and pins each routine when it starts, so a running routine never moves.

  Whole-document operations, such as `Schematron::validate`, start one routine per call. The
  streaming sessions for Schematron, c14n, dsig, and XSLT start one routine for each `push`,
  `push_many`, or `finish` call. `push_many` spreads that cost over many events. The XSLT engine
  also boxes its recursive async calls, because Rust requires a box for async recursion.

  Tests do not assert future sizes. Such a test is a performance gate, and the project measures
  performance with benchmarks, not gates.
- Sessions are `Send` but do not promise `Sync` (`C-SEND-SYNC`, `M-TYPES-SEND`). Byte and event
  sessions, document transformers, document validators, and their output iterators can move
  between threads. So a task on a multi-threaded async runtime can hold one across an `.await`. A
  session serves one caller at a time. Every operation takes `&mut self`, and a shared reference
  gives no useful access.

  So the crate does not promise `Sync` for sessions, and a session can hold state that is `Send`
  but not `Sync`. The parts of one session share state through `Arc<LockCell<_>>`. `LockCell` is a
  spin lock that is never contended inside a session, so a borrow costs one atomic
  compare-and-swap. Documents, compiled artifacts, and document requests are `Send + Sync`.

  The borrowed memory provider, the XSLT work meter, and the XSLT extension functions must be
  `Sync`. The reason is that a session keeps a shared reference to each of them.
- Serde support is partial (`C-SERDE`). The optional `serde` feature implements
  `serde::Serialize` for the types that callers store and send. They are `Position`, the XSD
  types `ValidationReport`, `ValidationErrors`, `ValidationError`, `ValidationErrorKind`, and
  `ValidationErrorCategory`, and the Schematron types `ValidationReport`, `ValidationMessage`,
  `MessageKind`, `Diagnostic`, and `Property`. The feature works without `std`.

  These types do not implement `Deserialize`. Only validation creates a report, and a report read
  back from JSON has no validation behind it. Each report serializes its `valid` flag and its
  findings. An XSD report does not serialize its assessment value. `ValidationErrors` serializes as
  its list of findings, without the backtrace.

  `dsig::Verification` does not implement `Serialize`. Its node handles identify nodes only in the
  verified document, and its coverage check fails after an edit to that document. A serialized
  copy keeps neither guarantee. Options, events, documents, and compiled artifacts do not
  implement Serde traits.

### 16.2 Deliberate behavior deviations

Some semantic choices can look like defects to a reader of the relevant specification. This
section records them so that nobody "fixes" them by mistake:

- XPath `id()` is strict. It resolves only the attributes that the ID index of the document
  recognizes: `xml:id` and attributes that the DTD declares with the type `ID`. So in a document
  without a DTD, a plain `id="…"` attribute does not match. This is strict XPath 1.0 behavior. The
  test `id_is_strict_about_untyped_id_attributes` in `crates/exemel/tests/xpath/functions.rs` pins
  it, and the implementation is `fn_id` in `crates/exemel/src/xpath/eval/evaluator.rs`.
- XSD regular expressions resolve `\p{Is<Block>}` escapes through a compiled table of Unicode block
  names. `xsd::UnknownBlockPolicy` selects the result for an unknown block name. The default,
  `EmptySet`, matches nothing. `Error` reports a schema error, and `MatchAll` matches every
  character. `SchemaOptions::with_unknown_block_policy` sets the policy.
- XSD 1.1 support is pragmatic. `xs:assert`, `xs:assertion`, and `xs:alternative` tests run on the
  XPath 1.0 engine. They use IEEE-754 double arithmetic, not the typed, arbitrary-precision
  arithmetic of XPath 2.0.

### 16.3 Canonical-trait audit

The public API implements the standard canonical traits where they are meaningful (Rust API
Guidelines `C-COMMON-TRAITS`, `C-CONV-TRAITS`, and `C-ITER-TY`). It omits them where they are
wrong. The root `Cargo.toml` sets the lints `missing_debug_implementations`, `missing_docs`, and
`unreachable_pub` to `warn` in `[workspace.lints.rust]`. So the build reports every public type
without `Debug` or documentation.

| Type family | Implemented traits | Omitted traits |
| --- | --- | --- |
| Handles: `NodeHandle` and the private `Atom` | `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`, `Debug`. Both use a niche in every build. | None |
| Public names: `ExpandedName`, `QName` | `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`, `Debug`, `Display`. `QName` writes `prefix:local`, and `ExpandedName` writes Clark notation `{namespace}local`. | `FromStr` |
| Mapping names: `XmlName`, `serialization::OwnedName` | `Clone`, `PartialEq`, `Eq`, `Hash`, `Debug`, `Display`. `Display` writes the `prefix:local` name without the namespace URI. `XmlName` is also `Copy`, and `OwnedName` is also `PartialOrd` and `Ord`. | None |
| `schematron::ValidationMessage` | `Clone`, `PartialEq`, `Eq`, `Hash`, `Debug`, `Display`. `Display` writes only the rendered message text. | None |
| `Position` | `Clone`, `Copy`, `PartialEq`, `Eq`, `PartialOrd`, `Ord`, `Hash`, `Default`, `Debug`, `Display`. The order follows the byte offset, so it is monotonic. | None |
| `ErrorCategory` | `Clone`, `Copy`, `PartialEq`, `Eq`, `Hash`, `Debug` | `Display`, because callers match on the category and the error carries the message |
| `XmlText<'_>` | `Clone`, `PartialEq`, `Eq`, `Hash`, `Debug`, `Display`, `Deref<Target = str>`, `AsRef<str>`, `Borrow<str>`, and `From` for `&str`, `String`, and `Cow<str>` | `Copy`, because it can own a boxed `str`. `Ord`, because text has no lexical order. |
| Node-view axis iterators: `NodeRef::children`, `descendants`, `ancestors`, `following_siblings`, `preceding_siblings` | An opaque `impl FusedIterator + Debug`. The concrete types are private. | `DoubleEndedIterator` and `ExactSizeIterator`, because the walks follow single links and the length is not known in advance |
| `ReadOnlyDocument` | `TryFrom<&Document>` with `readwrite-dom`, which calls `from_document`. Also `Navigator` and `Debug`. | An infallible `From<&Document>`, and `Default` |
| Configuration structs, such as `ReaderOptions` and `WriterOptions` | `Default` where a meaningful zero exists, and `Debug` | None |
| Event model: `XmlEvent`, `EventKind`, `Attributes`, `Namespaces`, `Attribute`, `NamespaceBinding` | `Clone`, `PartialEq`, `Eq`, `Hash`, `Debug`. All but `XmlEvent` and `EventKind` are also `Copy`. Equality and hashing use resolved names and values in source order. `XmlEvent` also compares and hashes `event_origin`. | `Copy` on `XmlEvent` and `EventKind`, because they can own decoded text. `Ord`, because events have no defined ordering. |
| Mapping `Limits` and projection `Options` | `Clone`, `Copy`, `PartialEq`, `Eq`, `Hash`, `Default`, `Debug`. Limits-consuming APIs take values; getters can borrow them. | None |

Wrapper traits require support from the wrapped type. This includes conversions, equality,
hashing, defaults, and iteration. Mutable iteration is available only when the stored collection
supports it. Tree and hash sets cannot expose mutable keys because key changes can break their
ordering or lookup rules.

`Catalog` provides borrowed and owned iteration, collection from `CatalogEntry` values, and
extension. It exposes no mutable rule references because direct edits could invalidate its lookup
indexes. Extension prepares the rules and rebuilds the indexes. Delegated and fallback catalogs
remain nested rather than being flattened into the enclosing rules.

XSD validation reports represent completed assessments and can contain a validated value. They
omit `Default`, `FromIterator`, `Extend`, `AsMut`, and mutable iteration to preserve that assessment.
Borrowed iteration exposes findings. Owned iteration discards the validated value; `into_result`
recovers that value instead. Schematron reports contain findings without an assessed value and
support mutable iteration, collection, and extension.

The other view iterators, such as `NodeRef::child_elements` and `ElementRef::attributes`, return a
plain `impl Iterator`. Guard tests pin the rows that are not obvious:

- `canonical_traits_are_present` in `crates/exemel/tests/core/error.rs` asserts `Position: Ord`,
  `Position: Hash`, and `XmlText: Borrow<str>`.
- `axis_iterators_are_fused` in `crates/exemel/tests/dom/navigator_ext.rs` asserts that
  `NodeRef::preceding_siblings` and the axis adapters of the test support code are
  `FusedIterator`.
- `event_views_implement_clone_and_equality` in `crates/exemel/tests/reader/xml_event.rs` asserts
  the event-model row.

Core types implement Serde traits only through the `serde` feature (§16.1).
`position_serializes_its_fields` in `crates/exemel/tests/core/error.rs`,
`reports_serialize_their_validity_and_findings` in `crates/exemel/tests/xsd/validation_errors.rs`,
and `report_serializes_its_validity_and_messages` in `crates/exemel/tests/schematron/messages.rs`
pin the serialized shapes.

## 17. Testing and validation methodology

Conformance corpora, differential tests, property tests, and mutation testing make sure that
Exemel is correct. Benchmarks measure its speed and memory use. [CONFORMANCE.md](CONFORMANCE.md)
gives the result of each conformance harness, and [PERF.md](PERF.md) gives the performance
numbers.

Two documentation rules apply to every public item. The first rule is that a public function that
can panic has a `# Panics` section. The `pedantic` Clippy group enables
`clippy::missing_panics_doc`, but the lint does not see through helper calls. So authors document
indirect panics by hand. When many methods share one limit, the type states the limit once in its
own section. For example, the `# Capacity limits` section of `Document` gives its node, name, and
text limits, and construction and mutation return `NodeAccessError::CapacityExceeded` at them.

The second rule is that doc examples return errors with `?`. A hidden
`# fn main() -> Result<(), Box<dyn std::error::Error>>` wrapper with a `# Ok(())` tail makes this
possible. An example converts an `Option` with `.ok_or("…")?`. So an example reads as the code
that a caller writes.

Test code follows the lint-override rule of production code (`M-LINT-OVERRIDE-EXPECT`). Each test,
benchmark, and example file, and each `#[cfg(test)]` module, lists its lint overrides in
`#![expect(..., reason = "...")]`. An expectation that no longer fires fails the build, so each
list names only the lints that its code triggers. Two cases use `#![allow(..., reason = "...")]`
instead, and the reason names the case. The first case is a support module that several targets
compile, when only some of those targets trigger the lint. The second case is a lint that fires
only with some Cargo features. Clippy with `-D warnings` passes on all targets with all features,
with the default features, and with no default features.
The [release instructions](../../../README.md#prepare-a-release) also build the library with each feature in isolation.
The [testing instructions](../../../README.md#testing) run the concurrency models with `cfg(loom)` and `xpath`.

### 17.1 Conformance corpora

The `exemel_test_corpus` crate stores most third-party corpora as compressed archives in Git LFS.
A harness calls `exemel_test_corpus::ensure`, which unpacks the archive when a test first needs it.
The Canonical XML examples are plain files. The OASIS suite is not in the repository, and
`crates/exemel_test_corpus/corpus/oasis/fetch.sh` downloads it. If a corpus is not present, the
harness skips. If `EXEMEL_REQUIRE_CORPUS` has a value other than `0`, a missing corpus fails the
run.

| Harness | Corpus | Location |
| --- | --- | --- |
| Module `reader::test_conformance` in `crates/exemel/src/reader/mod.rs` | W3C XML Conformance Test Suite, release `xmlts20130923` | `crates/exemel_test_corpus/corpus/xmlconf/` |
| `crates/exemel/tests/xsd/conformance.rs` | W3C XML Schema Test Suite | `crates/exemel_test_corpus/corpus/xsdtests/` |
| `crates/exemel/tests/xpath/conformance.rs` | Curated XPath 1.0 cases | The test file |
| `crates/exemel/tests/xpath/conformance_libxml2.rs` | libxml2 XPath tests | `crates/exemel_test_corpus/corpus/libxml2/` |
| `crates/exemel/tests/xslt/conformance.rs` | Curated XSLT 1.0 cases | The test file |
| `crates/exemel/tests/xslt/conformance_oasis.rs` | OASIS XSLT/XPath Conformance Test Suite | `crates/exemel_test_corpus/corpus/oasis/`, downloaded |
| `crates/exemel/tests/c14n/conformance.rs` | Canonical XML 1.0 examples from §3 of the Recommendation | `crates/exemel_test_corpus/corpus/c14n/` |
| `crates/exemel/tests/c14n/conformance_libxml2.rs` | libxml2 Canonical XML tests | `crates/exemel_test_corpus/corpus/libxml2/` |
| `crates/exemel/tests/dsig/conformance_merlin.rs` | merlin-xmldsig-twenty-three XML Signature vectors | `crates/exemel_test_corpus/corpus/merlin/` |
| `crates/exemel/tests/schematron/conformance_schxslt.rs` | SchXslt ISO Schematron test suite | `crates/exemel_test_corpus/corpus/schxslt/` |

Each harness lists the cases that do not pass in an expected-failures file. The test fails when a
case fails that the file does not list. Six harnesses also fail when a listed case passes, so their
lists stay exact. They are the XML reader harness, the curated XPath, XSLT, and Canonical XML
harnesses, the OASIS harness, and the SchXslt harness. The other harnesses do not fail when a
listed case passes.

Most harnesses have an environment variable that regenerates the list, and the module
documentation of each harness names it. The OASIS harness has no such variable. A change to its
list needs a review of the fixtures and the specification.

The XML runner uses the reader itself to parse the catalogs of the suite, and then it reads every
case. The catalogs include the Namespaces in XML cases and the XML 1.1 cases. A `not-wf` case must
fail. A `valid` or `invalid` case must parse, because this run tests only well-formedness.

The runner skips `error` cases. It also skips cases whose `EDITION` attribute does not list the
fifth edition of XML 1.0. The reader must never panic on any case.

The same module has three more suite tests. `w3c_xml_canonical_output` compares the output of each
well-formed case with its `OUTPUT` file. `w3c_xml_validation` runs the validating mode of the
reader. `w3c_xml_notwf_reasons` makes sure that each `not-wf` case fails for its recorded reason.
The suite archive is an exact copy of the W3C files. Its README in
`crates/exemel_test_corpus/corpus/xmlconf/` gives the SHA-256 hash of the source and the W3C Test
Suite License, which forbids edits to the files.

The curated XPath 1.0 cases follow the semantics of the XPath 1.0 Recommendation. They cover axes,
node tests, predicates, operators, and the function library, including `id()`, `lang()`, and the
string, number, and boolean conversions. They run against one fixture document. The curated XSLT
1.0 cases cover `value-of`, `for-each`, `if`, `choose`, template matching with modes and priority,
and `call-template` with parameters. They also cover variables, attribute value templates, `sort`,
keys, `format-number`, `copy`, `copy-of`, `attribute`, `element`, and the text output method.

The Canonical XML harness compares the output with the expected files byte for byte. Reader
integration tests in `crates/exemel/tests/reader/` cover UTF-8, UTF-16 in both byte orders, and
byte order marks. They also cover single-byte encodings, such as windows-1252 and ISO-8859-1, and
XML 1.1 line ends, such as U+0085 and U+2028.

### 17.2 General document corpus

The directory `crates/exemel_test_corpus/corpus/general/` holds seven sample documents that were
written for Exemel. Each document has a different shape, so each exercises different code paths.
The documents are a configuration file, an SVG drawing, an Atom feed, and a SOAP envelope. The
other three are a mixed-content document, wide geo-track data with many attributes, and a deeply
nested tree.

The test `corpus_round_trips_and_stores_agree` in `crates/exemel/tests/dom/differential_stores.rs`
reads them through `exemel_test_corpus::general_documents()`. For each document, it makes sure
that:

- A serialize, parse, and serialize sequence gives the same text twice.
- The mutable DOM and the read-only store give the same nodes, node kinds, and string values. The
  two stores also agree on whether each string value is borrowed.
- The streaming reader and the DOM count the same number of elements.

### 17.3 Methods

Unit tests are in the source modules. Integration tests are grouped by capability in
`crates/exemel/tests/`. Round-trip tests parse, serialize, and parse again, and they make sure
that the results are equal. Other round-trip tests make sure that canonical output does not change
when it is canonicalized again.

Differential tests compare Exemel with independent engines, and they compare the two stores:

- The reader is compared with `quick-xml` and with the system libxml2.
- The DOM and the writer are compared with `roxmltree`.
- XSD validation is compared with the XSD engine of libxml2.
- The two stores are compared over the whole `Navigator` surface. XPath and Canonical XML are also
  compared over both stores.
- XML Signature output is compared with independently produced canonical bytes and crypto vectors.

The libxml2 tests load the library at run time and skip when it is not installed. If
`EXEMEL_REQUIRE_LIBXML2` is set, a missing library fails the run instead.

Property tests use Bolero to generate inputs and assert invariants. They are in
`crates/exemel/tests/{core,dom,xpath,xslt,c14n,dsig,xsd,schematron}/property.rs`, in the
differential tests, and in source modules such as `reader/mod.rs` and `uri.rs`. Examples of
invariants are round-trip stability and the structural invariants of a document after random edits.
Other examples are ordered and deduplicated XPath node sets, and equal Schematron reports from the
streaming and DOM validators. Many targets also assert that arbitrary input never causes a panic.
The tests in `crates/exemel/tests/dom/document_order.rs` make sure that document order is a strict
total order, also across detached trees and after mutation.

The same Bolero targets can run as coverage-guided fuzzers with `cargo bolero` on a nightly
toolchain. [SECURITY.md](SECURITY.md) gives the command. The reader targets assert that arbitrary
input never causes a panic and that parsing terminates. They also assert that the depth limit holds
and that the entity-expansion budget bounds pathological references. Unit tests in the internal
`simd` module compare each scanner with its scalar fallback.

Two test files count allocations with a counting global allocator.
`crates/exemel/tests/derive/allocations.rs` asserts allocation ceilings for the generated readers.
`crates/exemel/tests/xsd/allocations.rs` makes sure that streaming XSD validation frees large text
buffers between sibling elements.

The benchmarks are in `crates/exemel/benches/`, and the README in that directory lists the
targets. The Metabench targets measure reading, writing, the document trees, XPath, XSLT, Canonical
XML, signatures, validation, and value mapping. Some targets compare Exemel with other XML crates,
such as `quick-xml` and `roxmltree`. The other targets are separate diagnostic programs. The
`*_memory` targets among them emit JSON lines with allocation counts and retained or peak bytes.

Mutation testing uses cargo-gamma. It mutates the source and runs the tests of one feature tier. A
tier is a set of Cargo feature flags:

- `std`: `--features xsd,schematron,dsig`
- `alloc`: `--no-default-features --features c14n,xsd,schematron,xslt,dsig`
- `std-dsig-xslt`: `--features xsd,schematron,dsig-xslt`
- `alloc-dsig-xslt`: `--no-default-features --features c14n,xsd,schematron,dsig-xslt`
- `catalog-xinclude`: `--features catalog,xinclude,readwrite-dom,readonly-dom`

To mutate one tier, run `cargo gamma run -p exemel` with the flags of that tier.

Three distinct mechanisms control what cargo-gamma mutates and executes:

- **Package selection (`gamma.toml`):** `packages = ["exemel", "exemel_derive", "exemel_derive_impl"]`
  keeps `exemel_test_corpus` available as a test dependency without mutating it.
- **Test exclusions (`gamma.toml`):** `exclude-tests = ["*_conformance", "*_stress"]` skips full
  conformance and large stress targets during mutation runs while keeping curated standards,
  compact charging, and security tests eligible. `profile = "gamma"` optimizes the test binaries
  to keep large suites within the baseline time limit while keeping debug assertions and overflow
  checks enabled.
- **Comment markers (`// #[gamma::skip(...)]`):** source files across the three mutated packages
  carry inline `// #[gamma::skip(...)]` directives that suppress specific mutators (tagged for
  reasons such as equivalent mutants, timeouts, or resource budgets). Cargo-gamma recognizes these
  comment directives and marks matching mutants `[suppressed: comment]` so they are skipped, while
  any unsuppressed equivalent mutant still appears as a survivor. Because one marker line can name
  multiple mutators or cover an enclosing scope (and stale markers match nothing), a count of
  marker lines does not equal the number of suppressed mutants; inspect the active and suppressed
  populations with `cargo gamma list mutants`.

Tests check results and resource limits without measuring elapsed time. Use benchmarks to measure
performance.

### 17.4 Example suite

Only the `exemel` crate has examples. They are in `crates/exemel/examples/`, grouped by module, and
`crates/exemel/Cargo.toml` declares 40 example targets. Each target lists its `required-features`.
So a build without default features skips the examples that need `std` or an optional feature.
Run an example with `cargo run -p exemel --example <name>` and the features that it needs.

The examples follow these rules:

- One example covers one major capability of a module, not one method. Each example is small and
  self-contained.
- Each example prints or asserts an observable result. A complex example ends with an `assert!` on
  its output, so that nobody has to inspect the output visually.
- Examples model the recommended API use and error handling with `?` and `Result`, so a reader can
  copy them.
- Examples are also a smoke test, so each example must build and run without error.

| Directory | Examples | Content |
| --- | --- | --- |
| `core/` | `core_names`, `core_event_names` | Name comparison independent of storage and prefix, and names copied from borrowed events |
| `reader/` | `reader_events`, `reader_namespaces`, `reader_raw_namespaces`, `reader_raw_tokenize`, `reader_byte_chunks`, `reader_hardened`, `reader_xml11` | Event loops, namespace resolution, field reads without a DOM, split byte chunks, the hardened reader, and XML 1.1 character references |
| `writer/` | `writer_write`, `writer_attributes`, `writer_pretty`, `writer_encoded` | Output to standard output, attributes and numeric text, indentation, and UTF-16 output |
| `dom/` | `dom_build`, `dom_functional`, `dom_fluent_query`, `dom_lookup_and_mutate`, `dom_byte_chunks`, `dom_read_only`, `dom_xinclude_and_recover`, `dom_catalog` | Tree construction, fluent queries, ID lookup and mutation, byte-chunk parsing, the read-only store, XInclude and recovery, and XML catalogs |
| `xpath/` | `xpath_query`, `xpath_functions`, `xpath_variables` | Queries, the function library, and variable and namespace bindings |
| `xslt/` | `xslt_transform`, `xslt_for_each`, `xslt_keys_and_sort` | Transforms with messages, `position()` in `xsl:for-each`, and `xsl:key` with `xsl:sort` |
| `c14n/` | `c14n_canon`, `c14n_modes` | Canonicalization of a document, and each algorithm with and without comments |
| `dsig/` | `dsig_request_driver` | Caller-driven signing and verification |
| `serialization/` | `serialization_derive`, `serialization_namespaced`, `serialization_borrowed` | Derive round trips, namespaced fields, and borrowed field text |
| `xsd/` | `xsd_generate`, `xsd_generate_file`, `xsd_validate`, `xsd_infer` | Code generation, validation, and schema inference |
| `schematron/` | `schematron_validate` | Failed assertions and reports |
| `misc/` | `pipeline`, `transform_and_read` | End-to-end flows: parse, query, and canonicalize, and transform and parse the result |

# Part II: Performance design

This part describes the performance techniques in the code and gives the reason for each one where the reason is known.
Measured instruction counts, allocation counts, and comparisons with other Rust XML crates are in `PERF.md`.

## 18. Streaming reader and DOM optimizations

This section covers `StringEventReader`, the streaming readers, the interner, the writer, and the DOM builders.
The single-pass start-tag parser is described in §5, and the DOM storage layout is described in §7.
Each paragraph below names one technique and its reason.

The reader finds delimiters with word-at-a-time scans in `src/reader/scan.rs`.
`find_byte`, `find_byte2`, and `find_byte3` test the first 4 eight-byte words inline with SWAR (SIMD within a register) arithmetic.
After those words, they call `memchr`, `memchr2`, or `memchr3`.
The inline words avoid the indirect vector dispatch of `memchr` on short distances.

`find` locates multi-byte delimiters such as `-->`, `]]>`, and `?>`.
These delimiters are short and their first byte is rare in markup.
So `find` probes up to 8 candidate first bytes itself and does not build a substring searcher.
Text that is dense in the first byte goes to `memmem`, which keeps the worst case linear.

`quoted_value` finds the closing quote of an attribute value.
The same scan reports whether the value holds a byte that normalization rewrites: `&`, `<`, tab, line feed, carriage return, or a non-ASCII byte.
The reader thus decides whether to decode a value without a second scan.

Name scans use 256-entry lookup tables, so any byte indexes the table with no ASCII branch and no bounds test.
`NCNAME_CHAR_ASCII` in `scan.rs` marks the ASCII bytes that can continue an NCName, and a colon stops the run.
So one table scan finds the end of a prefix and the end of a local name.
`src/chars.rs` holds `NAME_CHAR_ASCII` and the literal legality tables `LEGAL_LITERAL_ASCII_10` and `LEGAL_LITERAL_ASCII_11`.
A byte at or above `0x80` maps to `false` and takes the Unicode path.

`EndTagKey` in `src/reader/end_tag_key.rs` packs the raw name of an open element of up to 8 bytes into one word.
The reader matches the end tag with one masked compare and no allocation.
A longer name is matched through the interner.

`scan_text_run` in `src/reader/parser/entity.rs` searches for `<`, `&`, and carriage return with one `memchr3` scan.
So one scan finds the end of a text run and the bytes that need decoding.
The parser records each predefined reference and carriage return that the scan finds as a `TextTrigger` (`src/reader/parser/text_run.rs`).
The decoder replays these triggers and does not search the run again.
The run size bounds the number of recorded triggers.

Three more rules keep scanning linear and short:

- `is_general_ref_start` looks for `<` only up to the `;` that ends the reference, so text scanning stays linear in the input size.
- On complete input with no `]` byte, the parser sets `no_right_bracket` and skips the search for `]]>` in character data.
- `chars_checked_to` records how far character validation reached, so a rollback never validates the same bytes again.

The interner keeps a cache of short names in front of its hash table (`src/interner/interner.rs`).
`pack_short` packs a name of 1 to 8 bytes into a `u64` key, so one `(key, len)` comparison identifies a cached name with no `memcmp`.
The cache has 256 sets of 2 ways, which is 8 KiB.
With one way, two names of one element that map to the same set evict each other on every element.
The 256 sets keep a vocabulary of a few hundred short names in the cache.
The key stays at 8 bytes, because a 16-byte key makes schema compilation slower.

The interner builds the cache only after 8 repeated short names (`CACHE_ENABLE_REPEATS`).
Building and freeing the cache costs about as much as a few dozen table lookups.
A short-lived table that converts a few events therefore does not pay for it.

Indexes that are keyed by names from the input resist hash flooding (HashDoS).
`build.rs` sets the `exemel_seeded_hash` cfg only when the `std` feature is on and the target OS has an entropy source.
With that cfg, the indexes use `hashbrown` with `ahash::RandomState`, which takes its seed from OS entropy.
Without it, they use `BTreeMap` and `BTreeSet`, whose cost does not depend on hash collisions.
The reader (`src/reader/secure_collections.rs`), the interner, the writer binding stack, canonicalization, XSD, and Schematron follow this rule.

Small tables use a linear scan and build an index only past a limit.
`LINEAR_SCAN_LIMIT` is 16 in `src/reader/table_indexes.rs` and covers DTD tables, attribute duplicate detection, and the namespace stack.
Below the limit, the scan is faster and allocates nothing, which matters on `no_std` targets.
The writer binding stack (`src/writer/emit/binding_stack.rs`) uses a limit of 2, because its index is cheaper from three open bindings up.

The parser takes a snapshot before an event so that it can roll back after `NeedMore`.
On complete input with no resource requests, `NeedMore` cannot occur, so the parser skips the snapshot.
This avoids a clone of the entity, DTD, and namespace state on every event.
On streamed input, `can_lend_next` skips the snapshot when `next_event_is_buffered` proves that the whole next event is in the buffer.
The parser keeps the stacks of an unused snapshot for the next one, so the copy reuses their allocations.

A start tag with no attributes and no DTD attribute declarations bypasses the attribute state.
The single-pass start-tag parser of §5 reads unprefixed and prefixed names.
It binds namespace declarations in the same pass, so a tag that declares a namespace does not go to the general parser.

`parse_simple_qualified_attributes` in `src/reader/parser/element.rs` reads prefixed tags and is `#[inline(never)]`.
The router `parse_qualified_after_decline` is `#[inline(always)]`, because an out-of-line router costs more.
When the unprefixed path declines, the router tests whether the declining attribute has a prefix or is `xmlns`.
The qualified path reads at most 8 attributes (`QUALIFIED_ATTRIBUTE_LIMIT`).

When the qualified path declines, it records the element name in the memory that the unprefixed path uses (`src/reader/attribute_shape.rs`).
The next 31 tags of that name (`DECLINED_SKIPS`) go straight to the general parser, and every 32nd tag tries the path again.
For an unprefixed element, the attribute-name cache already reads that memory before the router runs.
A second read cancels the retry, so only a prefixed element name sets `check_declined`.

The test `a_qualified_decline_sends_the_next_tags_of_that_name_to_the_general_parser` covers a decline in the scan, a decline in the binding stage, an unprefixed element, and the retry.
The test `qualified_start_tags_match_the_general_parser` compares the path with the general parser on about 74,000 cases.
Its tags combine 7 element names, 32 attribute pieces alone and in ordered pairs, 2 tag endings, 3 namespace contexts, and both XML versions.
It also covers the attribute, name-length, and depth limits, and input with namespace processing off.
Its oracle is a reader with `with_entity_references_as_events(true)`, which skips every single-pass path.

The reader does not scan each streamed start tag only once.
On streamed input, it first proves that the whole next construct is in the buffer and then parses the same bytes.
A single scan needs a function that returns a borrowed event on one branch and refills the buffer on the other.
The borrow checker rejects that function.
Storing the event as byte offsets and building it again costs more than the second scan.

The reader does not reuse the attribute and namespace vectors of streamed start tags through the lent event.
That design needs a `Drop` implementation on the lent event, and every event then pays for the drop.
A `Drop` implementation inside `XmlEvent` also makes every event keep its reader borrowed to the end of its scope.
That changes the public API, so the reader allocates the vectors for each start tag that needs them.

The public entry points `Document::parse` and `ReadOnlyDocument::parse` accept any `EventReader` and use the shared document-loading loop.
For each event, the loop validates the structure, interns each name again, and resolves its namespace again.
It does this because an outside event source can supply names that do not match their bindings.
Derived parsing with reader options other than the defaults also takes this path (`src/serialization/xml_element.rs`).

The public `parse_str` constructors and the crate's own callers use the native parsing path.
It tries three paths in order:

1. A simple raw path for input with no `&`, carriage return, or `:`.
2. A namespaced raw path for input with no `&` or carriage return that holds a `:`.
3. A path that drives the raw events of `StringEventReader` into the builder and adopts the reader's interner.

A raw path can decline, and the parse then falls back to the next path.
On this internal path, the builders keep the parser's `QName` and `ExpandedName` atoms and do not resolve or intern names again.
The catalog, DSig, XSD, `derive_support`, and derived parsing with default reader options use it.

The generic `parse(EventReader)` entry point does not take the native path, for three reasons:

- Only a hook on the public `EventReader` trait can carry the fact that events come from the crate's own reader. Even a hidden method with a default body adds to the public trait.
- A wrapper reader can lend raw parts and still reorder, drop, or invent events, so raw parts alone do not prove the source.
- A downcast through `Any` needs a `'static` reader, and the reader borrows its input.

`ReadOnlyDocument::from_document` clones the interner of the source document, so the atoms of the source stay valid in the copy.
Mutable character data lives in the document text arena (§7.2).
The read-only store has its own compact layout (§7.4).

A parsed document records whether the parser validated its names and content (`parsed_validated`).
Every edit clears the flag through `note_edit`.
`to_bytes_with_options` uses `PrevalidatedPushWriter` while the flag holds and the document has no structural edit.
That writer omits the validation that the parser already did.
Any other document uses the fully validating `PushWriter`.

The writer validates and escapes ASCII text with the 256-entry byte-class tables `TEXT_BYTES` and `ATTRIBUTE_BYTES` and with word scans (`src/writer/checked_text.rs`).
Bytes that the tables prove valid skip Unicode decoding.
XML 1.1 text takes the general path.

The prevalidated writer starts with a 4 KiB output buffer and grows it by a factor of 8/5 (`src/writer/emit/emitter.rs`).
The internal parse knows the input length and uses it as the initial capacity.
The public parse does not know that length, so `serialization_size_hint` in `src/dom/document.rs` estimates the output size.
A low estimate only makes the buffer grow, so the output stays correct.

The size hint follows these rules:

- It returns zero for a tree with fewer than 4,096 nodes and less than 64 KiB of text. There the hint costs more than it saves.
- It counts the text bytes exactly. It counts the markup exactly in a tree of at most 1,024 nodes and otherwise samples 16 evenly spread blocks of 64 nodes.
- It adds 1/32 of the estimate for escapes, plus 64 bytes.
- A tree with a structural edit gets no hint, because its arena holds detached nodes.

The hint samples a large tree because an exact pass costs more than the presized buffer saves.
Most of the cost of an exact pass is in name lookups.

XInclude loading keeps its bookkeeping small (§8.13).
`EventTape` in `src/dom/xinclude/event_tape.rs` maps the atoms of a nested tape to the atoms of the main tape with `AtomImports::remap`.
`append` moves a whole tape in one operation when the target tape is empty.
The load builder keeps the namespace bindings and `xml:base` of the open elements in one shared text buffer, outermost first.
An end tag truncates that buffer.

The builder records each open element name and scope, because an include further on needs them to start its validation and to resolve its location.
The structure validation of the expansion starts at the first inclusion.
Events before it go to the tree as the parser validated them.

Most single-event `push` calls into a streaming session allocate no future.
Schematron and XSLT sessions return an iterator that holds the event (`Work::Queued`) and runs it when the caller reads it.
The XSLT session boxes a future for its first push, which renders the opening output, and for each event that renders output.
Canonicalization runs a single event without a future.
It boxes only a start tag with more than 8 attributes or namespaces, and output that overflows a chunk.

The signature session in `src/dsig/streaming/session.rs` uses three techniques:

- It moves the session interner through an `Option` with `take`, so it does not build an empty interner for each event.
- Each reference buffers up to 4 KiB of canonical output (`COALESCE`) and sends it as one digest update. So most events do not suspend.
- When a conservative test (`settles`) proves that the event starts no digest and fills no update, `push` polls the work on the stack. Otherwise it falls back to `push_many_public`, which boxes.

Each `push_many` and `finish` call, each byte session, and each signature event that starts or ends a reference boxes one future.
These calls are rare or carry many events, so the allocation is a small part of their cost.

## 19. XPath optimizations

The XPath engine evaluates over any `Navigator`, and these techniques apply to `exemel::dom` trees.
The engine interprets a compiled expression tree, and §23 gives the reason.
The main costs are tree traversal and name tests, so most techniques reduce those costs.

A `Document` keeps a `doc_order_intact` flag (`src/dom/document.rs`).
While the flag holds, document order is arena index order, so the comparison of two nodes is an integer compare.
Removal of a node or attribute keeps the flag, because the remaining nodes keep their relative order.
Mid-tree insertion, attribute addition, and namespace-node materialization clear the flag.
After that, with `std`, the comparison uses cached order ranks that `rank_and_compare` rebuilds out of line.
Without `std`, it walks up to the common ancestor.

`walk_steps` in `src/xpath/eval/evaluator.rs` skips the sort and duplicate removal when one context node walks a forward axis.
Such an axis yields nodes in document order with no duplicates.
An axis that emits inherited attributes is the exception, because those attributes precede the origin's own attributes in document order.
`walk_steps` swaps its `current` and `next` buffers between steps.
The first step reads from a stack array, and a lone context moves to the stack, so a single start node needs no heap allocation.

Each step resolves its name test to interned atoms once (`LocalTest` and `NsTest` in `evaluator.rs`).
`LocalTest` is `Wildcard`, `Exact`, or `Never`, and `NsTest` is `Any`, `NoNs`, `Uri`, or `Never`.
The test for each node is then a `u32` compare, not a name resolution and a byte compare.
`expanded_name_of_kind` in `src/dom/node_ref.rs` reads the kind and the name with one arena access.

Each compiled name step keeps its last resolution in a `ResolvedTestSlot` (`src/xpath/eval/resolved_tests.rs`).
A `Context` takes an identity at its second evaluation, and clones share it until their namespace bindings change.
An identity is never issued twice, so a slot never answers for other bindings.
A resolution that found every name stays valid as the interner grows.
A resolution that missed a name is valid only while the interner length is the same.

There is one slot for each compiled step, so a context that cycles through many steps does not evict its own entries.
A slot that another thread holds is skipped, not awaited.
A step that two contexts use in turn replaces its slot each time.

`try_descendant_name_index` answers `descendant::name` and `//name` from the element-name index (§7.3).
It reads the matches inside the contiguous position range of the context subtree.
So the cost follows the number of matches, not the size of the subtree.

The AST optimizer in `src/xpath/optimize.rs` rewrites expressions at compile time:

- `collapse_descendant_or_self` rewrites `descendant-or-self::node()/child::TEST` to `descendant::TEST`. Only a positional predicate blocks the rewrite, because `//foo[1]` and `descendant::foo[1]` differ. So `//foo[@a]` becomes `descendant::foo[@a]`, and `//foo[1]` stays.
- The collapse also lets the common `//name` form use the element-name index. The .NET `QueryBuilder` makes the same rewrite.
- `merge_predicates` merges adjacent predicates into one `and` filter, so `a[@x][@y]` becomes `a[@x and @y]`. It merges only predicates that are proven boolean and free of `position()` and `last()`.
- A numeric predicate, a positional one, or an uncertain one such as a variable or an unknown function ends a merge run. So the merge never changes the meaning.
- `fold_arith` folds arithmetic on constants, and the optimizer removes filter wrappers that do nothing.

Each predicate keeps its surviving nodes in its input vector behind a write cursor and does not build a fresh vector.
A chain of predicates therefore allocates once.
Positions come from the read index, which the writes never overtake.

`for_each_descendant` in `src/dom/node_ref_ops.rs` has no recursion and no per-leaf call.
The default storage walks the `first_child`, `next`, and `parent` links in a loop.
A `Document` with a `child_order` visits a range of that order, and the read-only store uses its packed descendant index.

## 20. XSLT optimizations

Stylesheet compilation does the static work once, and each transform reuses it.
Per-transform caches hold the work that depends on the source tree or on the host functions.
The paragraphs below describe both kinds.

`PreparedStylesheet` in `src/xslt/prepared_stylesheet.rs` holds the work that compilation does once for each stylesheet.
It parses each XPath expression and each attribute value template once.
It also prepares sort specifications, number formats, namespace plans, and the shared template index.
Compilation classifies each `xsl:*` element into a typed `Instr` and stores it in `instr_cache`.
§10.3 describes the typed instruction cache.

`instr_cache` and `literal_cache` are `StylesheetCache` tables with one write-once cell for each stylesheet node.
They are indexed by the stylesheet node position, so a lookup is not a tree-map search.
`literal_cache` holds the `LiteralElementInfo` of each literal result element, computed on first use.
The stylesheet owns both tables, so every transform of that stylesheet reuses their entries.

Each `Instr` operand is an `Operand` with the expression source, an optional `DirectSelect`, and an optional slot (`src/xslt/transform/instr.rs`).
`DirectSelect` covers `.`, `@name`, and `name` without a prefix, and selects the nodes without XPath.
The slot indexes `bound_slots`, a per-transform table of bound expressions.
`compiled_slot` binds the prepared expression on first use.
So an instruction in a loop over source nodes evaluates its expression with no lookup by text.

An expression without a slot goes through `xpath_cache`, a map from expression text to `Arc<BoundXPath>`.
The map binds each expression at most once for each transform.
Binding happens for each transform, because the host function registry differs between transforms.
`avt_cache` does the same for attribute value templates that compilation did not prepare.
An attribute value with no `{` or `}` is emitted as literal text and is not parsed.

The transform builds one base `Context` with the stylesheet namespaces and global variables (`base_ctx`).
Evaluations without local variables reuse it and pass the context position and size through `BoundXPath::evaluate_at`.
`owner_ctx` keeps one prepared context for each owner element.
A shared `RefCell<Context>` is not used, because XSLT functions re-enter XPath evaluation and then borrow the cell twice.

`NodeIndex` in `src/xslt/transform/node_index.rs` maps each source node to the templates whose patterns select it, in ascending template order.
`find_template` then examines only those candidates, not every template.
The index is a dense table indexed by arena ordinal, because most nodes match no template.
A miss in a dense table is one bounds test and one load.
The index grows on demand, because `document()` can add nodes to the arena after the first build.

Each slot of `NodeIndex` is one `u32` that refers to a candidate list.
A `Vec` for each slot costs 24 bytes, against 4 bytes for the `u32`.
That memory cost exceeds the benefit of fewer instructions, so the lists sit behind this second indirection.

A template whose pattern is a bare element name keeps the expanded name as `PatternAlt::ElementName`.
Candidate construction reads the element-name index of the source tree and filters the namespace directly (`eval_matcher_budgeted` in `src/xslt/stylesheet.rs`).
The general XPath matcher handles predicates, paths, unions, `id()`, and `key()`.
A stylesheet with 8 or more templates also groups simple name patterns and literal attribute patterns into shared matcher groups (`SharedTemplateIndex`).

`BodyPrograms` in `src/xslt/transform/body_programs.rs` lists the content of each stylesheet body once, at compile time.
Each entry gives the child position and its kind: instruction, literal element, extension element, text, or ignored node.
A text entry records whether the text is emitted, which depends on white space and `xml:space`.
Instantiation walks this list and not the stylesheet tree.
`is_text_body` uses the list to find a body that holds only text, `xsl:text`, and `xsl:value-of`.
Such a body produces its string without a capture writer, a variable scope, or the instruction machine.

Compilation does not copy or parse the stylesheet again.
`StylesheetDocument` in `src/xslt/stylesheet_document.rs` is a cursor and atom translation table over the retained module navigators.
It keeps the module ancestry for namespace, version, extension, and `xml:space` scope.
The main module navigator stays in the stylesheet as `self_document` and answers `document('')`.

`xsl:copy-of` copies nodes through an explicit stack of copy frames (`CopyFrame` in `src/xslt/transform.rs`).
A text node of at most 512 bytes goes straight to the result writer.
`rtf_nodes_of_bare_variable` copies a result-tree fragment that a bare variable names as nodes, not through its string value.

Each `xsl:sort` resolves its static configuration once per sort (`src/xslt/transform/sort_spec_config.rs`).
The configuration holds the `select` expression and the `data-type`, `order`, and `case-order` settings.
The loop over sorted nodes then does not read the sort attributes from the stylesheet again.

An `xsl:key` index is built only when a `key()` call needs it, and the transform caches it for each document.
A declared key that no call uses costs nothing.
The bound `key()` handler cannot return an error, so a build failure goes to `key_error`.
The transform reports that error after the body runs.

`xsl:number` counts with streams, not with a walk to each target.
A walk to the k-th node costs O(k), so numbering every node that way is quadratic.
The default counting classes form an equivalence relation: same node kind, and for elements the same expanded name.
One pass with a running counter for each class therefore answers every target.
The pass runs for each parent for `level="single"` and `level="multiple"`, and once in document order for `level="any"`.

`helpers::NumberClass` is the quotient of that relation, and `same_number_class` is defined through it, so the two cannot disagree.
`NumberCache` in `src/xslt/transform/number_cache.rs` also caches `count` and `from` patterns that are unprefixed element names.
Other patterns can test attribute values, text, or `key()`, which the revision counter does not track.
Those patterns keep the evaluator path.

`NumberCache` records the `Document::revision` (§22) that its entries describe.
A different revision empties the cache.
The `level="any"` stream costs one map entry for each node in the primary tree.
Only stylesheets that use `level="any"` pay that cost, once for each arena revision.

The transform keeps two more small caches.
`number_picture_cache` keeps a `format-number` picture after its second use.
`xml_space_cache` keeps the `xml:space` answer for each workspace node, indexed by node ordinal.

## 21. XSD optimizations

Schema compilation prepares the work that every validation repeats.
The checker keeps small memo tables for the work that depends on the instance.
The techniques below cover attributes, type references, content models, values, and identity constraints.

A complex type without an attribute wildcard and with at most 128 attribute declarations takes a one-pass path.
`check_declared_attributes` in `src/xsd/validate/check/element_content.rs` scans each instance attribute once and marks its declaration in a `u128` bitmap.
It then handles the absent declarations that are required or have a default.
The general path searches all instance attributes once for each declaration and then scans them again for undeclared names.
A type with exactly one declaration has its own path, and a type with a wildcard keeps the general path.

Schema compilation links each named type reference to its resolved type (`ReferenceLinks` in `src/xsd/validate/check/reference_links.rs`).
A reference without a link that names a type in the XSD namespace is memoized for each checker by the address of the reference.
The memo keeps the QName and reuses an entry only when the QName matches.
Other references are not memoized, because caching every nested union member costs more to insert than reuse saves.
`builtin_atomic` shares one `Arc<SimpleType>` for each built-in type, so a resolution does not build a fresh value for each node.

The memo tables of a checker use `AddressMap` in `address_map.rs`.
It keeps up to 8 entries in a linear list and builds a hash table only past that size.
A checker exists for one document, and most documents put few entries in each memo.
An empty map does not allocate.
The keys are addresses of schema components or built-in type tags, never instance content, so the unkeyed hash is safe from collision flooding.

`xsi_controls` in `xsi_type.rs` reads `xsi:nil` and `xsi:type` in one pass over the attribute axis.
Atomic validation returns at once when no facet after the lexical test applies.
The checker does not build the XPath `$value` for a simple type without assertions.
It does not build list or union assertion values unless an assertion exists.
`is_already_collapsed` in `facets.rs` finds a value that white-space collapse leaves unchanged with one byte scan.

`in_range` in `src/xsd/validate/built_in.rs` validates the lexical form and the range of a bounded signed integer in one pass.
It accumulates the magnitude with `checked_mul` and `checked_add`, so a value past `u64` is out of range.
Unsigned bounded types use one parse to `u128` and one compare.

Schema compilation reads an attribute of an XSD element with `attr` in `src/xsd/validate/parse/versioning.rs`.
The DOM scans the few attributes of the element and compares resolved local names.
It does not hash the lookup name, because hashing is slower, mostly for absent long names that the schema-validity passes look up.

A content model without wildcards or `xs:all`, and with occurrence bounds of at most 20, compiles to a deterministic automaton.
`content_automaton.rs` builds it once for each schema.
A state is the set of particle positions that can match the next child.
So one table lookup both advances the match and names the declaration of the child.

The automaton has these limits:

- At most 1,024 particle positions after the occurrence bounds are unrolled (`MAX_POSITIONS`).
- At most 1,024 states (`MAX_STATES`) and 65,536 table entries (`MAX_EDGES`). `docs/SECURITY.md` quotes these two values.
- A build budget of 2^20 follow-set entries (`BUILD_BUDGET`).

A model outside these limits keeps the general matcher.

The checker evaluates `unique`, `key`, and `keyref` after the validation walk, in `check_identity_constraints` (`identity_constraints.rs`).
For each element that declares a constraint, it evaluates the selector over the subtree of that element.
It then finds the node and the type of each field on each selected node.
The selector and field contexts of each constraint are built once for each checker (`IdentityContexts`).
`XPath::select_few_nodes_with` selects the nodes of a simple `child::` or `attribute::` field into inline storage.

`FieldTypeCache` in `field_type_cache.rs` keeps the field types that one constraint scope resolved last:

- The last owner element of an attribute field, and its type.
- The parent and name of the last owner, and its type, for an owner without `xsi:type` outside a lax subtree.
- For each attribute field, the owner type, the attribute name, and the simple type of its last match.
- For each element field, the grandparent, the parent name, and the name of its last match, and the type of that element.

These keys are exact, because the uncached lookup depends only on those values.
An owner with `xsi:type` and a node in a lax subtree do not use the keyed entries.
`declared_field_type` memoizes the element declaration type for a containing type and a name, which the targets of one selector share.

`NameStepFields` in `name_step_fields.rs` finds the nodes of all fields of the form `@name` and `name` in one scan of each target.
It makes one pass over the attributes and one pass over the children, in place of one XPath evaluation for each field.
`XPath::charge_name_step` charges the evaluation budget with the same work as the XPath engine.
When a field matches more than one node, that kind of field falls back to the XPath engine, which reports the error.

The scan has one call site and plain loops.
Two scan instances, or one `flat_map` over both name lists, stop the compiler from inlining it.
The attribute fields then cost more.

The checker does not collect field values during the validation walk.
A walk hook needs the same owned key text that `typed_unique_value` builds.
It also handles `xsi:type`, lax and skip subtrees, default values, and recursive scopes.
The remaining gain does not justify that risk, so the XPath pass after the walk stays.
The checker also has no direct scan for simple selectors.
Such a scan must repeat the budget charges of the multi-step XPath walk exactly, for a small gain.

The test `field_types_follow_each_targets_own_declarations` uses the selector `a/e | b/e`, which reaches two element types with decimal and string fields.
It fails when the owner key drops the parent or when the element key uses the great-grandparent.
The test `select_few_nodes_and_name_steps_match_select_nodes_and_its_budget_charges` in `src/xpath/xpath.rs` compares the nodes and the budget charges of the scan with the XPath engine.

## 22. Allocation and data-structure decisions

`Document::revision` is a structural revision counter in `src/dom/document.rs`.
The sticky `mutated` flag tells whether a tree was ever edited.
That flag is enough to turn off a fast path, but it cannot tell whether a cached result is still valid.
The counter answers that question for caches such as the XSLT numbering streams of §20.
It changes when an edit moves, adds, removes, or renames a node in an existing tree.
Renaming counts, because some results are indexed by name.

Three rules make the counter cheap and exact enough for every mutation:

- Fresh nodes do not change it. `create_element` and `append_document` change nothing that an existing tree can reach. The XSLT engine appends into its workspace constantly, so a change there empties the caches on almost every instruction. Linking a detached node with `append_child` does change the counter.
- The increment is a `wrapping_add` inside the `#[inline]` function `mark_mutated`. It runs on every DOM mutation, and each append of an XSLT result tree is one. On this hot path, a `checked_add` costs a measurable amount. A repeated value needs 2^64 edits during the life of one cached result.
- Character content is outside the contract. Replacing an attribute value or other character content does not change the counter, so a cache that depends on values cannot use it.

The counter applies to all trees that one document holds.
A structural edit in any of them invalidates cached results for all of them.

Derived artifacts that do not change inside a loop are built once, outside it.
Schematron builds the evaluation context of a pattern once in `run_pattern_rules`, because a rule only reads it.
`check_rule` reuses that context for a rule without `<let>`.
A rule with `<let>` clones it and adds its variables for each matched node.
The XSD checker shares the cached sibling-name set of a content model behind an `Arc` (`sib_names`) and does not rebuild it for each child.

Nodes are not dynamically sized types (DSTs).
An unsized `Node`, for example one with an inline `str` name, cannot live in `Vec<Node>`, because indexing needs a fixed stride.
That forces a `Box` for each node, which loses arena indexing, contiguity, cache locality, and integer document order.
An arena of variable-size records needs `unsafe`, and the crate has `#![forbid(unsafe_code)]`.
Interning already solves variable-length names, because an `Atom` has a fixed size and the bytes are stored once.
The only DSTs are behind pointers: `Box<str>`, `&str`, and `[u8]` slices.

The DOM does not reuse the slots of removed nodes.
A generational free list uses fewer slots under churn, but it costs more instructions than append-only allocation.
Generation-bearing handles also break the `NodeHandle` contract.
Handles stay valid across all edits and detachment, and a removed node's identity is never reused.
Fixed-slot pools such as `plurality` have the same mismatch.
Bump arenas such as `multitude` suit transient data that is freed together, but they do not improve node storage over the document arena.

Exemel does not set a `#[global_allocator]`.
Transient XPath and XSLT data uses the global allocator that the application chooses.
§7.5 lists what the crate pools and what it does not pool.

## 23. Techniques studied from .NET `System.Private.Xml`

Several XPath and XSLT techniques in Exemel follow the .NET reference implementation in `System.Private.Xml`.
Some .NET techniques apply to Exemel, and others do not.
The list below pairs each .NET technique with its Exemel counterpart:

- The .NET `XPathDocument` links each element to the next element in document order with the same local-name hash code (`_idxSimilar`). So `//foo` hops from candidate to candidate.
- The element-name index (§7.3) is the arena form of that idea. It maps a name `Atom` to sorted node positions, and a subtree is a contiguous range of positions.
- In .NET, document order is an integer, `(page << 16) | index`. Exemel gets an integer order from arena positions while `doc_order_intact` holds (§19).
- In .NET, atomized names make a name test a reference compare. Exemel interns names, so a name test compares two `u32` atoms.
- In .NET, a single text child can be stored inline on its element (collapsed text). Exemel does not do this, and each text child is its own arena node.

The .NET `XslCompiledTransform` compiles a stylesheet and its XPath through the QIL intermediate form to MSIL, which the JIT compiles.
Standalone XPath in .NET is an interpreted tree of `Query` iterators.
Exemel interprets both XPath and XSLT and does not compile them to bytecode.
Its main costs are in data structures and traversal, not in interpreter dispatch.
So the work goes into data structures, such as the name index and iterative traversal, and into the AST optimizer of §19.
This matches the .NET choice to interpret standalone XPath.
