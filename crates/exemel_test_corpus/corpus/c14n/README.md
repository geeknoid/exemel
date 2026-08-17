# Canonical XML examples

The cases in [`cases/`](./cases) are the examples from §3 of the W3C Canonical XML 1.0
Recommendation. The harness `crates/exemel/tests/c14n/conformance.rs` uses them to test the `c14n`
module of Exemel against the specification.

- Source: Canonical XML Version 1.0, W3C Recommendation 15 March 2001, §3 (Examples).
  <https://www.w3.org/TR/2001/REC-xml-c14n-20010315/>
- Copyright © 2001 W3C® (MIT, ERCIM, Keio). Reproduced under the W3C Document License,
  <https://www.w3.org/Consortium/Legal/2015/doc-license>.

Each case has an input document (`<name>.in.xml`) and the exact expected canonical form
(`<name>.out`). The expected outputs are copied without change from the Recommendation. Do not edit
them. For each case, `cases/manifest.tsv` gives the input file, the canonicalization mode, and
whether the output includes comments.

| Case | Section | Topic |
|---|---|---|
| `ex31u` | 3.1 | Processing instructions and comments outside the document element, without comments |
| `ex31c` | 3.1 | The same input, with comments |
| `ex32` | 3.2 | Whitespace in document content |
| `ex33` | 3.3 | Start and end tags, namespace order, and attribute order |
| `ex34` | 3.4 | Character modifications and character references |

The baseline of cases that do not pass is
`crates/exemel/tests/c14n/data/conformance_expected_failures.txt`. It is empty.
