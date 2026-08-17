# OASIS XSLT/XPath Conformance Test Suite

The OASIS XSLT/XPath Conformance Test Suite is Committee Draft 04 from 2005. It contains the Xalan
and Microsoft submissions, with 3,173 catalog entries. The XSLT harness
`crates/exemel/tests/xslt/conformance_oasis.rs` uses it.

This corpus is not in the repository. [`fetch.sh`](fetch.sh) downloads it into the `unpacked/`
directory, which Git ignores. The harness calls `exemel_test_corpus::ensure(Suite::Oasis)` and skips
when the corpus is not present.

## License

The contribution agreements of the suite give redistribution rights to OASIS only. For example, the
Microsoft contribution (`.../MSFT_Conformance_Tests/MustReadMe.txt`) gives OASIS a
"non-transferable and non-sublicenseable, nonexclusive, world-wide, royalty free license … to copy,
publish and distribute the Materials". It also states that distribution "will be governed by OASIS
Policy on Intellectual Property Rights". The suite has no public redistribution grant like the MIT
and W3C Test Suite licenses of the other corpora.

Thus a copy in this repository is a redistribution without a license. A download from the
source for local or CI use is not a redistribution, so `fetch.sh` downloads the suite. Compression
does not change this, because the problem is the copy, not its size.

## Download the suite

The original OASIS URL does not work, so `fetch.sh` uses a pinned capture from the Wayback Machine:

- Source: `https://web.archive.org/web/20051130031608if_/http://www.oasis-open.org:80/committees/download.php/12171/XSLT-testsuite-04.ZIP`
- SHA-256: `66750e63994c3a07252d8a6555e82e5ce5127d1942005bcc8314c7d736bd7bd5`

The script needs Bash, `curl`, `sha256sum`, `unzip`, and GNU `mv` with the `-T` option. From the
repository root, download the suite and run the harness:

```sh
crates/exemel_test_corpus/corpus/oasis/fetch.sh
cargo test -p exemel --all-features --test xslt conformance_oasis::
```

`fetch.sh` does these steps:

1. It downloads the pinned ZIP file and makes sure that its SHA-256 hash matches.
2. It unpacks the ZIP file into a temporary directory.
3. If the catalog exists, it moves the tree to a new `unpacked/oasis-*` directory.
4. It points the `unpacked/current` symbolic link to the new directory, in one rename.

The catalog path is `unpacked/current/testsuite/TESTS/catalog.xml`. A failed download or unpack does
not change the current suite. A test run resolves the link once and uses that directory until the
run ends.

The script does not delete older `unpacked/oasis-*` directories. Delete an old directory only when
no test run uses it.
