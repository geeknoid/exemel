# Test corpora

This directory contains the test corpora for the Exemel conformance harnesses. A corpus is a set of
test cases from a standards body or from another project. A harness is a test that runs every case
of one corpus. Each subdirectory holds one corpus, and its `README.md` gives the source, the pinned
version, and the license.

## Storage

Each third-party corpus is one compressed archive, `<suite>/<suite>.tar.zst`. Git LFS stores the
archives (see [`.gitattributes`](../../../.gitattributes)). XML test data compresses well. For
example, the W3C XSD test suite is 221 MB unpacked and 2.7 MB as an archive.

The [`exemel_test_corpus`](..) helper crate unpacks an archive when a test first needs it. A harness
calls `exemel_test_corpus::ensure(Suite::…)`. This function unpacks the archive into
`<suite>/unpacked-sha256-<digest>/`, where `<digest>` is the SHA-256 hash of the archive. Git
ignores these directories. Later runs use the same directory until the archive changes. The build
does not unpack anything, and the tests need no network access for the archived corpora.

If a corpus is not present, `ensure` returns `None` and the harness skips. If the environment
variable `EXEMEL_REQUIRE_CORPUS` has a value other than `0`, a missing corpus fails the run.

If an archive is a small text file that starts with `version https://git-lfs.github.com/spec/v1`,
Git LFS did not download it. Run `git lfs pull` to get the archive.

## Update a corpus

1. Download the corpus into a local directory. The README of the corpus gives the pinned source.
2. Pack the directory into the archive:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <raw-dir> crates/exemel_test_corpus/corpus/<suite>/<suite>.tar.zst <suite>
   ```

3. Change the pinned version in the README of the corpus.

## Corpora

| Directory | Corpus | Storage | License |
|---|---|---|---|
| [`xmlconf/`](xmlconf) | W3C XML Conformance Test Suite | Archive in Git LFS | W3C Test Suite License |
| [`xsdtests/`](xsdtests) | W3C XML Schema (XSD) Test Suite | Archive in Git LFS | W3C Test Suite License |
| [`libxml2/`](libxml2) | libxml2 XPath and Canonical XML tests | Archive in Git LFS | MIT |
| [`merlin/`](merlin) | merlin-xmldsig-twenty-three XML Signature vectors | Archive in Git LFS | W3C, through xmlsec |
| [`schxslt/`](schxslt) | SchXslt ISO Schematron test suite | Archive in Git LFS | MIT |
| [`c14n/`](c14n) | Canonical XML examples from the W3C Recommendation | Plain files | W3C Document License |
| [`general/`](general) | Sample XML documents written for Exemel | Plain files | Exemel |
| [`oasis/`](oasis) | OASIS XSLT/XPath Conformance Test Suite | Downloaded, not in the repository | OASIS |

The OASIS corpus is not in the repository. Its contribution licenses let only OASIS redistribute
it. A copy in this repository is a redistribution without a license.
[`oasis/fetch.sh`](oasis/fetch.sh) downloads it, and the OASIS harness skips when it is not present.
See [`oasis/README.md`](oasis/README.md).
