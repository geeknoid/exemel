#!/usr/bin/env python3
"""Derive DSig reference vectors with libxml2 and OpenSSL, without Exemel."""

import argparse
import base64
import ctypes as c
import ctypes.util
import hashlib
import hmac
import json
import subprocess
import xml.etree.ElementTree as ET
from pathlib import Path


class XPathObject(c.Structure):
    _fields_ = [("kind", c.c_int), ("nodes", c.c_void_p)]


class Canonicalizer:
    def __init__(self):
        name = ctypes.util.find_library("xml2")
        if name is None:
            raise RuntimeError("libxml2 is required to derive the reference vectors")
        self.library = c.CDLL(name)
        signatures = {
            "xmlReadMemory": ([c.c_char_p, c.c_int, c.c_char_p, c.c_char_p, c.c_int], c.c_void_p),
            "xmlFreeDoc": ([c.c_void_p], None),
            "xmlXPathNewContext": ([c.c_void_p], c.c_void_p),
            "xmlXPathFreeContext": ([c.c_void_p], None),
            "xmlXPathEvalExpression": ([c.c_char_p, c.c_void_p], c.POINTER(XPathObject)),
            "xmlXPathFreeObject": ([c.POINTER(XPathObject)], None),
            "xmlC14NDocDumpMemory": (
                [c.c_void_p, c.c_void_p, c.c_int, c.c_void_p, c.c_int, c.POINTER(c.c_void_p)],
                c.c_int,
            ),
        }
        for symbol, (arguments, result) in signatures.items():
            function = getattr(self.library, symbol)
            function.argtypes = arguments
            function.restype = result
        self.free = c.CFUNCTYPE(None, c.c_void_p).in_dll(self.library, "xmlFree")
        self.version = c.c_char_p.in_dll(self.library, "xmlParserVersion").value.decode()

    def canonicalize(self, xml, mode, comments, selector=None):
        data = xml.encode()
        doc = self.library.xmlReadMemory(data, len(data), None, None, 2048)  # XML_PARSE_NONET
        if not doc:
            raise ValueError("libxml2 rejected the authored fixture")
        context = None
        selected = None
        output = c.c_void_p()
        try:
            nodes = None
            if selector is not None:
                context = self.library.xmlXPathNewContext(doc)
                if not context:
                    raise RuntimeError("libxml2 could not allocate an XPath context")
                selected = self.library.xmlXPathEvalExpression(selector.encode(), context)
                if not selected or selected.contents.kind != 1:
                    raise ValueError("fixture selector did not produce a node set")
                nodes = selected.contents.nodes
            length = self.library.xmlC14NDocDumpMemory(
                doc, nodes, mode, None, comments, c.byref(output)
            )
            if length < 0:
                raise ValueError("libxml2 canonicalization failed")
            return c.string_at(output, length)
        finally:
            if output:
                self.free(output)
            if selected:
                self.library.xmlXPathFreeObject(selected)
            if context:
                self.library.xmlXPathFreeContext(context)
            self.library.xmlFreeDoc(doc)


def openssl_digest(data, key=None):
    command = ["openssl", "dgst", "-sha1", "-binary"]
    if key is not None:
        command += ["-mac", "HMAC", "-macopt", f"hexkey:{key.hex()}"]
    return subprocess.run(command, input=data, capture_output=True, check=True).stdout


def xml_base64(text):
    value = text.translate({ord(character): None for character in " \t\r\n"})
    return base64.b64decode(value, validate=True)


def derive(xml_id=False):
    engine = Canonicalizer()
    ds = "http://www.w3.org/2000/09/xmldsig#"
    c14n = [
        ("http://www.w3.org/TR/2001/REC-xml-c14n-20010315", 0, False),
        ("http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments", 0, True),
        ("http://www.w3.org/2006/12/xml-c14n11", 2, False),
        ("http://www.w3.org/2006/12/xml-c14n11#WithComments", 2, True),
        ("http://www.w3.org/2001/10/xml-exc-c14n#", 1, False),
        ("http://www.w3.org/2001/10/xml-exc-c14n#WithComments", 1, True),
    ]
    payload = (
        '<?before control?><root xmlns="urn:root" xmlns:p="urn:item" '
        'xml:lang="en" xml:base="https://example.test/a/">'
        '<p:item Id="i" xml:base="../b/">A &amp; B<!--excluded--></p:item>'
        '</root><?after control?>'
    )
    if xml_id:
        payload = payload.replace('xml:lang="en"', 'xml:id="ancestor" xml:lang="en"', 1)
    target = '//*[@Id="i"]'
    subtree = f"({target}//. | {target}//@* | {target}//namespace::*)[not(self::comment())]"
    whole = "(//. | //@* | //namespace::*)[not(self::comment())]"
    key = b"public DSig reference vector key"
    cases = []
    for uri, mode, comments in c14n:
        references = []
        fragments = []
        for reference_uri, selector in [("", whole), ("#i", subtree)]:
            canonical = engine.canonicalize(payload, mode, comments, selector)
            digest = openssl_digest(canonical)
            assert digest == hashlib.sha1(canonical).digest()
            references.append({
                "uri": reference_uri, "canonical": canonical.decode(),
                "digest": base64.b64encode(digest).decode(),
            })
            fragments.append(
                f'<ds:Reference URI="{reference_uri}"><ds:Transforms>'
                f'<ds:Transform Algorithm="{uri}"></ds:Transform></ds:Transforms>'
                f'<ds:DigestMethod Algorithm="{ds}sha1"></ds:DigestMethod>'
                f'<ds:DigestValue>{references[-1]["digest"]}</ds:DigestValue></ds:Reference>'
            )
        info = (
            f'<ds:SignedInfo xmlns:ds="{ds}">'
            f'<ds:CanonicalizationMethod Algorithm="{uri}"></ds:CanonicalizationMethod>'
            f'<ds:SignatureMethod Algorithm="{ds}hmac-sha1"></ds:SignatureMethod>'
            f'{"".join(fragments)}</ds:SignedInfo>'
        )
        canonical_info = engine.canonicalize(info, mode, comments)
        signature = base64.b64encode(openssl_digest(canonical_info, key)).decode()
        xml = (
            f'<ds:Signature xmlns:ds="{ds}">{info}'
            f'<ds:SignatureValue>{signature}</ds:SignatureValue></ds:Signature>'
        )
        cases.append({
            "method": uri, "payload": payload, "key": key.decode(),
            "references": references, "signed_info": canonical_info.decode(),
            "signature": signature, "xml": xml,
        })
    return {
        "provenance": {
            "source": "Authored fixtures; XML Signature 1.1 and the three canonicalization specifications.",
            "canonicalizer": f"libxml2 {engine.version}",
            "cryptography": subprocess.check_output(["openssl", "version"], text=True).strip(),
            "command": (
                "python3 crates/exemel/tests/dsig/support/vectors.py "
                + ("--xml-id " if xml_id else "")
                + "--check crates/exemel/tests/dsig/data/"
                + ("event_xml_id_vectors.json" if xml_id else "event_vectors.json")
            ),
            "scope": "Six C14N modes, whole document and inherited-context subtree, SHA-1/HMAC-SHA1 public test key.",
        },
        "cases": cases,
    }


def derive_merlin(root):
    engine = Canonicalizer()
    ns = "http://www.w3.org/2000/09/xmldsig#"
    prefix = "{" + ns + "}"
    cases = []
    for name in (
        "signature-enveloping-hmac-sha1.xml",
        "signature-enveloping-hmac-sha1-40.xml",
    ):
        data = (root / name).read_bytes()
        xml = data.decode("utf-8")
        tree = ET.fromstring(data)
        info = tree.find(prefix + "SignedInfo")
        method = info.find(prefix + "SignatureMethod")
        reference = info.find(prefix + "Reference")
        if (
            method.attrib["Algorithm"] != ns + "hmac-sha1"
            or info.find(prefix + "CanonicalizationMethod").attrib["Algorithm"]
            != "http://www.w3.org/TR/2001/REC-xml-c14n-20010315"
            or reference.attrib["URI"] != "#object"
            or reference.find(prefix + "DigestMethod").attrib["Algorithm"] != ns + "sha1"
            or reference.find(prefix + "Transforms") is not None
            or len(info.findall(prefix + "Reference")) != 1
        ):
            raise ValueError(f"unsupported independent Merlin oracle shape: {name}")
        length = method.find(prefix + "HMACOutputLength")
        if len(method) != int(length is not None):
            raise ValueError(f"unsupported signature-method parameters: {name}")
        bits = 160 if length is None else int(length.text.strip())
        if bits <= 0 or bits > 160 or bits % 8:
            raise ValueError(f"unsupported declared HMAC output length: {bits}")
        info_root = f"/*[namespace-uri()='{ns}' and local-name()='Signature']/*[local-name()='SignedInfo']"
        object_root = "//*[@Id='object']"

        def selection(node):
            return f"({node}//. | {node}//@* | {node}//namespace::*)[not(self::comment())]"

        canonical_info = engine.canonicalize(xml, 0, False, selection(info_root))
        canonical_object = engine.canonicalize(xml, 0, False, selection(object_root))
        digest = openssl_digest(canonical_object)
        declared_digest = xml_base64(reference.find(prefix + "DigestValue").text)
        signature = openssl_digest(canonical_info, b"secret")[:bits // 8]
        supplied = xml_base64(tree.find(prefix + "SignatureValue").text)
        if not hmac.compare_digest(digest, declared_digest) or not hmac.compare_digest(signature, supplied):
            raise ValueError(f"independent digest/signature mismatch: {name}")
        cases.append({
            "case": name, "sha256": hashlib.sha256(data).hexdigest(),
            "canonical_reference": canonical_object.decode(),
            "canonical_signed_info": canonical_info.decode(),
            "digest": base64.b64encode(digest).decode(),
            "signature": base64.b64encode(signature).decode(),
            "declared_hmac_bits": bits, "expected_verdict": True,
        })
    return {
        "provenance": {
            "source": "xmlsec tests/merlin-xmldsig-twenty-three",
            "declared_upstream_commit": "a400a7a714ab26f0cac99c57e008c03f16e2b22f",
            "canonicalizer": f"libxml2 {engine.version}",
            "cryptography": subprocess.check_output(["openssl", "version"], text=True).strip(),
            "scope": "Two upstream HMAC cases only; output length follows the declared method parameter.",
            "review_status": "candidate",
        },
        "cases": cases,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--check", type=Path)
    parser.add_argument("--merlin-corpus", type=Path,
                        help="derive two Merlin HMAC cases instead of authored event vectors")
    parser.add_argument("--xml-id", action="store_true",
                        help="add an inherited xml:id to the authored event vectors")
    args = parser.parse_args()
    if args.merlin_corpus and args.xml_id:
        parser.error("--xml-id and --merlin-corpus select different fixtures")
    result = derive_merlin(args.merlin_corpus) if args.merlin_corpus else derive(args.xml_id)
    if args.check:
        existing = json.loads(args.check.read_text())
        if existing["cases"] != result["cases"]:
            raise ValueError("independent DSig vectors differ; do not rebaseline without review")
        print(json.dumps(result["provenance"], indent=2))
    else:
        with args.output.open("x") as file:
            json.dump(result, file, indent=2)
            file.write("\n")


if __name__ == "__main__":
    main()
