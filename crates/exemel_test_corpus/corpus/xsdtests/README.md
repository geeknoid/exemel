# W3C XML Schema (XSD) Test Suite

This directory contains a compressed copy of the W3C XML Schema Definition Language (XSD) Test
Suite, `w3c/xsdtests`. It has test cases for XSD 1.0 and XSD 1.1. Each case gives the XSD versions
that it applies to and the expected result. The XSD harness `crates/exemel/tests/xsd/conformance.rs`
uses it.

- Source: <https://github.com/w3c/xsdtests>
- Pinned commit: `7bc3365c652a322f3d762021b3879eb92dae7e30`
- SHA-256 of the source archive: `2aeff935632a3a13967fbe3d9a99a874de4bad7d9dde2987ac7adcc517b603ab`
  (`https://codeload.github.com/w3c/xsdtests/tar.gz/7bc3365c652a322f3d762021b3879eb92dae7e30`)
- License: W3C Test Suite License, <https://www.w3.org/Consortium/Legal/2008/04-testsuite-license.html>.
  See `00COPYRIGHT` in the archive.

## Contents

`xsdtests.tar.zst` (Git LFS) unpacks to one top-level `xsdtests/` directory. It is an exact copy of
the pinned commit, 221 MB unpacked and 2.7 MB as an archive. The harness reads the `suite.xml` and
`*.testSet` catalog files of the suite. It keeps data that is specific to Exemel, such as the
baseline of cases that do not pass, in `crates/exemel/tests/xsd/data/`.

## Update

1. Download the source archive for the new commit.
2. Make sure that its SHA-256 hash matches the value that you record.
3. Unpack the archive.
4. Pack the unpacked `xsdtests` directory:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <unpacked-xsdtests> crates/exemel_test_corpus/corpus/xsdtests/xsdtests.tar.zst xsdtests
   ```

5. Change the pinned commit and the SHA-256 value in this file.
