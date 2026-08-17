# W3C XML Conformance Test Suite

This directory contains a compressed copy of the W3C XML Conformance Test Suite. The reader
conformance tests use it. They are in the `reader::test_conformance` module in
`crates/exemel/src/reader/mod.rs`.

- Source: <https://www.w3.org/XML/Test/>, file `https://www.w3.org/XML/Test/xmlts20130923.tar.gz`
- Release: `xmlts20130923` (2013-09-23)
- SHA-256 of the file: `9b61db9f5dbffa545f4b8d78422167083a8568c59bd1129f94138f936cf6fc1f`
- License: W3C Test Suite License,
  <https://www.w3.org/Consortium/Legal/2008/04-testsuite-license.html>

The suite collects test cases from Sun Microsystems, OASIS, James Clark, Fuji Xerox, NIST, IBM, and
the University of Edinburgh. The archive keeps their copyright notices in the catalog files.

## Contents

`xmlconf.tar.zst` (Git LFS) unpacks to one top-level `xmlconf/` directory. It is an exact copy of
the suite. The W3C Test Suite License permits redistribution if the source, the copyright notice,
and the status stay with the files. It does not permit modified versions. Do not edit the files in
the archive. Keep data that is specific to Exemel, such as the baselines of cases that do not pass,
in `crates/exemel/tests/reader/data/`.

## Update

1. Download the file above.
2. Make sure that its SHA-256 hash matches the value above.
3. Unpack the file.
4. Pack the unpacked `xmlconf` directory:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <unpacked-xmlconf> crates/exemel_test_corpus/corpus/xmlconf/xmlconf.tar.zst xmlconf
   ```
