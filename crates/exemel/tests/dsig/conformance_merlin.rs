#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::case_sensitive_file_extension_comparisons,
    reason = "conformance test harness"
)]
//! W3C XML Signature "merlin-xmldsig-twenty-three" interop conformance runner.
//!
//! `exemel-dsig` does the XML side (parse, canonicalize, dereference references, run the
//! transform chain, recompute digests) through caller-answered cryptographic requests.
//! This runner supplies real cryptographic verification for:
//!
//! * SHA-1 reference digests,
//! * HMAC-SHA1 signatures (full and 80-bit truncated with the merlin key `"secret"`),
//! * RSASSA-PKCS1-v1_5 SHA-1 signatures (from `<RSAKeyValue>`), and
//! * DSA-SHA1 signatures (from `<DSAKeyValue>` and X.509 DER certificates, inline or from the
//!   Merlin `certs/` fixture directory).
//!
//! Unknown signature or digest algorithm URIs are always rejected. External references
//! (`signature-external-*`) are skipped — exemel intentionally does not dereference external
//! Reference URIs.
//!
//! Corpus is fetched (git-ignored):
//!
//! ```text
//! (vendored, compressed, under crates/exemel_test_corpus/corpus/merlin/ — see its README)
//! cargo test -p exemel --all-features --test dsig_conformance conformance_merlin::
//! ```
//!
//! Blessed baseline: `tests/dsig/data/conformance_merlin_expected_failures.txt`
//! (re-bless with `EXEMEL_MERLIN_BLESS=1`).

use crate::dsig_crypto::{CryptoProvider, DSIG_NS, verify_first};
use crate::dsig_real_crypto::{
    DIGEST_SHA1, DsaPublicKey, RsaPublicKey, SIGNATURE_DSA_SHA1, SIGNATURE_HMAC_SHA1,
    SIGNATURE_RSA_SHA1, X509CertInfo, parse_x509_der,
};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use exemel::dom::NodeRef;
use exemel::dom::{Document, NodeHandle};
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::{Suite, ensure};
use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const MERLIN_HMAC_KEY: &[u8] = b"secret";

fn sha1(data: &[u8]) -> Vec<u8> {
    Sha1::digest(data).to_vec()
}

fn decode_b64_whitespace(text: &str) -> Option<Vec<u8>> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(compact).ok()
}

fn child_text(doc: &Document, parent: NodeHandle, local: &str) -> Option<String> {
    doc.cursor_children(parent)
        .find(|&n| doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some(local))
        .map(|n| doc.string_value(n).into_owned())
}

fn first_signature_node(doc: &Document) -> Option<NodeHandle> {
    doc.cursor_descendants(doc.root_handle().as_node())
        .find(|&node| {
            doc.namespace_uri(node) == Some(DSIG_NS) && doc.local_name(node) == Some("Signature")
        })
}

fn load_merlin_certs(certs_dir: &Path) -> Vec<(String, X509CertInfo)> {
    let Ok(entries) = fs::read_dir(certs_dir) else {
        return Vec::new();
    };
    let mut certs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".der") {
            continue;
        }
        if let Ok(bytes) = fs::read(entry.path())
            && let Some(info) = parse_x509_der(&bytes)
        {
            certs.push((name, info));
        }
    }
    certs
}

fn extract_cn_from_dn(dn: &str) -> Option<&str> {
    dn.split(',')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("CN="))
}

#[derive(Clone, Debug)]
enum MerlinKey {
    Hmac,
    Rsa(RsaPublicKey),
    Dsa(DsaPublicKey),
}

/// Real cryptographic provider for the Merlin XMLDSIG corpus.
///
/// Verifies SHA-1 digests, HMAC-SHA1 (full or truncated), RSASSA-PKCS1-v1_5 SHA-1, and DSA-SHA1.
/// Never returns `true` for unverified or unsupported algorithms.
struct MerlinCrypto {
    key: MerlinKey,
}

impl MerlinCrypto {
    fn from_document(doc: &Document, certs: &[(String, X509CertInfo)]) -> Option<Self> {
        let sig = first_signature_node(doc)?;
        let signed_info = doc.cursor_children(sig).find(|&n| {
            doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("SignedInfo")
        })?;
        let method = doc.cursor_children(signed_info).find(|&n| {
            doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("SignatureMethod")
        })?;
        let alg = doc
            .resolve(method)
            .ok()?
            .as_element()?
            .attribute("Algorithm")?;

        match alg.as_ref() {
            SIGNATURE_HMAC_SHA1 => {
                let valid_children = doc.cursor_children(method).all(|child| {
                    doc.local_name(child)
                        .is_none_or(|name| name == "HMACOutputLength")
                });
                valid_children.then_some(Self {
                    key: MerlinKey::Hmac,
                })
            }
            SIGNATURE_RSA_SHA1 => {
                let rsa = doc.cursor_descendants(sig).find(|&n| {
                    doc.namespace_uri(n) == Some(DSIG_NS)
                        && doc.local_name(n) == Some("RSAKeyValue")
                })?;
                let modulus = decode_b64_whitespace(&child_text(doc, rsa, "Modulus")?)?;
                let exponent = decode_b64_whitespace(&child_text(doc, rsa, "Exponent")?)?;
                Some(Self {
                    key: MerlinKey::Rsa(RsaPublicKey::from_be_bytes(&modulus, &exponent)?),
                })
            }
            SIGNATURE_DSA_SHA1 => {
                let key = resolve_dsa_key(doc, sig, certs)?;
                Some(Self {
                    key: MerlinKey::Dsa(key),
                })
            }
            _ => None,
        }
    }
}

fn resolve_dsa_key(
    doc: &Document,
    sig: NodeHandle,
    certs: &[(String, X509CertInfo)],
) -> Option<DsaPublicKey> {
    // 1. Direct <DSAKeyValue>
    if let Some(dsa) = doc.cursor_descendants(sig).find(|&n| {
        doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("DSAKeyValue")
    }) {
        let p = decode_b64_whitespace(&child_text(doc, dsa, "P")?)?;
        let q = decode_b64_whitespace(&child_text(doc, dsa, "Q")?)?;
        let g = decode_b64_whitespace(&child_text(doc, dsa, "G")?)?;
        let y = decode_b64_whitespace(&child_text(doc, dsa, "Y")?)?;
        return DsaPublicKey::from_be_bytes(&p, &q, &g, &y);
    }

    // 2. Inline <X509Certificate> anywhere in the signature (including #object-4 referenced by RetrievalMethod)
    if let Some(cert_node) = doc.cursor_descendants(sig).find(|&n| {
        doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("X509Certificate")
    }) {
        let der = decode_b64_whitespace(&doc.string_value(cert_node))?;
        return parse_x509_der(&der)?.dsa_key;
    }

    // 3. <RetrievalMethod URI=".../certs/<file>.der">
    if let Some(rm) = doc.cursor_descendants(sig).find(|&n| {
        doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("RetrievalMethod")
    }) && let Some(uri) = doc
        .resolve(rm)
        .ok()
        .and_then(NodeRef::as_element)
        .and_then(|e| e.attribute("URI"))
        && let Some(file_name) = uri.rsplit('/').next()
        && let Some((_, info)) = certs.iter().find(|(name, _)| name == file_name)
    {
        return info.dsa_key.clone();
    }

    // 4. <KeyName> matches certificate Subject CN
    if let Some(kn) = doc
        .cursor_descendants(sig)
        .find(|&n| doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("KeyName"))
    {
        let target = doc.string_value(kn);
        let target = target.trim();
        if let Some((_, info)) = certs
            .iter()
            .find(|(_, info)| info.subject_cn.as_deref() == Some(target))
        {
            return info.dsa_key.clone();
        }
    }

    // 5. <X509SubjectName> matches certificate Subject CN
    if let Some(sn) = doc.cursor_descendants(sig).find(|&n| {
        doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("X509SubjectName")
    }) {
        let dn = doc.string_value(sn);
        if let Some(cn) = extract_cn_from_dn(dn.trim())
            && let Some((_, info)) = certs
                .iter()
                .find(|(_, info)| info.subject_cn.as_deref() == Some(cn))
        {
            return info.dsa_key.clone();
        }
    }

    // 6. <X509SerialNumber> matches certificate serial
    if let Some(serial_node) = doc.cursor_descendants(sig).find(|&n| {
        doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("X509SerialNumber")
    }) {
        let serial = doc.string_value(serial_node);
        let serial = serial.trim();
        if let Some((_, info)) = certs.iter().find(|(_, info)| info.serial_decimal == serial) {
            return info.dsa_key.clone();
        }
    }

    // 7. <X509SKI> matches certificate Subject Key Identifier
    if let Some(ski_node) = doc
        .cursor_descendants(sig)
        .find(|&n| doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("X509SKI"))
        && let Some(target_ski) = decode_b64_whitespace(&doc.string_value(ski_node))
        && let Some((_, info)) = certs
            .iter()
            .find(|(_, info)| info.ski.as_deref() == Some(target_ski.as_slice()))
    {
        return info.dsa_key.clone();
    }

    None
}

impl CryptoProvider for MerlinCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == DIGEST_SHA1).then(|| sha1(data))
    }

    fn sign(&self, _alg: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        self.verify_truncated(algorithm, data, signature, None)
    }

    fn verify_truncated(
        &self,
        algorithm: &str,
        data: &[u8],
        signature: &[u8],
        bits: Option<u32>,
    ) -> bool {
        match (&self.key, algorithm) {
            (MerlinKey::Hmac, SIGNATURE_HMAC_SHA1) => {
                let mut mac = <Hmac<Sha1>>::new_from_slice(MERLIN_HMAC_KEY).unwrap();
                mac.update(data);
                match bits {
                    None => mac.verify_slice(signature).is_ok(),
                    Some(bits) => {
                        signature.len() * 8 == usize::try_from(bits).unwrap()
                            && mac.verify_truncated_left(signature).is_ok()
                    }
                }
            }
            (MerlinKey::Rsa(key), SIGNATURE_RSA_SHA1) => {
                bits.is_none() && key.verify_sha1(data, signature)
            }
            (MerlinKey::Dsa(key), SIGNATURE_DSA_SHA1) => {
                bits.is_none() && key.verify_sha1(data, signature)
            }
            _ => false,
        }
    }
}

fn data_root() -> PathBuf {
    ensure(Suite::Merlin).unwrap_or_else(|| PathBuf::from("/nonexistent-test-corpus/merlin"))
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/dsig/data/conformance_merlin_expected_failures.txt")
}

fn load_expected_failures() -> BTreeSet<String> {
    fs::read_to_string(expected_failures_path())
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(ToOwned::to_owned)
                .collect()
        })
        .expect("the checked-in Merlin expected-failure file must be readable")
}

fn has_full_oracle(doc: &Document, certs: &[(String, X509CertInfo)]) -> bool {
    MerlinCrypto::from_document(doc, certs).is_some()
}

#[test]
fn full_oracle_matches_the_first_signature_not_unrelated_method_elements() {
    let method = format!("<SignatureMethod Algorithm=\"{SIGNATURE_HMAC_SHA1}\"/>");
    let xml = format!(
        "<doc xmlns=\"{DSIG_NS}\"><Signature><SignedInfo><SignatureMethod Algorithm=\"unsupported\"/></SignedInfo></Signature><Signature><SignedInfo>{method}</SignedInfo></Signature></doc>"
    );
    assert!(!has_full_oracle(
        &Document::parse(StringEventReader::from_str(&xml)).unwrap(),
        &[],
    ));
    let xml =
        format!("<Signature xmlns=\"{DSIG_NS}\"><SignedInfo>{method}</SignedInfo></Signature>");
    assert!(has_full_oracle(
        &Document::parse(StringEventReader::from_str(&xml)).unwrap(),
        &[],
    ));
}

/// Embedded Merlin `signature-enveloping-rsa.xml` vector to ensure RSA-SHA1 verification and
/// single-byte `<SignatureValue>` corruption rejection are always tested even without the archive.
const MERLIN_ENVELOPING_RSA: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<Signature xmlns="http://www.w3.org/2000/09/xmldsig#">
  <SignedInfo>
    <CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315" />
    <SignatureMethod Algorithm="http://www.w3.org/2000/09/xmldsig#rsa-sha1" />
    <Reference URI="#object">
      <DigestMethod Algorithm="http://www.w3.org/2000/09/xmldsig#sha1" />
      <DigestValue>7/XTsHaBSOnJ/jXD5v0zL6VKYsk=</DigestValue>
    </Reference>
  </SignedInfo>
  <SignatureValue>
    ov3HOoPN0w71N3DdGNhN+dSzQm6NJFUB5qGKRp9Q986nVzMb8wCIVxCQu+x3vMtq
    p4/R3KEcPtEJSaoR+thGq++GPIh2mZXyWJs3xHy9P4xmoTVwli7/l7s8ebDSmnbZ
    7xZU4Iy1BSMZSxGKnRG+Z/0GJIfTz8jhH6wCe3l03L4=
  </SignatureValue>
  <KeyInfo>
    <KeyValue>
      <RSAKeyValue>
        <Modulus>
          q07hpxA5DGFfvJFZueFl/LI85XxQxrvqgVugL25V090A9MrlLBg5PmAsxFTe+G6a
          xvWJQwYOVHj/nuiCnNLa9a7uAtPFiTtW+v5H3wlLaY3ws4atRBNOQlYkIBp38sTf
          QBkk4i8PEU1GQ2M0CLIJq4/2Akfv1wxzSQ9+8oWkArc=
        </Modulus>
        <Exponent>
          AQAB
        </Exponent>
      </RSAKeyValue>
    </KeyValue>
  </KeyInfo>
  <Object Id="object">some text</Object>
</Signature>"##;

#[test]
fn merlin_rsa_signature_verifies_cryptographically_and_rejects_corrupted_signature_value() {
    let doc = Document::parse(StringEventReader::from_str(MERLIN_ENVELOPING_RSA)).unwrap();
    let crypto = MerlinCrypto::from_document(&doc, &[]).expect("RSA key must resolve");
    let valid = verify_first(&doc, &crypto).unwrap();
    assert!(valid.signature_valid(), "Merlin RSA signature must verify");
    assert!(
        valid.references_valid(),
        "Merlin RSA reference digest must verify"
    );
    assert!(valid.is_valid());

    // Corrupt a single byte of `<SignatureValue>` (flip `ov3H` -> `pv3H`) and verify rejection.
    let corrupted_xml = MERLIN_ENVELOPING_RSA.replacen("ov3H", "pv3H", 1);
    assert_ne!(corrupted_xml, MERLIN_ENVELOPING_RSA);
    let corrupted_doc = Document::parse(StringEventReader::from_str(&corrupted_xml)).unwrap();
    let invalid = verify_first(&corrupted_doc, &crypto).unwrap();
    assert!(
        !invalid.signature_valid(),
        "corrupted Merlin RSA SignatureValue must fail cryptographic verification"
    );
    assert!(!invalid.is_valid());
}

pub(super) fn merlin_dsig_conformance() {
    let root = data_root();
    if !root.join("signature.xml").exists() {
        eprintln!(
            "SKIP: merlin vectors unavailable (crates/exemel_test_corpus/corpus/merlin archive missing; Git LFS not pulled?)."
        );
        return;
    }

    let certs = load_merlin_certs(&root.join("certs"));

    let mut names: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.expect("Merlin corpus directory entry must be readable"))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("signature") && n.ends_with(".xml"))
        .collect();
    names.sort();

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut total = 0usize;
    let mut skipped = 0usize;
    let mut partial: Vec<String> = Vec::new();

    for name in &names {
        // exemel intentionally does not dereference external Reference URIs.
        if name.starts_with("signature-external") {
            skipped += 1;
            continue;
        }
        total += 1;
        let text = fs::read_to_string(root.join(name)).unwrap();
        let Ok(doc) = Document::parse(StringEventReader::from_str(&text)) else {
            mismatches.insert(format!("{name}::parse"));
            continue;
        };
        let Some(crypto) = MerlinCrypto::from_document(&doc, &certs) else {
            mismatches.insert(format!("{name}::key_resolution"));
            continue;
        };
        match verify_first(&doc, &crypto) {
            Ok(v) => {
                if !v.signature_valid() {
                    mismatches.insert(format!("{name}::signature"));
                }
                // Reference digests must always match (c14n + reference processing).
                if !v.references_valid() {
                    mismatches.insert(format!("{name}::references"));
                }
                // `references_valid` is vacuously true for a reference exemel declined to
                // dereference, so a case carrying an external URI is only partially checked.
                if v.external_references_unresolved() {
                    partial.push(name.clone());
                }
            }
            Err(e) => {
                if env::var_os("EXEMEL_MERLIN_DEBUG").is_some() {
                    eprintln!("ERR {name}: {e:?}");
                }
                mismatches.insert(format!("{name}::error"));
            }
        }
    }

    if env::var_os("EXEMEL_MERLIN_BLESS").is_some() {
        let mut out = String::from(
            "# merlin XML-DSig cases exemel does not yet fully process (unsupported transforms /\n\
             # reference forms). Generated by `EXEMEL_MERLIN_BLESS=1 cargo test -p exemel --all-features\n\
             # --test dsig_conformance conformance_merlin::`.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} merlin mismatches of {total} cases ({skipped} external skipped)",
            mismatches.len()
        );
        return;
    }

    let allowed = load_expected_failures();
    let unexpected: Vec<&String> = mismatches.difference(&allowed).collect();
    let stale: Vec<&String> = allowed.difference(&mismatches).collect();
    println!(
        "merlin XML-DSig conformance: {}/{total} cases cryptographically verified ({} known gaps, \
         {skipped} external skipped, {} with unresolved external references)",
        total - mismatches.len(),
        allowed.len(),
        partial.len()
    );
    assert!(
        unexpected.is_empty(),
        "merlin regressions ({}): {:?}",
        unexpected.len(),
        unexpected
    );
    assert!(
        stale.is_empty(),
        "Merlin gaps now pass; remove these stale expected failures: {stale:?}"
    );
}
