# merlin-xmldsig-twenty-three XML Signature vectors

This directory contains a compressed copy of the merlin-xmldsig-twenty-three interoperability
vectors. These are the W3C sample signatures for XML Signature. The harness
`crates/exemel/tests/dsig/conformance_merlin.rs` uses them.

- Source: the copy in xmlsec, <https://github.com/lsh123/xmlsec>, directory
  `tests/merlin-xmldsig-twenty-three`.
- Pinned commit: `a400a7a714ab26f0cac99c57e008c03f16e2b22f`
- Specification: W3C XML Signature, <https://www.w3.org/TR/2002/REC-xmldsig-core-20020212/>
- License: the vectors are the W3C sample signatures, and xmlsec has the MIT license. See
  `Readme.txt` in the archive.

## Contents

`merlin.tar.zst` (Git LFS) unpacks to one top-level `merlin/` directory. It contains the signatures,
their `.tmpl` templates, and the `certs/` directory that the vectors use.

## What the harness tests

The harness supplies real SHA-1 and real HMAC-SHA1 with the merlin key `secret`. It makes sure that
every reference digest matches, except for external references. It also fully verifies the
HMAC-SHA1 signatures in `signature-enveloping-hmac-sha1.xml` and
`signature-enveloping-hmac-sha1-40.xml`. It accepts every RSA and DSA signature value without
verification, so it reports those cases as partially checked. It skips the `signature-external-*`
cases, because Exemel does not fetch external references.

`signature-enveloping-hmac-sha1-40.xml` declares an `HMACOutputLength` of 80 bits, although its file
name says 40. The harness compares the leftmost 80 bits of the HMAC.

The baseline of cases that do not pass is
`crates/exemel/tests/dsig/data/conformance_merlin_expected_failures.txt`.

## HMAC reference values

The script `crates/exemel/tests/dsig/support/vectors.py` computes the two HMAC results with libxml2
and OpenSSL, without Exemel. It uses the declared output length. It needs Python 3, the libxml2
shared library, and the `openssl` command. To compare its results with the recorded values, run this
command from the repository root. Replace `<unpacked>` with the `unpacked-sha256-<digest>`
directory of this corpus.

```sh
python3 crates/exemel/tests/dsig/support/vectors.py --merlin-corpus <unpacked>/merlin --check crates/exemel/tests/dsig/data/merlin_hmac_oracle.json
```

## Update

1. Make a sparse checkout of `tests/merlin-xmldsig-twenty-three` at the new xmlsec commit.
2. Pack the checkout:

   ```sh
   cargo run -p exemel_test_corpus --bin pack -- <checkout> crates/exemel_test_corpus/corpus/merlin/merlin.tar.zst merlin
   ```

3. Change the pinned commit in this file.
