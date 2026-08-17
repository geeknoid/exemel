# Security policy

Exemel processes untrusted input as a normal case. Untrusted input includes documents, schemas,
XPath and XSLT programs, and the patterns inside them. This document describes the security model
of Exemel and tells you how to report a vulnerability. [`DESIGN.md`](DESIGN.md) gives the full
design. The regression tests for these guarantees are in
[`crates/exemel/tests/xsd/security.rs`](../tests/xsd/security.rs) and in the property tests under
`crates/exemel/tests/`.

## Property tests

The property tests use Bolero, a property-testing and fuzzing framework. Each test target requires
the features of its module. The default features, `std` and `derive`, do not include module
features such as `xsd` and `schematron`. Thus, select these features explicitly.

To run a longer coverage-guided test, do these steps:

1. Install `cargo-bolero` and a nightly toolchain.
2. Run `cargo bolero list -p exemel --profile dev` to find a target.
3. Run the target with a time limit, for example
   `cargo bolero test -p exemel differential::arbitrary_input_agrees_when_both_accept --toolchain nightly -T 60`.
4. If the run saves a failure, investigate it.
5. Add a focused regression test for each failure.

## Memory safety

Every first-party crate has `#![forbid(unsafe_code)]` at its crate root. These crates are
`exemel`, `exemel_derive`, `exemel_derive_impl`, and `exemel_test_corpus`. The test
`crates/exemel/tests/core/forbid_unsafe.rs` makes sure that each crate root has this attribute.
It also makes sure that no `.rs` file under a `src/` tree contains `unsafe`. The attribute does not
apply to third-party dependencies.

The attribute also does not apply to test and benchmark targets outside `src/`. Some of these
targets use unsafe code:

- The libxml2 differential harnesses, `tests/reader/differential_libxml2.rs` and
  `tests/xsd/differential_libxml2.rs`, call libxml2 through FFI with `libloading`.
- The counting global allocators in `tests/derive/allocations.rs`, `tests/xsd/allocations.rs`,
  and `benches/support/alloc.rs` implement `GlobalAlloc`.
- The Linux file-open probe in `tests/xsd/security.rs` calls `inotify` through `libc`.

These targets are dev-only and never ship. Each unsafe block has a `SAFETY` comment, and the
workspace lint `undocumented_unsafe_blocks` warns about a block without one.

The runtime crate is `#![no_std]` with `alloc`. Thus, its core hot paths do not depend on the I/O
or process facilities of the standard library.

## Untrusted-input threat model

Exemel assumes that the document, the schema, and any query or transform program can be hostile.
The defenses in this section apply by default. For untrusted input, `ReaderOptions::hardened()`
gives tighter reader limits than the default configuration.

### Reader limits

`ReaderOptions` holds the reader limits. The table gives each limit, its configuration method, its
default value, and its value in `ReaderOptions::hardened()`.

| Limit | Configuration method | Default | `hardened()` |
|---|---|---|---|
| DTD processing | `with_dtd` | `DtdPolicy::Parse` | `DtdPolicy::Prohibit` |
| Element nesting depth | `with_max_depth` | 512 | 256 |
| Entity expansion allowance | `with_entity_expansion_limit` | 10,000,000 | 1,000,000 |
| Entity nesting depth | `with_max_entity_depth` | 40 | 20 |
| Attributes for each element | `with_max_attributes_per_element` | 8,192 | 256 |
| Total source size | `with_max_document_size` | `usize::MAX` | 32 MiB |
| DTD work | `with_max_dtd_work` | 64 MiB | 64 MiB |
| Incremental parsing work | `with_max_incremental_work` | 64 MiB | 64 MiB |
| Name length | `with_max_name_len` | 1,024 bytes | 1,024 bytes |
| Text, decoded attribute, CDATA, comment, or PI data length | `with_max_text_len` | 16 MiB | 16 MiB |
| Start tag or text outside the root, before normalization | `with_max_lexical_len` | 16 MiB | 16 MiB |
| XML declaration body | `with_max_declaration_len` | 4 KiB | 4 KiB |
| Distinct resource requests | `with_max_resource_requests` | 10,000 | 10,000 |
| Distinct stored names | `with_max_distinct_names` | `usize::MAX` | 100,000 |
| Total bytes of distinct stored names | `with_max_distinct_name_bytes` | `usize::MAX` | 8 MiB |

The text-length limit also applies to the XML declaration body. The sections below explain how the
reader counts each allowance.

Catalog parsing uses hardened reader defaults, including DTD prohibition.
`CatalogOptions` supplies reader settings and budgets shared by the root and all linked catalogs.
The defaults allow 100,000 XML elements and 32 MiB of charged bytes.
The byte counter covers source XML and conservative reservations for entry strings and inherited base URIs.
The caller remains responsible for memory that its catalog loader allocates.

### External entities and external resources

An XML external entity (XXE) attack makes a parser read a file or URL that the attacker chooses.
Server-side request forgery (SSRF) makes a server send a request that the attacker chooses.
Exemel prevents both attacks by construction, because the reader never fetches anything by itself.

The reader has no mechanism to fetch an external DTD subset, an external parsed entity, or any
URI. It records `SYSTEM` and `PUBLIC` identifiers but never dereferences them. This behavior
matches `XmlResolver = null` in .NET. A reference to an externally declared general entity expands
to nothing, because a non-validating processor does not need to include it.

External resolution is opt-in. The caller supplies text through
[`ResourceRequest`](../src/reader/resource_request.rs). The request comes from a request-enabled
parser or from the borrowed `LoadHandler` of a whole-document constructor. XSLT compilation and
transformation use navigators that the caller already loaded. Thus, configure loading for each
stylesheet, source document, and requested secondary document.

The caller owns the resource-access policy. Before you supply text, enforce path and host
allowlists and access control. If you load arbitrary paths or URLs, you reintroduce XXE. DOM
constructors resolve relative references against a configured source URI. Low-level readers
without a source URI expose literal identifiers.

Owned DOM mapping accepts a reader policy through
`FromXmlElement::from_xml_with_reader_options`. `XIncludeOptions::with_reader_options` selects the
reader policy for included XML strings and chunks. Without this configuration, a load that
`DocumentOptions::with_xinclude` configures parses them with the reader policy of that
`DocumentOptions`. `Document::xinclude_session` uses the default policy. To prohibit DTDs on these
paths, use `ReaderOptions::hardened()`.

Included documents and events that the caller already parsed keep the parsing policy of the caller.
XInclude expansion allows at most 64 levels of nested `xi:include`, 10,000 expanded `xi:include`
elements, and 16 MiB of resource text in one run. The 16 MiB budget charges each included XML
string or chunk by the larger of two sizes. These sizes are its length and the size of the content
that it parses to. Thus, entity expansion inside a resource counts toward the budget.

`DtdPolicy` controls how much of a DTD the reader processes. It never controls what the reader
fetches, because the caller always makes that decision. `DtdPolicy` has three values:

- `Parse` is the default. The reader parses the internal subset for entities, `ATTLIST` and `ID`
  declarations, and attribute defaults. It reads the external subset only if the caller supplies
  it. It does not enforce validity constraints.
- `Prohibit` rejects any `<!DOCTYPE>`. Use `Error::is_dtd_prohibited()` to identify this error.
  This value matches `DtdProcessing.Prohibit` in .NET, and `ReaderOptions::hardened()` uses it.
- `Validate` also processes the external subset when the caller supplies it, and it enforces XML
  validity constraints.

The reader enforces well-formedness constraints without fetching anything. A standalone document
that references an externally declared or external entity is a fatal error. An undeclared entity
is fatal unless an unread external subset or external parameter entity can hide the declaration.
The reader rejects recursive entities and references to unparsed (`NDATA`) entities. It exposes
the system identifiers of unparsed entities through `EventReader::for_each_unparsed_entity`, for
the XSLT function `unparsed-entity-uri()`, but it never dereferences them.

XSD schema compilation never fetches a `schemaLocation` automatically. This rule applies to
`xs:import`, `xs:include`, `xs:redefine`, and `xs:override`. `Schema::compile` returns a document
request or the compiled schema. For each location that Exemel must not load, answer the request
with `unavailable()`. Only the caller decides which referenced schema documents become available.
The caller parses them with its own reader policy before it transfers ownership to the compiler.

### Schema location hints in instance documents

XSD §4.3.2 lets an instance name schema documents through `xsi:schemaLocation` and
`xsi:noNamespaceSchemaLocation`. Hints that steer the resolver let an untrusted document choose
which URIs the caller-supplied resolver receives. This choice enables SSRF and local-file probes,
and it lets the document inject declarations into the schema that validates it. Thus,
`SchemaOptions::default()` has no hints, and only the `import`, `include`, `redefine`, and
`override` locations of the schema reach the resolver.

If you trust the instance as much as the schema, you can use its hints. Extract them with
`extract_hints_from_document`, or create `SchemaHint` values for your own event stream. Then pass
them with `SchemaOptions::with_hints` to `Schema::compile_with_options`. The compiler requests the
references of the schema first. It then requests the hints whose namespace is not already loaded.

If the caller answers every request with `unavailable()`, compilation loads nothing.
`validate` uses a compiled schema and does not load schema documents.

### Serialization of document type declarations

Serialization cannot create a DTD subset. The shared serializer quotes a `SYSTEM` or `PUBLIC`
literal so that it cannot end its own literal. It selects `'` when the system identifier contains
`"`, and it refuses a literal that contains both quote characters. Without this rule, a well-formed
single-quoted system literal that contains `"` can serialize into a live internal subset. A
parse-and-serialize pipeline can then create an `<!ENTITY xxe SYSTEM "file:///…">` payload that
its input did not contain.

`Document` serialization omits these quoting rules in one case only. The case is an unedited
document whose events all came from the non-recovering XML 1.0 parser of Exemel. Every other
document goes through the checked writer. Examples are a document built from caller-constructed
events, from a custom `EventReader`, from a recovering reader, or from XML 1.1 input. Thus,
caller-supplied comment, processing-instruction, or `DOCTYPE` text cannot add markup.

### Caller-driven and asynchronous resource loading

`ByteReader::with_resource_requests` enables caller-driven external loading. Its operations return
`ReaderItem::Resource(request)`. The reader waits and does no I/O, so loading can be asynchronous.
To answer a request, do these steps:

1. Read the identifiers with `request.public_id()` and `request.system_id()`.
2. Load the resource under the access policy of your application.
3. Answer with `provide(text)`, `unavailable()`, or `fail(error)`.
4. Advance the operation.

Before the reader yields a request, it rejects identifiers that contain certain characters. These
characters are control characters (Cc), format characters such as bidi overrides (Cf), and line
and paragraph separators (Zl, Zp). A public identifier must contain only `PubidChar` characters.
The reader replaces each run of whitespace in a public identifier with one space and trims its
ends. Thus, `request.public_id()` contains no line breaks.

`ReaderOptions::with_max_resource_requests` limits the number of distinct identifiers in one
document. The default limit is 10,000. Repeated references use cached answers.

An included document controls its `xml:base` attributes. These attributes can change the scheme,
host, or path of a relative XInclude `href`. Apply access restrictions to
`IncludeRequest::location()`, not only to the literal `href`. Before XInclude yields a request, it
rejects the same characters in `href` and in its resolved base. XSD, Schematron, and XSLT reject
them in the location and base URI of a document request.

Exemel normalizes request locations and reader system IDs before an allowlist sees them.
Normalization applies these rules:

- The scheme and the host are lowercase.
- Percent-encoded unreserved characters are decoded.
- Other percent escapes use uppercase hexadecimal digits.
- A location with a scheme or an authority has no `.` or `..` path segments. For example,
  `http://h/dtds/../internal/x` becomes `http://h/internal/x`.

Normalization keeps the userinfo and the port as written. If an allowlist depends on them, parse
the location with a URL library.

Each answer belongs to one request, and you cannot reuse it. A loading failure keeps the original
error and stops processing. An unanswered request cancels the session. The private reader engine
uses the same single-use request protocol. After an answer, the engine continues through its
`next_event` function with the same input buffer.

Whole-document constructors drain these requests through a borrowed `LoadHandler`. The handler can
capture mutable state that is not `Send`, and the document does not keep the handler. For
asynchronous loading, drive a request-capable session and keep the request across the load.

Suspension means that the reader pauses until the caller answers a request. This design matters
for streaming input. A record-and-reparse design needs the document a second time. It must buffer
all of the document, which defeats the bounded memory of the push model. Otherwise it must read
the source again, but a socket or a pipe cannot supply its data twice.

Suspension finds each reference when the real parser needs it. Thus, Exemel needs no second
traversal and no duplicate reference-scanning logic that can drift out of step with the parser.

The parser remembers successful and unavailable answers for the rest of the document. Thus, it
requests each `system_id` at most once, however the input is chunked. This memoization is required,
not only an optimization. The parser parses a DOCTYPE atomically and parses it again from the top
after each refill. Without memoization, an external parameter entity early in a long internal
subset causes one request at each refill boundary.

Suspension is opt-in. Exemel never loads resource text without caller action, and this behavior is
the XXE-safe default.

### Entity expansion ("billion laughs")

A billion-laughs attack uses nested entities to expand a small document into a very large one.
Entity expansion has one cumulative allowance for content, attributes, and parameter replacements
inside DTD declarations. Nested markup does not reset or overwrite attribute charges. The parser
charges each expansion before it appends the output. `ReaderOptions::with_entity_expansion_limit`
sets this allowance.

Character references and attribute expansion charge characters. Content and parameter replacement
text charge UTF-8 bytes. Each defaulted attribute charges its name, one byte, and its value in
UTF-8 bytes. Thus, an empty default also costs something each time the parser applies it. Entity
nesting has a separate limit. Exhaustion returns an entity-limit error.

`ReaderOptions::with_max_document_size` limits total source bytes, not decoded bytes. Byte readers
include the byte-order mark in this count. String readers count UTF-8 bytes. Decoding can enlarge
the text without exceeding the source limit. `with_max_text_len` separately limits each decoded
text run and decoded attribute value. `with_max_lexical_len` bounds retained start tags and text
outside the root, including incomplete attribute and whitespace scans.

A streaming reader drops the input that it parsed, but it keeps each distinct name until the
application drops the reader. These names are element names, attribute names, prefixes, and
namespace URIs. A validating reader also keeps each distinct ID and IDREF value. With the default
unlimited document size, a long stream of new names can use up to about 4 GiB for this name table.
`ReaderOptions::with_max_distinct_names` and `with_max_distinct_name_bytes` limit the table. A new
name above a limit returns a resource-limit error. A repeated name does not count again.

### Algorithmic-complexity denial of service

An algorithmic-complexity attack uses small input that causes a large amount of work. Exemel
charges such work to explicit allowances. The subsections below describe each allowance.

#### Incremental parsing work

Incremental parsing has a replenished work allowance. `ReaderOptions::with_max_incremental_work`
sets it, and the default is 64 MiB. This value is the most credit that the reader keeps, not a
lifetime total. Each decoded input byte adds eight work bytes, up to that maximum. Suspended
lexical scans charge the bytes that they inspect, including short delimiter overlaps.

A semantic retry that still needs input charges its whole unconsumed prefix, including bytes from
preceding chunks. With a starting credit B and N decoded input bytes, the charged work is at most
B + 8N. Rollback, successful events, and external-resource answers do not reset the credit.
Repeated calls without more input do not replenish it. Complete-input parsing does not use it.

Small chunks can exhaust the allowance before whole-input delivery does. Exhaustion returns a
resource-limit error, independent of the DTD and entity-expansion limits. Name and text limits also
apply before an unfinished token requests more input.

#### DTD work

DTD parsing has a separate cumulative work allowance, which `ReaderOptions::with_max_dtd_work`
sets. The default is 64 MiB of input admitted to parsing and expansion passes. Each parameter-entity
reference charges at least 16 bytes, so references to empty entities also use the allowance. An
incomplete-input retry charges the same input again.

Rollback keeps these work charges, but it restores the allowance for discarded entity output. Thus,
small chunks can reach the work limit before whole-input delivery does. Exhaustion returns a
resource-limit error. Resource answers stay single-use.

#### Schematron compilation

Schematron compilation limits discovery and expansion to 100,000 work units and 32 MiB of logical
content. These limits are separate from the XML depth and source-byte limits. Repeated cached
includes and abstract-rule bodies use the same compilation allowance. Every instantiation of an
abstract pattern or rule shares the single stored copy of each element-content `let`. The compiler
applies the limits before expansion. On exhaustion, it returns an `ExpansionWork` or
`ExpansionBytes` resource error.

#### XSLT transformation

Default XSLT transformations have a cumulative work budget. Instruction execution, template
matching, and result serialization share a limit of 10,000,000 units (`DEFAULT_WORK_LIMIT`). Thus,
a small stylesheet cannot multiply iterations or buffered output without limit. The budget charges
these costs:

- Each node that a template pattern matches costs one unit when it is indexed.
- Each dispatch costs one unit for each template that matches the node.
- While global variables bind, and when a loaded document is indexed, each examined template costs
  one unit, in any mode.
- Element-name patterns that scan a document cost one unit for each visited node.
- `xsl:number` costs one unit for each node that its counting walks visit.

Cached counts stay valid when a result tree fragment or a loaded document is added. Thus, such
appends do not start another counting walk. Compilation charges each alternative of a template
`match` pattern as one compiled template against the stylesheet tree-byte limit. It then removes
duplicate alternatives.

An exhausted budget fails the transformation. If you process trusted input, you can opt out with
`TransformationOptions::without_work_limit`. You can also replace the limit with `with_work_meter`.

An explicit nonempty `document()` URI requires a caller answer. This rule applies even when the
URI names a loaded include or import module or the primary source. The transformation caches
answers, including refusals.

Empty URI references keep the intrinsic document access of XSLT. `document('')` exposes its
defining stylesheet module without a request, and `document('', /)` can return the primary source.
An empty reference that `xml:base` redirects to another document still requires an answer.
Intrinsic stylesheet access does not authorize an explicit URI or fill its answer cache. A
document-request allowlist does not guarantee stylesheet confidentiality.

Checked streaming XSLT also limits `xsl:message` output in each session. The limits are 1 MiB of
cumulative UTF-8 content and 1,000,000 rendering steps. It charges each append before the active
message grows. Exhaustion is a terminal session error.

#### Hash flooding (HashDoS)

A hash-flooding attack chooses keys that collide in a hash table, so that lookups take quadratic
time. Exemel selects its hash backend at build time. `build.rs` sets the `exemel_seeded_hash` cfg
when the `std` feature is on and the target has an operating-system entropy source. These targets
are Linux, Android, Windows, macOS, iOS, FreeBSD, OpenBSD, DragonFly, Solaris, illumos, Fuchsia,
Redox, Haiku, VxWorks, Emscripten, and WASI previews 1 and 2.

`Cargo.toml` declares ahash 0.8, with its `runtime-rng` feature, only for the same targets. On
these builds, ahash `RandomState` seeds each table from the operating system through getrandom. On
other targets, ahash falls back to fixed seeds, so Exemel does not use ahash there. `no_std` builds
and `std` builds for other targets use `BTreeMap` and `BTreeSet` for the same indexes. A
compile-time assertion keeps `wasm32-unknown-unknown` on the ordered maps.

With seeded hashing, the hash tables use these hashers:

- The parser, writer, DOM, XSD, Schematron, Canonical XML, and serialization tables use ahash
  `RandomState` or `AHashMap`.
- The interner uses an internity `LocalLexicon` with `RandomState`.
- The DOM namespace scope uses an atom hasher that takes its seed from ahash `RandomState`.
- Duplicate-attribute detection hashes names with `RandomState` into an identity-hashed set.

Tables keyed by handles or addresses use identity hashers. Thus, attribute names, namespace
prefixes, DTD declaration names, schema attribute indices, and interned XML names keep
logarithmic or amortized constant-time lookup, even when schemas themselves come from untrusted
sources. A crafted document or schema cannot select a predictable collision pattern.

#### XSD regular expressions

`xs:pattern` facets compile to a Thompson NFA, an automaton that tracks all active states and
never backtracks. The NFA uses a sparse set of active states. The XSD `pattern` grammar has no
backtracking triggers, such as backreferences, lookaround, or atomic grouping. These triggers cause
catastrophic backtracking in PCRE, .NET, Java, and JavaScript engines. The parser rejects them.

These limits bound the resource use of a pattern:

- `MAX_PROGRAM_LEN` limits a compiled program to 100,000 instructions.
- `MAX_REGEX_DEPTH` limits nesting to 64 levels. The limit covers grouping and XSD character-class
  subtraction.
- Quantifier arithmetic fails on overflow.
- `MAX_MATCH_STEPS` limits the simulation of one value to 20,000,000 steps.

The simulation charges active instructions, epsilon traversal, character-class nodes, inspected
class members, and subtraction work. Input length alone does not predict matching cost. General
and streaming validation both fail closed when this allowance runs out. Fail closed means that the
operation returns an error instead of accepting the input.

The simulation also charges every step to the validation work allowance of the instance, which
`Schema::with_max_validation_work` sets. Thus, many values cannot multiply the per-value budget.
Exhaustion of either budget is a resource-limit failure, never a pattern mismatch. Schema
compilation charges the pattern tests of `default` and `fixed` values to an allowance of 10,000,000
steps (`DEFAULT_VALIDATION_WORK_LIMIT`).

Schema compilation builds an ASCII transition table for each pattern that needs the state-set
simulation. A table covers patterns of up to 1,024 instructions and 32 states. Each transition
records the steps that the simulation charges for it, so the budgets above see the same counts.
The table work of one compilation is at most four units for each instruction that
`SchemaOptions::with_max_regex_instructions` admits. When that allowance runs out, the remaining
transitions are simulated.

Compiled character classes are reference-counted, not deep-copied for each unrolled quantifier
repetition. Thus, an unrolled `{n}` cannot multiply the memory of a large class. A hostile pattern
such as `(a+)+`, `(a{1000}){1000}`, or `[a-[a-[a-[...]]]]` fails closed and does not explode. For
details, see [`crates/exemel/src/xsd/validate/regex.rs`](../src/xsd/validate/regex.rs).

#### XPath evaluation

XPath evaluation counts sequence work, node visits, and intermediate string work.
`MAX_ITERATION_BUDGET` limits ranges and `for`, `some`, `every`, and `!` bindings to 4,000,000
items for each evaluation. `MAX_TRAVERSAL_BUDGET` limits axis walks and predicate filtering to
10,000,000 node visits. Nested operations share these counters. Repeated traversal can exhaust the
visit counter without a large result. If either counter runs out, evaluation returns an error.

A separate allowance of 64 MiB covers intermediate string construction and conversions. It also
covers copies of string, fragment, sequence, and node-set values. The engine charges this allowance
before it grows its strings or copies a value. Subtree string conversion also charges work for
visited nodes. The shared allowance persists across suspended evaluation and related variable
bindings.

These counters are conservative and do not measure peak heap use. Caller-owned input,
host-function allocations, and navigator internals are outside this allowance. General XSLT
transformations share this allowance across all XPath contexts, variable copies, conversions, and
document-request suspension. The allowance is independent of serialized output and auxiliary-tree
limits.

General and checked Schematron validation share one materialization allowance across bindings,
event pushes, output delivery, and document-request suspension. It also covers finding metadata,
rendered diagnostics and properties, location caches, matcher vectors, and generated fragments. It
is independent of the auxiliary-source limit and does not reset after a yield.

Schematron document requests perform no I/O. To answer them, do these steps:

1. Parse each requested document outside the validator.
2. Apply an allowlist to each requested URI.
3. Answer with owned navigators.

`ValidationOptions` limits auxiliary documents to 256 documents and 32 MiB of serialized XML by
default. The main instance does not count toward this auxiliary-source limit. Checked streaming
Schematron compilation rejects unsupported expressions and auxiliary document access, and it does
not fall back to a DOM. Parser limits count cumulative encoded bytes after the parser reclaims
consumed prefixes. The validator can deliver output before it reports an error. If you need an
atomic verdict, discard provisional output after a failure.

For the XPath counters, see
[`crates/exemel/src/xpath/eval/evaluator.rs`](../src/xpath/eval/evaluator.rs).

#### Stack depth

Depth caps bound stack use, so Exemel does not depend on the size of the native stack. The reader
caps nesting depth at the front door, as libxml2 does. `ReaderOptions::max_depth` is 512 by
default. `hardened()` uses 256, which matches the default of the libxml2 parser. A deeper document
fails with `DepthLimitExceeded`.

This cap bounds every downstream consumer that walks the tree with native recursion, for example
XSLT `apply-templates` and XSD instance validation. A tree built without the reader does not pass
through this cap. An example is a hand-built DOM that the caller passes to `validate`. For such
trees, the recursive engines enforce their own caps:

- XSD instance validation stops at `MAX_NATIVE_VALIDATION_DEPTH`, 256 levels, in the general
  recursive validator. Plain self-recursive element trees use an iterative path up to
  `MAX_VALIDATION_DEPTH`, 1,024 levels.
- XSD schema compilation stops at `MAX_COMPILE_DEPTH`, 200 levels of type derivation.
- The XSLT interpreter stops at `MAX_INSTANTIATION_DEPTH`, 80 levels. This cap also stops
  recursive templates that never terminate.
- Streaming XSLT compilation caps literal nesting at `MAX_INSTANTIATION_DEPTH`.
- The XPath expression parser stops at `MAX_PARSE_DEPTH`, 64 levels.
- XPath evaluation stops at `MAX_EVALUATION_DEPTH`, 64 nested evaluations.

Each engine returns an error instead of a stack overflow. The XPath parser also rejects a location
path with more than 4,096 steps (`MAX_PATH_STEPS`). An existence test walks at most its first 16
steps recursively. Thus, a long `./././…` path in an expression or a match pattern stays off the
native stack.

XSD substitution-group, model-group, and attribute-group graph walks use explicit work stacks.
Schema inference also uses them. XML depth does not bound sibling-reference chains, so these walks
do not depend on the nesting limit of the reader. XSLT attribute-set compilation and expansion
also use explicit work stacks. The compilation tree budget bounds the stored graph, and the
runtime work counter bounds repeated expansion.

The other hot paths are iterative and have no depth-proportional stack cost. These paths are DOM
construction and teardown, string-value collection, and Canonical XML. DOM construction and
teardown use an arena and have no recursive `Drop`.

#### XSD schemas and validation

An exceeded cap is an error, never a lenient substitution. For example, exhaustion of
`MAX_COMPILE_DEPTH` rejects the schema. The compiler does not substitute `xs:anyType` or
`xs:string` for the over-deep component. Such a substitution drops every facet and content model
of a long derivation chain, so the schema then accepts arbitrary instances.

Cycle detection does not depend on how a schema was assembled. Type-derivation cycle tests use a
visited set over expanded, namespace-qualified names. They run whether or not the schema uses
`xs:import`. Thus, neither an unrelated import nor a long cycle can slip an infinitely derived type
past them.

One linear pass over the reference graph finds named model-group, attribute-group, and
substitution-group cycles. Thus, a long chain of unreferenced definitions cannot make the search
quadratic. One charged walk and one strongly-connected-component pass find simple-type cycles. These
cycles go through restriction bases, list item types, and union members. Thus, a long acyclic chain
also takes linear time.

Validation-time derivation walks are bounded by the number of types in the schema, not by a fixed
step count. These walks are `xsi:type` blocking and restriction-base lookups. Thus, a long acyclic
chain is followed to its end, and a cyclic chain still terminates.

Several XSD computations are memoized and step-budgeted. These computations are content-model
reachability, Unique Particle Attribution automaton construction, `xs:union` member matching,
substitution-group closure, and schema-compile particle matching. Thus, a small schema or instance
cannot drive them into exponential or high-polynomial time.

The Unique Particle Attribution collision scan counts element names and wildcard namespaces in each
transition set. It does not compare every pair of positions, so its work grows linearly with the
transitions of the automaton. Content-model reachability also charges its work to the validation
work allowance of the instance. Thus, many elements that each use the fallback matcher cannot
multiply the per-element budget.

Some content models compile once for each schema into a deterministic automaton. These models have
no wildcards and no `xs:all`, and their occurrence bounds are at most 20. The automaton has at most
1,024 states and 65,536 table entries, and a fixed build budget limits its construction. The
automaton handles each child with one table lookup. Thus, valid content in such a model never
reaches the fallback matcher, and content that the automaton rejects goes directly to the
diagnostics.

Models outside those bounds use the fallback matcher. Its reachability search takes at most 512
children. For more children, it fails closed with a resource-limit error.

The validator charges substitution-group closures once. It indexes a substitution forest in
pre-order, and it keeps a memoized ancestry walk for any other graph. Both charge the
component-expansion budget of the schema. Each particle that references a head is charged the size
of the closure of that head. Restriction tests answer substitution queries from the intervals of
the index, not from member-by-member walks.

Content-model diagnostics charge each closure that they read to the validation work allowance.
Thus, a large substitution group exhausts a budget and does not multiply the work of every particle
and every derived type.

`keyref` matching compares typed values. A reference matches a `key` or `unique` value only when
both are equal in the same value space. The same rules detect duplicate keys. Thus, lexical tricks
cannot make a dangling reference look resolved. Examples are leading zeros on an `xs:string`, or
an unbound or different `QName` prefix.

#### Stack size

These caps assume a standard main-thread stack of about 8 MiB. Some threads have a smaller stack,
for example a worker or async thread of about 2 MiB. If code processes untrusted input on such a
thread, use `ReaderOptions::hardened()`. Do not give very deeply nested DOMs built outside the
reader to the recursive validators and transformers. A native stack overflow is not recoverable in
Rust. Thus, with the default configuration, the library fails closed with `DepthLimitExceeded` or a
validation error well before that point.

### XML Signature verification

`exemel::dsig` verifies signatures over documents that an attacker fully controls. Thus, both what
it reports and when it does work are security properties. The subsections below describe these
properties.

#### Cryptography responses

Cryptography responses are a trust assumption, because the crate supplies no cryptography. The
caller answers digest, signing, and verification requests with a trusted implementation. Exemel
cannot enforce these obligations on application code:

- Use vetted implementations with constant-time signature and MAC comparisons.
- Reject unknown or disallowed algorithms.
- Never answer `true` unless you authenticated the supplied bytes.
- Select trusted keys independently of the document. `KeyInfo` is metadata, not authorization.
- Report unsupported operations and service failures through `fail`.
- Report a cryptographic mismatch through `provide(false)` on the verification request.

Requests do not choose keys or pass key metadata that the document selects to a service.

Pending requests own their cryptography input and hold the operation that they need to resume. You
can answer a request once. If you drop a request, the operation stops, and Exemel never retries a
signing service. After a failure or cancellation, release any external digest contexts. Digest
context identifiers belong to one operation, not to a process-wide namespace. In-place signing
holds an exclusive document borrow and attaches the signature only after successful completion.

#### Truncated HMAC signatures

A signature can truncate its HMAC with the `ds:HMACOutputLength` parameter of `SignatureMethod`.
The document sets this length, so an attacker controls it. A very short HMAC is easy to guess. This
attack is CVE-2009-0217. Exemel accepts the parameter only for the five HMAC methods of XML Signature
1.1. It rejects the signature before any request when one of these conditions is true:

- The length is not a multiple of 8.
- The length is below the larger of half the hash length and 80 bits.
- The length is above the hash length.
- The decoded `SignatureValue` length differs from the declared length.

If `VerifyRequest::hmac_output_length` returns `Some(bits)`, compare only the leftmost `bits` of the
HMAC, in constant time. If your provider does not support truncation, report the request through
`fail`. Exemel rejects every other `SignatureMethod` parameter.

#### Signature wrapping and coverage

A verdict alone is not usable. Bind it to the content that you consume. In an XML Signature
Wrapping attack, the attacker moves the signed element into a `ds:Object` or behind a shadowing
sibling. The signature still verifies, but the element that the application reads is under
attacker control. Duplicate-`Id` rejection does not stop this attack. The IDs stay unique, and
under Exclusive XML Canonicalization the moved element canonicalizes to the same bytes.

Thus, `Verification` reports the identity of the signed nodes, and callers must gate on it:

```rust
use exemel::dom::NodeHandle;
use exemel::dsig::Verification;

fn has_signed_namespace_context(verdict: &Verification, claim: NodeHandle) -> bool {
    verdict.is_valid()
        && verdict.covers(claim)
        && verdict.authenticates_namespace_context(claim)
}
```

Element coverage does not include the attributes, text, descendants, or namespace bindings of the
element. Call `covers` for every value that the application reads. For QName-valued content, also
call `authenticates_namespace_context`. This guard requires that all in-scope bindings are
authenticated. Exclusive canonicalization can omit unused bindings even when the element is
covered.

`Verification::references()` gives the anchor, the covered nodes, and the namespace guard of each
reference. `Verification::suspicious_wrapping()` is a hint, not an authorization decision. A failed
verification covers nothing.

#### Work before authentication

Nothing that the attacker controls runs before authentication. `verify` first canonicalizes
`SignedInfo` and verifies it against the key. Reference dereferencing, the transform chain, and the
namespace-node materialization that they need run only after the signature authenticates. The
transform chain includes XPath filtering, XSLT, and canonicalization.

Thus, an attacker without a key can only make verification canonicalize the `SignedInfo` element
that the attacker supplied. The attacker cannot run an `O(n²)`-per-node XPath filter or an
arbitrary XSLT program. The attacker also cannot force a temporary copy of referenced content. The
transform chain of a `Reference` is capped at 32 transforms.

Navigator metadata work is bounded. Namespace-scope and rendered-prefix lookups use indexes, which
are ordered-tree indexes on `no_std` builds. Before canonicalization, the verifier admits the
exclusive-canonicalization PrefixList of a signature only if it has at most 256 tokens and 65,536
UTF-8 bytes. PrefixList membership uses sorted binary search, not an unkeyed hash of strings that
the document chooses. Canonical `SignedInfo` is limited to 1 MiB.

A `ds:Signature` anywhere inside `SignedInfo` causes rejection. The verifier does not remove it
from the canonical bytes. Signatures elsewhere stay part of the covered content.

#### Multiple signatures

`verify_all` and `verify_all_with_options` admit at most 64 signatures by default. The signatures
share an aggregate allowance of 268,435,456 work steps by default. This allowance charges canonical
`SignedInfo` bytes even when authentication fails. The reference work of all signatures also
charges it, and each signature keeps its own transform ceiling.

To change the aggregate ceiling, use `VerificationOptions::with_operation_budget`. To change the
signature-count ceiling, use `VerificationOptions::with_max_signatures`. A higher signature count
does not raise either work budget.

`verify_first` and its variants verify only the first `ds:Signature` in document order. If a
document can carry more than one signature, use `verify_all`. Otherwise, an attacker who prepends a
`ds:Signature` chooses which signature the function verifies.

#### Transform budget

An authenticated signer still controls the transform chain, and an XPath-filtering transform runs
once for each node. Thus, `verify` and the related functions meter transform work against a
`TransformBudget`. Transform work includes filtered nodes, canonicalized nodes, and produced
octets. The default budget is 268,435,456 steps (`TransformBudget::default()`). When the budget
runs out, verification returns an error and does not stall.

Selection traversal, namespace scans, coverage arrays, and pending-node stacks charge the shared
allowance before they grow. Each canonical reference chunk holds at most the configured output
chunk size, which is 65,536 bytes by default. Verification charges each chunk by its length before
it buffers the chunk or sends it to the digest. Collected and incremental verification both stop
this work when the allowance runs out.

Internal transform parses prohibit DTDs and charge input bytes and node admission before building their output documents.
XSLT subtree serialization charges names, text, namespaces, and markup before allocating its output.
Stylesheet compilation reserves the square of its serialized byte count from the same allowance.
This conservative reservation bounds compiler setup separately from runtime XSLT work.
Manifest coverage checks and reference metadata also charge the manifest's shared allowance.
Navigator signatures and manifests accept at most 1,024 references each. The streaming profile keeps its 64-reference limit.

To set a ceiling, use `VerificationOptions::with_transform_budget`. Pass the configuration to the
matching `*_with_options` function. Use `TransformBudget::unlimited()` only when you trust every
signer.

#### The XSLT transform

The XSLT transform of XML Signature (§6.6.5) is opt-in. The signature carries the stylesheet, so
`dsig-xslt` is not a default feature, and the `dsig` feature does not enable it. Without this
feature, a signature that uses the transform is reported as unsupported, and verification fails
closed.

The feature only compiles the support. All navigator verification and manifest APIs deny the
transform unless the operation explicitly sets `VerificationOptions::with_xslt_transforms(true)`.
This rule applies to collected and incremental verification. Default entry points stay closed even
if another dependency enables `dsig-xslt` through Cargo feature unification.

To allow XSLT signatures, use the matching `*_with_options` function. Permission lets an
authenticated signer run an arbitrary program, subject to the transform budget. Checked streaming
metadata rejects XSLT whatever this configuration says.

#### External references

Exemel never dereferences an external `Reference` URI. Thus, such a reference cannot cause SSRF or
file disclosure. `Verification::external_references_unresolved()` reports such a reference. The
reference prevents an overall valid verdict, because Exemel cannot verify it.

#### Checked event verification

The checked event path authenticates separate, standalone signature metadata before it processes
payload references. It accepts detached whole-document and bare-ID references with at most one
canonicalization transform. Unsupported metadata fails explicitly. The path builds no payload
document tree and has no general transform fallback. Final verification requires the complete
payload and every digest, including duplicate-ID tests after a referenced subtree ends.

Event spans identify selected regions. They do not authenticate excluded comments, declarations,
DTDs, or outer whitespace. A digest mismatch clears all authenticated coverage.

Event processing limits retained metadata and work independently of transport chunk sizes. The
limits are:

- 64 references, 16,384 metadata descendant nodes, and 256 open payload elements.
- 4,096 attributes and 4,096 namespace declarations for each element.
- A separate 1 MiB allowance each for accounted metadata strings, canonical `SignedInfo`,
  signature bytes, and aggregate returned digest bytes.
- A 4 MiB allowance for open-element context.
- 65,536 entries and 4 MiB of string bytes each for distinct IDs and for interned names.
- A 64 GiB aggregate limit on canonical output work, including structural validation and each
  reference stream.
- At most the configured output chunk size in each digest update, 65,536 bytes by default.
- At most 4 KiB of pending canonical output for each reference between digest updates.

Empty digest or signing responses fail explicitly. These counters bound logical content, not
physical heap overhead or allocations inside caller code.

#### Canonical XML 1.1 base URIs

The Canonical XML 1.1 `xml:base` fix-up keeps meaningful URI distinctions. It composes a base only
when an ancestor supplies another `xml:base`. Relative joins keep significant empty path segments,
so `a//c` is not `a/c`. Query and fragment components stay separate from path normalization. In
particular, slashes inside a query never become path segments.

## Build-time tooling

The `internal-bench` feature exposes unsupported measurement helpers. Do not use them as an
application API. The feature needs no separate compiler flag, so the Cargo `--all-features` flag
also enables these helpers. The helpers do not write to standard output or standard error. The
`clippy::print_stdout` and `clippy::print_stderr` lints keep library code from printing.
Mutation-testing suppressions use `cargo-gamma` comment directives and add no crate dependency.

Benchmark reference implementations use build-time `EXEMEL_*` variables. Set those variables before
the Cargo command that builds the benchmark. If you change the environment of a built executable,
it does not select another implementation. Normal library algorithm switches do not read process
variables.

## Reporting a vulnerability

Report suspected security vulnerabilities privately. To report a vulnerability, do these steps:

1. Do not open a public issue for an undisclosed vulnerability.
2. Use the private GitHub
   [security advisory](https://github.com/geeknoid/exemel/security/advisories/new) flow for this
   repository.
3. Include a minimal reproducer: the offending document, schema, or pattern, and the API call.
4. Describe the observed impact, for example a hang, a crash, a disclosure, or excessive memory
   use.

We aim to acknowledge reports promptly. We will coordinate a fix and a disclosure timeline with
you.
