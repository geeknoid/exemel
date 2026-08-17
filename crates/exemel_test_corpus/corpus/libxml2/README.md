# libxml2 XPath and Canonical XML tests

This directory contains a compressed copy of the XPath and Canonical XML (C14N) regression tests of
libxml2. Two harnesses use it:

- `crates/exemel/tests/xpath/conformance_libxml2.rs` compares XPath results.
- `crates/exemel/tests/c14n/conformance_libxml2.rs` compares canonical forms, also for document
  subsets.

- Source: <https://github.com/GNOME/libxml2>
- Pinned commit: `c8eaf2236ff16667970f96f3f01e119c99d38ab2`
- Contents: only `test/XPath`, `result/XPath`, `test/c14n`, `result/c14n`, and the top-level
  `Copyright` file.
- License: MIT. The `Copyright` file of libxml2 is in the archive.

## Contents

`libxml2.tar.zst` (Git LFS) unpacks to one top-level `libxml2/` directory. The expected results are
the result files of libxml2. Each harness keeps its baseline of cases that do not pass in the
`data/` directory next to it.

## Update

1. Make a sparse clone of the four directories above at the new commit.
2. Pack the clone:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <clone-root> crates/exemel_test_corpus/corpus/libxml2/libxml2.tar.zst libxml2
   ```

3. Change the pinned commit in this file.
