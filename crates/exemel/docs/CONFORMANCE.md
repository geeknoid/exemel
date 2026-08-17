# Exemel conformance

This document records how closely Exemel follows the XML standards that it implements. For each
standard, it gives the supported version, the test corpus, the result, and every corpus case that
does not pass.

A test corpus is a published set of test cases with expected results. Exemel uses each corpus to
find where it differs from a specification. The specification decides every case. If a corpus case
disagrees with the specification, Exemel follows the specification, and this document cites the
clause.

This document counts corpus cases. [TRACEABILITY.md](TRACEABILITY.md) maps each feature of each
specification to the tests that cover it.

## Summary

| Standard | Versions | Corpus | Result | Cases that do not pass |
|---|---|---|---|---|
| XML well-formedness | XML 1.0 and 1.1, Namespaces in XML | W3C xmlconf | 2,240 / 2,240 | None |
| XML validation with a DTD | XML 1.0 and 1.1 | W3C xmlconf | 2,240 / 2,240 | None |
| XML parsed content | XML 1.0 and 1.1 | W3C xmlconf `OUTPUT` files | 424 / 424 | None |
| XSD structures and datatypes | XSD 1.0 and 1.1 | W3C XSTS | 80,832 / 80,832 verdicts | None, [with exclusions](#xsd) |
| XPath | XPath 1.0 | Curated in-repo cases | 49 / 49 | None |
| XPath | XPath 1.0 | libxml2 results | 305 / 327 | [22 WontFix](#xpath-10) |
| XSLT | XSLT 1.0 | Curated in-repo cases | 22 / 22 | None |
| XSLT | XSLT 1.0 | OASIS XSLT/XPath Conformance Test Suite, Committee Draft 04 (2005) | 3,145 / 3,158 occurrences | [13 Blocked, 15 skipped](#xslt-10) |
| Canonical XML | C14N 1.0 | W3C examples | 5 / 5 | None |
| Canonical XML | C14N 1.0 and 1.1, Exclusive C14N | libxml2 results | 73 / 73 | None |
| XML Signature | XML-DSig Core 1.0 | merlin-xmldsig-twenty-three | 14 / 14 | None, [2 skipped](#xml-signature) |
| ISO Schematron | ISO/IEC 19757-3:2016 | SchXslt testsuite | 25 / 27 | [2 WontFix](#iso-schematron) |

## Dispositions

Each case that does not pass has one of these dispositions:

| Disposition | Meaning |
|---|---|
| WontFix | Exemel follows the specification, or the specification leaves the behavior open, and the corpus expects a different result. A WontFix case does not count against conformance. |
| Bug | Exemel does not follow the specification. The case must be fixed. |
| Investigate | The correct behavior is undecided. Analysis must make the case a Bug or a WontFix. |
| Blocked | A positive case cannot pass, because the corpus has no correct copy of a file that the case needs. A positive case expects a successful result. |

A skipped case has no disposition, because the harness does not run it.

## How the harnesses work

A harness is a test that runs every case of one corpus and compares the results with the expected
results. Each harness reads a baseline file that lists the cases that do not pass. A harness fails
when a case that is not in its baseline fails. If a case in a baseline starts to pass, remove it
from the baseline.

Before you add a case to a baseline, find the specification clause that supports the Exemel result.
Never make Exemel reject input that the specification accepts.

Most corpora are compressed archives in Git LFS under `crates/exemel_test_corpus/corpus/`. The tests
unpack them when they run. The OASIS corpus is the exception. Its license lets only OASIS
redistribute it, so the repository does not contain it.

Run
`crates/exemel_test_corpus/corpus/oasis/fetch.sh` to download it. A harness skips when its corpus is
not present. If `EXEMEL_REQUIRE_CORPUS=1` is set, a missing corpus fails the run.
Set `EXEMEL_REQUIRE_LIBXML2=1` too if the XPath comparison must run.
Without this flag, the runner skips all XPath comparisons if it cannot load libxml2.

Each harness runs with `cargo test -p exemel --all-features` and the target and filter in the table.
If you set the variable in the last column to `1`, the harness writes its current failures to the
baseline. All baselines are under `crates/exemel/tests/`.

The external corpus runners use separate `*_conformance` test binaries. Normal full test runs still
include them. `gamma.toml` excludes these binaries from mutation testing. The normal component
binaries keep focused regression tests and the small curated XPath, XSLT, and C14N suites.

`reader_conformance` requires the `std` feature. It uses the public byte-input adapter to check
production decoding and resolve external entities relative to each case's file.

Large default-limit, headroom, and scaling regressions use the `xpath_stress`, `xslt_stress`, and
`xsd_stress` binaries. Ordinary full test runs include them. Gamma excludes these binaries, but
compact security, work-charging, and error-propagation tests remain in the normal component suites.

| Harness | Target and filter | Baseline | Baseline variable |
|---|---|---|---|
| xmlconf well-formedness and parsed content | `--test reader_conformance conformance::` | `reader/data/conformance_expected_failures.txt` and `reader/data/conformance_output_expected_failures.txt` | `EXEMEL_CONFORMANCE_BLESS` |
| xmlconf DTD validation | `--test reader_conformance conformance::` | `reader/data/conformance_validation_expected_failures.txt` | `EXEMEL_VALIDATION_BLESS` |
| XSTS | `--test xsd_conformance conformance::` | `xsd/data/conformance_expected_failures.txt` | `EXEMEL_XSTS_BLESS` |
| Curated XPath | `--test xpath conformance::` | `xpath/data/conformance_expected_failures.txt` | `EXEMEL_CONFORMANCE_BLESS` |
| libxml2 XPath | `--test xpath_conformance conformance_libxml2::` | `xpath/data/conformance_libxml2_expected_failures.txt` | `EXEMEL_LIBXML2_XPATH_BLESS` |
| Curated XSLT | `--test xslt conformance::` | `xslt/data/conformance_expected_failures.txt` | `EXEMEL_CONFORMANCE_BLESS` |
| OASIS XSLT | `--test xslt_conformance conformance_oasis::` | `xslt/data/conformance_oasis_expected_failures.txt` | None. [Edit it by hand.](#case-level-evidence) |
| W3C C14N | `--test c14n conformance::` | `c14n/data/conformance_expected_failures.txt` | `EXEMEL_CONFORMANCE_BLESS` |
| libxml2 C14N | `--test c14n_conformance conformance_libxml2::` | `c14n/data/conformance_libxml2_expected_failures.txt` | `EXEMEL_LIBXML2_C14N_BLESS` |
| merlin | `--test dsig_conformance conformance_merlin::` | `dsig/data/conformance_merlin_expected_failures.txt` | `EXEMEL_MERLIN_BLESS` |
| SchXslt | `--test schematron_conformance conformance_schxslt::` | `schematron/data/conformance_schxslt_expected_failures.txt` | `EXEMEL_SCHXSLT_BLESS` |

---

## XML reader

The reader passes all 2,240 xmlconf cases that the harness runs. The harness skips 345 cases. XML
1.0 does not require a processor to report the `error` cases, so the harness skips them. It also
skips the cases that do not apply to the fifth edition of XML 1.0. The validating reader gives the
correct verdict for all 2,240 cases.

A second harness compares the parsed content with the canonical `OUTPUT` files of xmlconf. It runs
the 424 well-formed cases that have such a file. It finds errors in the parsed content that a pass
or fail verdict does not show. All 424 cases match. The expected output of three cases contains a
processing instruction from the DTD, so this harness turns on
`ReaderOptions::with_dtd_processing_instructions`.

---

## XSD

All 80,832 XSTS validity verdicts that the harness compares match. The harness leaves these XSTS
cases out of the comparison:

- Tests that XSTS marks `indeterminate`.
- Tests for an XSD version or an optional feature that Exemel does not implement.
- 18 `Regex_w3c` instance tests. They expect the Unicode character categories of about 2004, and
  Exemel uses the current Unicode database.
- 35 test groups and 1 schema test. In each, the expected verdict contradicts the specification, the
  corpus contradicts itself, or the XML Schema working group left the verdict open.

`UNICODE_REGEX_DIVERGENCES`, `DOCUMENTED_DIVERGENCES` and `SCHEMA_ONLY_DIVERGENCES` in
`crates/exemel/tests/xsd/conformance.rs` list each excluded case with its reason.

---

## XPath 1.0

W3C publishes no conformance suite for XPath 1.0. Exemel uses two corpora. A curated in-repo suite
of 49 expressions tests the syntax and the function library against one fixture document
(`crates/exemel/tests/xpath/conformance.rs`). A differential suite compares Exemel with the results
that libxml2 stores in its own test corpus (`crates/exemel/tests/xpath/conformance_libxml2.rs`). The
OASIS XSLT corpus also runs many XPath expressions.

The libxml2 XPath baseline pairs each case with the expected Exemel value or error stage.
When you update the baseline, review the outcomes as well as the case names.

All 22 differences from libxml2 come from libxml2 behavior that XPath 1.0 does not allow. Two rules
explain them. XPath 1.0 §3.7 gives the `Number` token no exponent, so Exemel rejects `e` notation
that libxml2 accepts as an extension. XPath 1.0 §4.2 requires `string()` to write a number in
decimal form. libxml2 writes very large and very small numbers in scientific notation, for example
`1e-51`.

| Test case | Reason | Disposition |
|---|---|---|
| `expr/base::-0.000…001` (50 zeros after the point) | §4.2 decimal output | WontFix |
| `expr/base::0.000…001` (50 zeros after the point) | §4.2 decimal output | WontFix |
| `expr/base::1e-18446744073709551616` | §3.7 exponent input | WontFix |
| `expr/base::1e-2147483649` | §3.7 exponent input | WontFix |
| `expr/base::1e-4294967296` | §3.7 exponent input | WontFix |
| `expr/base::1e-9223372036854775809` | §3.7 exponent input | WontFix |
| `expr/base::1e18446744073709551616` | §3.7 exponent input | WontFix |
| `expr/base::1e2147483648` | §3.7 exponent input | WontFix |
| `expr/base::1e4294967296` | §3.7 exponent input | WontFix |
| `expr/base::1e9223372036854775808` | §3.7 exponent input | WontFix |
| `expr/floats::-12345678901234567890` | §4.2 decimal output | WontFix |
| `expr/floats::1.23e-3` | §3.7 exponent input | WontFix |
| `expr/floats::1.23e3` | §3.7 exponent input | WontFix |
| `expr/floats::12345678901234567890` | §4.2 decimal output | WontFix |
| `expr/functions::ceiling(-100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/functions::ceiling(100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/functions::floor(-100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/functions::floor(100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/functions::round(-100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/functions::round(100000000000000000000)` | §4.2 decimal output | WontFix |
| `expr/strings::string(-12345678901234567890)` | §4.2 decimal output | WontFix |
| `expr/strings::string(12345678901234567890)` | §4.2 decimal output | WontFix |

---

## XSLT 1.0

The XSLT results come from the full OASIS XSLT/XPath Conformance Test Suite, Committee Draft 04
(2005). They do not come from the small authored fixtures that test the harness itself. The fetch
receipt records the archive SHA-256
`66750e63994c3a07252d8a6555e82e5ce5127d1942005bcc8314c7d736bd7bd5`. The harness,
`crates/exemel/tests/xslt/conformance_oasis.rs`, does not change the installed corpus.

The catalog has 3,173 occurrences of 3,166 distinct case IDs. An occurrence is one catalog entry,
and some IDs occur more than once. Each occurrence has a reference, which is the expected output
that the corpus stores for it. The harness runs 3,158 occurrences. Of these, 3,145 pass and 13 are
[blocked](#blocked-cases). Another 15 occurrences are [skipped](#skipped-occurrences).

These results do not claim full XSLT conformance. A passing harness run shows only that the set of
blocked cases did not change. Release reports keep all 13 blocked cases and all 15 skips.

### Case-level evidence

The file
[`conformance_oasis_adjudication.json`](../tests/xslt/data/conformance_oasis_adjudication.json)
is the review record for the OASIS cases that need more than the corpus reference. It covers 196
case IDs and 126 occurrences that depend on an encoding other than UTF-8. For each case, it gives
the fixture hashes, the relevant specification sections, the finding, and any open questions. It
also lists every skipped occurrence.

Of the 196 case IDs, 194 pass and 2 are blocked. For 64 of the passing cases, the record names a
defect in Exemel or in the harness, and the fix. The other 130 pass against a reviewed reference.

Of the 126 encoding-dependent occurrences, 109 pass and 11 are blocked. The other 6 are skipped,
because the harness cannot decode their references. The `encoding_admission` entries give the
details for 46 of these occurrences. 35 of them pass, and 11 are blocked.

No case has a WontFix disposition, and no group of cases has a general exception. The OASIS harness
has no variable that rewrites its baseline. Remove an ID from the baseline only after a fix or a
reviewed reference for that case.

The recorded fixture hashes identify the installed bytes. They are not upstream hashes that someone
approved independently.

### Input files

The harness looks up each principal file by its exact catalog path first. A principal file is the
main stylesheet or the main source document of a case. If the exact path does not exist, the harness
uses a match that ignores letter case. This admits 16 cases whose file names differ only in letter
case. Twelve pass against their corpus references. Four pass reviewed comparisons, for lost Shift-JIS
text, text-output precedence, source whitespace, and permitted recovery from an invalid `xml:space`.

Principal stylesheets and sources reach `IoEventReader` as unchanged bytes. The harness does
not first make sure that they are valid UTF-8. Supplemental documents also go to `IoEventReader`,
with their file URI. Thus the Shift-JIS include in `Include__77515` passes. Separate copies for
fixture inspection use strict decoding.

The harness finds the encoding of a reference in three places. These are a UTF-16 byte-order mark,
the XML encoding declaration, and a top-level `xsl:output/@encoding` in the stylesheet. The harness
does not read the `xsl:output` of imported stylesheets. ISO-8859-1 and Windows-1252 stay separate,
and decoding never replaces a malformed character.

Some references are UTF-8 copies, even when the stylesheet names another encoding. The harness reads
them as UTF-8, but a UTF-16 byte-order mark takes precedence. This is a storage convention of the
corpus, not a general XML decoding rule. The comparison uses the Unicode output, not the serialized
bytes in each requested encoding.

The harness skips six references that it cannot decode. `output_output22` uses the unsupported
encoding EBCDIC-CP-IT. `BVTs_bvt024`, `Output__84374`, `Output__84428`, `Output__84429` and
`Sorting__77977` contain invalid UTF-8 under their declarations or output hints. The harness does
not guess a legacy code page to repair them. Focused tests cover both UTF-16 byte orders, legacy
encodings, malformed bytes, UTF-8 copies, and a full run with an intentionally wrong reference.

### Reviewed references

A reviewed reference replaces a corpus reference that is wrong, or that depends on a choice that
the specification leaves open. It compares exact URI strings, complete result trees, specific
errors, or guarded literal corrections. For some cases, the harness computes the expected result
from the source document. These source projections cover constructor, whitespace, sorting,
numbering, and HTML results. They keep significant text and cite the clause that controls the
result.

Some reviewed references have special sources:

- `Output__84025` uses the reference of the passing case `bvt005`, because their included AVT
  stylesheets are byte-identical.
- References for subnormal decimals come from binary64 values (IEEE 754 double-precision numbers).
- The corrected whitespace counts come from an independent count of 21 nodes, with CDATA merged into
  adjacent text and with inherited `xml:space`.
- `Import__91158` follows the exact redirect in its ASP file. The harness does not run ASP and does
  not contact the server that the file names.
- Source-derived HTML results replace two table references that contain only a byte-order mark.

Reviewed references settle 37 occurrences in four groups:

| Group | Occurrences | Required result |
|---|---:|---|
| Sorting | 16 | 14 complete outputs follow the [fallback collation](#implementation-choices). 2 invalid language tags in the catalog must fail. |
| Numbering and number formatting | 11 | Independent counts, format tokens, significant text, and guarded reference corrections give complete results. The invalid computed grouping separator must give its specific error. |
| Other references and HTML output | 8 | Source-derived trees and literal HTML keep Unicode, namespaces, attributes, and significant text. The named `oacute` entity matches its literal character. |
| Offline resources | 2 | `Import__91166` and `Variables_UseDocumentFnToReturnRootNode`, as described below. |

`Import__91166` refuses only its exact HTTPS binding. It does not load a local stylesheet with the
same base name. The case requires the specific error for an unavailable import. `xsltproc --nonet`
also fails to get the file, with exit code 5. This shows that the import is unavailable offline. It
does not show historical TLS or certificate behavior.

`Variables_UseDocumentFnToReturnRootNode` maps its exact Windows-share URI to the only supplied file
with that name, `Elements/xslt_element_NSShared.xml`. The comparison keeps the complete string value
of the source, with whitespace. The harness does no global search by base name and invents no
document content.

The humanoid numbering table derives all 39 rows from its source. It keeps alphabetic labels after
Z, dividers, tabs, and newlines. The damaged UTF-16 reference contains 780 malformed line-ending
triples. A byte replacement also adds doubled newlines, so the harness does not repair those bytes.

Three format tables each have two rows with 70-digit inputs of all nines. The expected value expands
the rounded binary64 value to its exact integer. It restores only the U+FFFD, U+1234, and per-mille
characters that the source proves were lost. All 34 rows stay in the comparison, with the other
numeric fields and the signs of infinity. libxslt gives a different large value and reports fallback
diagnostics for quote patterns. The expected results do not use that libxslt output.

The three legacy-character tests compare both fragment copies, the attributes, the Unicode text, and
the string conversions. Their one exact raw-output segment must occur once before the tree
comparison. The XML output method must write the CDATA sections that `cdata-section-elements` names,
and the HTML method must not. The literal HTML test also keeps all duplicate attributes that differ
only in case, computed values, raw script and style text, doctypes, and metadata labels. These
comparisons do not prove raw-byte output in every requested legacy encoding.

### Implementation choices

Where XSLT 1.0 leaves a behavior open, or where the corpus disagrees with current standards, Exemel
uses these rules. Reviewed references enforce each rule.

- Sort order. The default text collation compares lowercase Unicode code points. It keeps whitespace
  and punctuation in the sort keys. Ties under `case-order` reverse when the order is descending.
  Other ties keep document order, as XSLT §10 requires. Nineteen reviewed sorting references enforce
  this. Exemel claims no locale-specific collation.
- Sort language. A text sort rejects an invalid literal or computed `lang` value. A numeric sort
  ignores `lang`.
- Numbering. If no node matches the `from` pattern, the search for counted nodes has no lower bound.
  The official doubt for `Number__84687` records this ambiguity. The numbering projection states
  this rule and the XPath-axis reading for attribute contexts. When `xsl:number` groups digits, the
  `grouping-separator` must be one character.
- HTML output. The HTML method adds no optional indentation, because added whitespace can change
  inline or preformatted text. Only the XML method writes `cdata-section-elements` content as CDATA
  sections.
- Reserved namespace. Namespaces in XML 1.0 (Third Edition) §3 forbids a binding of a prefix other
  than `xml` to the XML namespace. Exemel rejects a stylesheet or a source with such a binding.
  Eleven cases expect this exact error. This applies the current edition. It does not claim that the
  2005 corpus used that edition.
- Recovery. XSLT §7.1.2 and §7.1.3 let a processor recover from an invalid computed element or
  attribute name instead of reporting an error. Exemel recovers as those clauses describe. Thirteen
  cases compare the complete result tree that remains.

### Compatibility with libxslt

Six number-formatting cases use the results of libxslt 1.1.45 with
libxml2 2.15.2. The runs used `xsltproc --nonet` on the unchanged stylesheets and sources from the
pinned archive. All recorded fixture hashes match, and all six runs succeed with no diagnostics. The
historical JDK 1.1 API documentation does not settle these edge cases. Agreement with libxslt is a
compatibility decision, not proof of historical JDK 1.1 behavior.

| Cases | libxslt result |
|---|---|
| `FormatNumber_DecimalFormatSameCharForDecimalAndGrpSep` | `<out>931!4857</out>`, not an execution error. A character that is both the decimal and the grouping separator acts as the decimal separator. Fractional placeholders continue across repeated separators. |
| `FormatNumber_DecimalFormatZeroDigit` | `<out>0000a</out>` |
| `FormatNumber_DecimalFormatZeroDigit1` | `<out>0000bcd</out>` |
| `FormatNumber_DecimalFormatZeroDigit2` | `<out>0000000000bcdefghij</out>` |
| `FormatNumber_FormatNumber_SemiColonDelimitsToWhitespace`, `FormatNumber_ValueOf_FormatNumberWithoutPositiveNumberFormatPattern` | `<test>123456</test>`, not an execution error. Both IDs use the same `#0;` fixture, although their descriptions differ. |

With `zero-digit="a"`, an ASCII `0` in the picture is a literal character, not a digit placeholder.
This agrees with localized pictures in XSLT §12.3. An independent probe with a negative value shows
that `#0;` suppresses the minus sign. Exemel adopts this empty negative subpattern, also with a
custom pattern separator. Nonempty negative subpatterns do not change. Regression tests cover
literal and dynamic pictures before and after cache admission, positive and negative values, zero,
and fractional precision.

`numberformat_numberformat25` is a Xalan case outside the 196 reviewed case IDs. It uses the same
expression as `FormatNumber_DecimalFormatSameCharForDecimalAndGrpSep`. Its corpus reference is
`<out>931</out>`. A separate libxslt run gives `<out>931!4857</out>`, so the same rule applies. The
evidence file records its hashes and output separately.

The harness compares the complete result trees of these seven cases. It also guards their format
expressions and `xsl:decimal-format` declarations. It does not accept arbitrary successful output.
The evidence file records the tool versions, raw output, exit codes, and diagnostics.

### Blocked cases

| Case IDs | Needed to unblock | Disposition |
|---|---|---|
| `Include__78295`, `Include__78296` | Authenticated copies of the missing included stylesheets `XSLT03021a.xsl` and `XSLT03014a.xsl`. | Blocked |
| `Output__78222`, `Output__78223`, `Output__78224`, `Output__78225`, `Output__78226`, `Output__78227`, `Output__78229`, `Output__84019`, `Output__84020`, `Output__84021`, `Output__84022` | Authenticated corrected bytes for the shared input `Output/iso-2022-jp.xml`. | Blocked |

The shared input is 10,202 bytes long. Its first invalid multibyte sequence is `2D 23`, at
zero-based byte offsets 76 and 77. Exemel, libxml2, and five Python ISO-2022-JP codecs reject these
bytes. The `jezhiggins/arabica` and `veithen/ddom` mirrors contain the same bytes, with SHA-256
`60931ccd7d0196897fde3cbf094da12a0b0b126e9ddbc33f4933f7f87ac8a4b4`. No authenticated corrected input
is available.

The two included stylesheets are missing from the installed corpus and from the Include directories
of both mirrors. The corpus references do not show their content. Do not insert replacement
characters or invent the included stylesheets. Do not count these positive cases as passing negative
tests.

The 46 encoding-dependent occurrences in the `encoding_admission` entries also ran through libxslt 1.1.45 with
libxml2 2.15.2 and `LC_ALL=C.UTF-8`. The evidence file records the fixture hashes, output hashes,
exit codes, diagnostics, and open questions for each ID. These runs only diagnose failures. They do
not prove locale-correct output, and they do not approve alternative results. libxslt can succeed
and also report unimplemented numbering options or recovery from a bad format string.

### Skipped occurrences

The harness skips 15 occurrences. They show limits of the harness or missing fixtures, not missing
library features.

| Reason | Occurrences |
|---|---:|
| Reference output encoding is invalid or unsupported | 6 |
| Principal data file is missing | 2 |
| Reference output file is missing | 1 |
| HTML or manual comparison is not implemented | 6 |

### Run the OASIS harness

This command prints the inventory and the verdicts, and writes a JSON report. It does not accept new
mismatches.

```sh
EXEMEL_REQUIRE_CORPUS=1 CARGO_BUILD_JOBS=2 RUSTFLAGS='' \
  EXEMEL_OASIS_REPORT="$PWD/oasis-report.json" \
  cargo test -p exemel --all-features --test xslt_conformance conformance_oasis:: -- --nocapture
```

---

## XML Signature

The merlin-xmldsig-twenty-three vectors contain 16 signatures. The harness,
`crates/exemel/tests/dsig/conformance_merlin.rs`, runs 14 of them and skips two. Exemel processes
all 14 cases, and every in-document `Reference` digest matches.

Exemel does not fetch the target of an external `Reference` URI. This prevents requests to locations
that the caller did not approve. `Verification::external_references_unresolved()` reports such a
reference, and Exemel still verifies the other references of the signature. The harness skips the
two `signature-external-*` cases, because their results depend on the external targets.

The harness proves less than these counts suggest. It supplies real SHA-1 and real HMAC-SHA1 with
the merlin key `secret`. It accepts every DSA and RSA signature value and does not verify it. A
verification of these values tests RustCrypto, not Exemel. Thus the harness fully verifies only the
two HMAC cases. It reports the other 12 cases as "partially checked". Their reference digests must
match, but the harness does not verify their signature values. Some of them also contain an
external reference URI. `references_valid()` is true for a reference that Exemel did not fetch.

`signature-enveloping-hmac-sha1-40.xml` declares `<HMACOutputLength>80</HMACOutputLength>`,
although its file name says 40. This parameter truncates the HMAC to its leftmost 80 bits. XML-DSig
Core 1.1 §4.4.2 deems a signature invalid when the length is below the larger of half the hash
length and 80 bits. 80 bits meets that limit for SHA-1. Thus Exemel accepts the case, and the
harness compares the leftmost 80 bits of the HMAC.

`signature.xml` uses the full set of transforms over node-set canonicalization
(`CanonicalizationEngine::canonicalize_subset`):

- Same-document bare-name, null, and `xpointer()` references, with correct comment handling.
- The enveloped-signature and base64 transforms.
- The XPath filter transform, with the `here()` function.
- Canonical XML with and without comments.
- The XSLT transform (§6.6.5), behind the non-default `dsig-xslt` Cargo feature.

---

## ISO Schematron

The corpus is the SchXslt conformance testsuite by David Maus, under the MIT license
(<https://github.com/rkottmann/schxslt-testsuite>). It is stored compressed under
`crates/exemel_test_corpus/corpus/schxslt/`, and its README records the source. Its 27 testcases
cover ISO Schematron 2016 features. These include rule context matching, `let` order and scope,
abstract patterns and rules, `include` and `extends`, phases, and SVRL message content.

The harness, `crates/exemel/tests/schematron/conformance_schxslt.rs`, compiles each schema and
validates the primary document. It makes sure that "any assertion fired" matches `expectValid`. It
then evaluates each `<expectation>` predicate against the SVRL report that
`ValidationReport::to_svrl` produces.

25 testcases pass. The passing testcases use these features:

- Nested and recursive `include`, and external `<extends href>`.
- Global pattern `<let>`.
- `<name @path>`, `<pattern @documents>`, and `<property>`.
- Diagnostic IDs and `xml:lang`.
- Element-content `<let>`, as a result-tree fragment (§5.4.5 clause 2).
- `document()`, with base-URI fixup across `include` and `extends` (§6.6).

For each validation, Exemel adds the element-content `<let>` fragments and the `document()` targets
to a mutable copy of the source document. Thus a node-set can contain nodes from more than one
document.

Pattern-level `<let>` scope follows §5.4.5 clause 1. A pattern `<let>` is global, so a later pattern
can use a variable that an earlier pattern declared (`let-pattern-global`). A pattern that declares
the same name again sees its own binding. The tests `pattern_lets_are_visible_to_later_patterns` and
`pattern_lets_are_scoped_to_their_own_pattern` in `crates/exemel/tests/schematron/variables.rs`
cover both rules.

| Test case | Reason | Disposition |
|---|---|---|
| `svrl-name-path` | The document has no attributes, so `<name path="@attribute"/>` selects nothing, and Exemel writes an empty name. The expected `value` cannot occur. No `@attribute` exists, and `name()` of an attribute gives its name, not its value. | WontFix |
| `svrl-value-of` | ISO Schematron §5.4.14 evaluates `sch:value-of/@select` with the node that the rule matched as the context. The rule `context="/element"` matches `<element>`, so `select="element"` looks for a child named `element`. There is none, so the result is empty, and `select="."` correctly gives `Text content`. The test expects `Text content` from `select="element"`, which needs the document root as the context. That contradicts §5.4.14 and the sibling test `svrl-name-context`, which passes and shows that the context node is `<element>`. | WontFix |

---

## Rejected test sources

Exemel evaluated two more test sources and rejected both. An oracle is the source of the expected
result for a test. Each rejected source gives weaker oracles than the current harnesses.

### A runtime differential against libxslt or Saxon

The OASIS harness uses the corpus references and case-specific reviewed references. The evidence
file records defects both in Exemel and in the stored references. Agreement with another processor
can support a finding, but it cannot settle an ambiguity in the specification. The harness has no
runtime dependency on another processor.

### A full import of the libxml2 and expat regression corpora

These suites encode the historical bug fixes of those projects, not normative requirements. W3C
xmlconf covers the normative reader requirements at 2,240 / 2,240. The other value of a
regression corpus is to find crashes and hangs on hostile input. The Bolero property tests in each
crate cover that, and they also support longer coverage-guided runs.

The byte-level test `reader_byte_entry_points_never_panic` sends arbitrary non-UTF-8 input to the
encoding detector and the raw scanner. Arbitrary input can find a new bug, such as an infinite
loop. A fixed corpus finds a bug only if another project found it first. The edge-case tests in
`crates/exemel/tests/reader/` pin the specific constructs that matter.
