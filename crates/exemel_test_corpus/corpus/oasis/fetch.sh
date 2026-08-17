#!/usr/bin/env bash
# Fetch the OASIS XSLT/XPath Conformance Test Suite (Committee Draft "04", 2005) for the exemel
# XSLT conformance runner (crates/exemel/tests/xslt/conformance_oasis.rs).
#
# NOT vendored: the OASIS contribution licenses grant redistribution to OASIS only, without a public
# redistribution grant (see this directory's README.md), so the suite is fetched on demand into the
# git-ignored unpacked/ tree. The canonical OASIS download URL now 404s (the committee moved to
# groups.oasis-open.org); we pull the pinned Wayback capture and verify its checksum so the
# extracted bytes are reproducible.
#
# Usage:  crates/exemel_test_corpus/corpus/oasis/fetch.sh
set -euo pipefail

URL="https://web.archive.org/web/20051130031608if_/http://www.oasis-open.org:80/committees/download.php/12171/XSLT-testsuite-04.ZIP"
SHA256="66750e63994c3a07252d8a6555e82e5ce5127d1942005bcc8314c7d736bd7bd5"

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mkdir -p "$here/unpacked"
tmp="$(mktemp -d "$here/unpacked/.oasis-XXXXXXXX")"
trap 'rm -rf "$tmp"' EXIT
dest="$here/unpacked/oasis-${tmp##*.oasis-}"

echo "Downloading $URL"
curl --fail --silent --show-error --location \
    --connect-timeout 30 --max-time 300 \
    -o "$tmp/oasis.zip" "$URL"

echo "Verifying checksum"
echo "$SHA256  $tmp/oasis.zip" | sha256sum -c -

echo "Extracting into $dest"
mkdir "$tmp/tree"
unzip -q "$tmp/oasis.zip" -d "$tmp/tree"
test -f "$tmp/tree/testsuite/TESTS/catalog.xml"
mv -T -- "$tmp/tree" "$dest"
ln -s -- "${dest##*/}" "$tmp/current"
mv -Tf -- "$tmp/current" "$here/unpacked/current"

echo "Done. Fetched $(find "$dest" -type f | wc -l) files under $dest (git-ignored)."
echo "Catalog: $here/unpacked/current/testsuite/TESTS/catalog.xml"
echo "Now run:  cargo test -p exemel --all-features --test xslt conformance_oasis::"
