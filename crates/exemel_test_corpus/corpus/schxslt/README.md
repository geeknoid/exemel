# SchXslt ISO Schematron test suite

This directory contains a compressed copy of the SchXslt conformance test suite by David Maus. The
Schematron harness `crates/exemel/tests/schematron/conformance_schxslt.rs` uses it.

- Author: David Maus
- Source: <https://github.com/rkottmann/schxslt-testsuite>, a separate copy of the test suite from
  <https://codeberg.org/SchXslt/schxslt>
- Pinned commit: `4b695a611d2d82506295ef86878b7072909575c0`
- License: MIT. The `LICENSE` file is in the archive.

## Contents

`schxslt.tar.zst` (Git LFS) unpacks to one top-level `schxslt/` directory. It contains the `LICENSE`
file and the `testsuite/` tree, with the catalog `testsuite.xml` and the test cases in
`tests/*.xml`. The Java driver is not included.

The baseline of cases that do not pass is
`crates/exemel/tests/schematron/data/conformance_schxslt_expected_failures.txt`.

## Update

1. Check out the new commit.
2. Pack the checkout:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <checkout> crates/exemel_test_corpus/corpus/schxslt/schxslt.tar.zst schxslt
   ```

3. Change the pinned commit in this file.
