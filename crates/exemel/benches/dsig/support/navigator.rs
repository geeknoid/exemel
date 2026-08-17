//! Supplementary navigator signing and verification costs over document size, signature count,
//! reference count, whole-document references, canonicalization method, and XSLT transforms, with
//! literal canonical-byte oracles and explicit source lifetimes.

use super::*;

const DS: &str = "http://www.w3.org/2000/09/xmldsig#";

struct Fixture {
    name: String,
    xml: String,
    references: Vec<(String, String)>,
    method: CanonicalizationMethod,
    whole: bool,
    payload_rows: usize,
    payload_elements: usize,
    signatures: usize,
    target_pattern: &'static str,
    xslt: bool,
}

impl Fixture {
    fn options(&self) -> SigningOptions {
        SigningOptions::new(self.method, SignatureMethod::from_uri(SIGNATURE))
            .with_detached_signature()
            .with_references(self.references.iter().map(|(uri, _)| {
                SignReference::new(uri.as_str(), DigestMethod::from_uri(DIGEST))
                    .with_canonicalization_method(self.method)
                    .with_enveloped(self.whole)
            }))
    }

    fn signed_info(&self) -> String {
        const TRANSFORM_ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
        const TRANSFORM_XSLT: &str = "http://www.w3.org/TR/1999/REC-xslt-19991116";
        let mut value = format!(
            "<ds:SignedInfo xmlns:ds=\"{DS}\"><ds:CanonicalizationMethod Algorithm=\"{}\"></ds:CanonicalizationMethod><ds:SignatureMethod Algorithm=\"{SIGNATURE}\"></ds:SignatureMethod>",
            self.method.as_str()
        );
        for (uri, bytes) in &self.references {
            write!(value, "<ds:Reference URI=\"{uri}\"><ds:Transforms>").unwrap();
            if self.whole {
                write!(
                    value,
                    "<ds:Transform Algorithm=\"{TRANSFORM_ENVELOPED}\"></ds:Transform>"
                )
                .unwrap();
            }
            if self.xslt {
                write!(value, "<ds:Transform Algorithm=\"{TRANSFORM_XSLT}\"><xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\"><xsl:output method=\"text\"></xsl:output><xsl:template match=\"/\"><xsl:text>expected&amp;value</xsl:text></xsl:template></xsl:stylesheet></ds:Transform>").unwrap();
            } else {
                write!(
                    value,
                    "<ds:Transform Algorithm=\"{}\"></ds:Transform>",
                    self.method.as_str()
                )
                .unwrap();
            }
            write!(value, "</ds:Transforms><ds:DigestMethod Algorithm=\"{DIGEST}\"></ds:DigestMethod><ds:DigestValue>{}</ds:DigestValue></ds:Reference>", STANDARD.encode(hash(bytes.as_bytes(), false))).unwrap();
        }
        value.push_str("</ds:SignedInfo>");
        value
    }

    fn signed_xml(&self, signed_info: &str) -> String {
        let signature = format!(
            "<ds:Signature xmlns:ds=\"{DS}\">{signed_info}<ds:SignatureValue>{}</ds:SignatureValue></ds:Signature>",
            STANDARD.encode(hash(signed_info.as_bytes(), false))
        );
        format!(
            "{}{}</doc>",
            self.xml.strip_suffix("</doc>").unwrap(),
            signature.repeat(self.signatures)
        )
    }
}

fn fixed(elements: usize, signatures: usize) -> Fixture {
    let payload = "<payload Id=\"p\">fixed</payload>";
    Fixture {
        name: format!("fixed-{elements}-{signatures}"),
        xml: format!(
            "<doc>{payload}{}</doc>",
            "<other></other>".repeat(elements - 2)
        ),
        references: vec![("#p".into(), payload.into())],
        method: CanonicalizationMethod::Exclusive,
        whole: false,
        payload_rows: 0,
        payload_elements: elements,
        signatures,
        target_pattern: "one fixed bare-ID target",
        xslt: false,
    }
}

fn rows(count: usize, references: usize, repeated: bool) -> Fixture {
    let mut xml = String::from("<doc>");
    let mut targets = Vec::with_capacity(references);
    for target in 0..references {
        let mut payload = format!("<payload Id=\"p{target}\">");
        for row in 0..count / references {
            write!(
                payload,
                "<row n=\"{}\">value</row>",
                target * (count / references) + row
            )
            .unwrap();
        }
        payload.push_str("</payload>");
        xml.push_str(&payload);
        targets.push((format!("#p{target}"), payload));
    }
    xml.push_str("</doc>");
    if repeated {
        targets = vec![targets[0].clone(); references];
    }
    Fixture {
        name: format!("rows-{count}-refs-{references}-repeated-{repeated}"),
        xml,
        references: targets,
        method: CanonicalizationMethod::Exclusive,
        whole: false,
        payload_rows: count,
        payload_elements: count + references + 1,
        signatures: 1,
        target_pattern: if repeated { "repeated" } else { "disjoint" },
        xslt: false,
    }
}

fn context(method: CanonicalizationMethod) -> Fixture {
    let inherited = match method {
        CanonicalizationMethod::C14n10 | CanonicalizationMethod::C14n11 => {
            " xmlns:p=\"urn:p\" xmlns:u=\"urn:unused\" Id=\"p\" xml:lang=\"en\""
        }
        CanonicalizationMethod::Exclusive => " xmlns:p=\"urn:p\" Id=\"p\"",
        _ => unreachable!(),
    };
    Fixture {
        name: format!("context-{method:?}"),
        xml: "<doc><context xmlns:p=\"urn:p\" xmlns:u=\"urn:unused\" xml:lang=\"en\"><p:target Id=\"p\"><p:child>text&amp;&#xD;</p:child></p:target></context></doc>".into(),
        references: vec![("#p".into(), format!("<p:target{inherited}><p:child>text&amp;&#xD;</p:child></p:target>"))],
        method,
        whole: false,
        payload_rows: 0,
        payload_elements: 4,
        signatures: 1,
        target_pattern: "inherited namespace/xml attributes",
        xslt: false,
    }
}

pub(super) fn xml_id_probe() {
    let mut fixture = context(CanonicalizationMethod::C14n10);
    fixture.name.push_str("-inherited-xml-id");
    fixture.xml = fixture
        .xml
        .replace(" xml:lang=", " xml:id=\"ancestor\" xml:lang=");
    fixture.references[0].1 = fixture.references[0]
        .1
        .replace(" xml:lang=", " xml:id=\"ancestor\" xml:lang=");
    sample(&fixture, false, false, 0);
}

fn exact<T>(
    mut step: SignatureStep<'_, T>,
    fixture: &Fixture,
    info: &str,
    verifying: bool,
) -> exemel::Result<T> {
    let mut digests = 0;
    let mut authentications = 0;
    let mut signing = 0;
    let mut offset = 0;
    let mut active = None;
    loop {
        step = match step {
            SignatureStep::Complete(value) => {
                assert_eq!(
                    digests,
                    fixture.references.len() * if verifying { fixture.signatures } else { 1 }
                );
                assert_eq!(
                    authentications,
                    if verifying { fixture.signatures } else { 0 }
                );
                assert_eq!(signing, usize::from(!verifying));
                assert!(active.is_none());
                return Ok(value);
            }
            SignatureStep::Crypto(request) => match request {
                CryptoRequest::Verify(request) => {
                    assert!(verifying);
                    assert_eq!(digests, authentications * fixture.references.len());
                    assert_eq!(request.algorithm(), SIGNATURE);
                    assert!(
                        request.data() == info.as_bytes(),
                        "exact SignedInfo bytes: {}",
                        fixture.name
                    );
                    assert_eq!(request.signature(), hash(info.as_bytes(), false));
                    authentications += 1;
                    request.provide(true)?
                }
                CryptoRequest::Sign(request) => {
                    assert!(!verifying);
                    assert_eq!(digests, fixture.references.len());
                    assert!(
                        request.data() == info.as_bytes(),
                        "exact SignedInfo bytes: {}",
                        fixture.name
                    );
                    assert_eq!(request.algorithm(), SIGNATURE);
                    signing += 1;
                    request.provide(hash(info.as_bytes(), false))?
                }
                CryptoRequest::Digest(request) => {
                    assert!(active.is_none());
                    assert!(
                        !verifying || authentications == digests / fixture.references.len() + 1
                    );
                    let expected = fixture.references[digests % fixture.references.len()]
                        .1
                        .as_bytes();
                    assert_eq!(request.algorithm(), DIGEST);
                    assert!(
                        request.data() == expected,
                        "exact reference bytes: {}; expected prefix {:?}, actual prefix {:?}",
                        fixture.name,
                        String::from_utf8_lossy(&expected[..expected.len().min(300)]),
                        String::from_utf8_lossy(&request.data()[..request.data().len().min(300)])
                    );
                    digests += 1;
                    request.provide(hash(expected, false))?
                }
                CryptoRequest::DigestStart(request) => {
                    assert!(!fixture.xslt, "XSLT must retain collected fallback");
                    assert!(
                        !verifying || authentications == digests / fixture.references.len() + 1
                    );
                    assert_eq!(request.algorithm(), DIGEST);
                    assert!(active.replace(request.id()).is_none());
                    offset = 0;
                    request.provide(())?
                }
                CryptoRequest::DigestUpdate(request) => {
                    assert_eq!(active, Some(request.id()));
                    let expected = fixture.references[digests % fixture.references.len()]
                        .1
                        .as_bytes();
                    let end = offset + request.data().len();
                    assert!(end <= expected.len());
                    assert!(
                        request.data() == &expected[offset..end],
                        "exact chunk bytes: {}",
                        fixture.name
                    );
                    assert!(
                        !request.data().is_empty()
                            && request.data().len()
                                <= VerificationOptions::default().output_chunk_size().get()
                    );
                    offset = end;
                    request.provide(())?
                }
                CryptoRequest::DigestFinish(request) => {
                    assert_eq!(active.take(), Some(request.id()));
                    let expected = fixture.references[digests % fixture.references.len()]
                        .1
                        .as_bytes();
                    assert_eq!(offset, expected.len());
                    digests += 1;
                    request.provide(hash(expected, false))?
                }
            },
        };
    }
}

fn sample(fixture: &Fixture, verifying: bool, incremental: bool, repetition: usize) {
    let info = fixture.signed_info();
    let expected_signature = hash(info.as_bytes(), false);
    let xml = if verifying {
        fixture.signed_xml(&info)
    } else {
        fixture.xml.clone()
    };
    let options = fixture.options();
    let memory = GlobalPool::new();
    let setup = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    if verifying {
        let step = if incremental {
            dsig::verify_all_incremental(&setup, &memory)
        } else {
            dsig::verify_all(&setup)
        }
        .unwrap();
        let verdicts = exact(step, fixture, &info, true);
        if fixture.xslt && !cfg!(feature = "dsig-xslt") {
            assert!(
                verdicts
                    .unwrap_err()
                    .context()
                    .unwrap()
                    .contains("dsig-xslt")
            );
        } else {
            let verdicts = verdicts.unwrap();
            assert_eq!(verdicts.len(), fixture.signatures);
            assert!(
                verdicts
                    .iter()
                    .all(|v| v.is_valid() && v.references().len() == fixture.references.len())
            );
        }
    } else {
        let step = if incremental {
            dsig::sign_incremental(&setup, options.clone(), &memory)
        } else {
            dsig::sign(&setup, options.clone())
        }
        .unwrap();
        let signature = exact(step, fixture, &info, false).unwrap();
        assert_eq!(signature.references().len(), fixture.references.len());
        assert_eq!(signature.signature_value(), expected_signature);
    }
    drop(setup);
    drop(memory);

    let mut caller = Caller::default();
    let (
        (
            parse_ns,
            operation_ns,
            source_drop_ns,
            source_bytes,
            after_result_bytes,
            memory_drop_ns,
            expected_rejection,
        ),
        stats,
    ) = alloc::measure(|| {
        let start = Instant::now();
        let doc = Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap();
        let parse_ns = start.elapsed().as_nanos();
        let source_bytes = alloc::snapshot().live;
        let start = Instant::now();
        let provider = incremental.then(GlobalPool::new);
        let expected_rejection = fixture.xslt && !cfg!(feature = "dsig-xslt");
        if verifying {
            if expected_rejection {
                let construct = Instant::now();
                let step = if let Some(memory) = provider.as_ref() {
                    dsig::verify_all_incremental(&doc, memory)
                } else {
                    dsig::verify_all(&doc)
                }
                .unwrap();
                caller.construction_ns = construct.elapsed().as_nanos();
                let SignatureStep::Crypto(CryptoRequest::Verify(request)) = step else {
                    panic!("authentication first")
                };
                caller.requests = 1;
                caller.bytes = request.data().len();
                caller.pending_peak = alloc::snapshot().live;
                let crypto = Instant::now();
                let valid = hash(request.data(), false) == request.signature();
                caller.crypto_ns = crypto.elapsed().as_nanos();
                assert!(valid);
                let resume = Instant::now();
                let error = request.provide(valid).unwrap_err();
                caller.resume.record(resume.elapsed().as_nanos());
                assert!(error.context().unwrap().contains("dsig-xslt"));
                let drop_start = Instant::now();
                drop(error);
                caller.result_drop_ns = drop_start.elapsed().as_nanos();
            } else {
                let verdicts = caller.run(|| {
                    if let Some(memory) = provider.as_ref() {
                        dsig::verify_all_incremental(&doc, memory)
                    } else {
                        dsig::verify_all(&doc)
                    }
                });
                assert_eq!(verdicts.len(), fixture.signatures);
                assert!(verdicts.iter().all(Verification::is_valid));
                black_box(&verdicts);
                let drop_start = Instant::now();
                drop(verdicts);
                caller.result_drop_ns = drop_start.elapsed().as_nanos();
            }
        } else {
            let signature = caller.run(|| {
                if let Some(memory) = provider.as_ref() {
                    dsig::sign_incremental(&doc, options, memory)
                } else {
                    dsig::sign(&doc, options)
                }
            });
            assert_eq!(signature.references().len(), fixture.references.len());
            assert_eq!(signature.signature_value(), hash(info.as_bytes(), false));
            black_box(&signature);
            let drop_start = Instant::now();
            drop(signature);
            caller.result_drop_ns = drop_start.elapsed().as_nanos();
        }
        let drop_start = Instant::now();
        drop(provider);
        let memory_drop_ns = drop_start.elapsed().as_nanos();
        let operation_ns = start.elapsed().as_nanos();
        let after_result_bytes = alloc::snapshot().live;
        let drop_start = Instant::now();
        drop(doc);
        let source_drop_ns = drop_start.elapsed().as_nanos();
        (
            parse_ns,
            operation_ns,
            source_drop_ns,
            source_bytes,
            after_result_bytes,
            memory_drop_ns,
            expected_rejection,
        )
    });
    assert_eq!(stats.live, 0, "operation and owned source released");
    assert_eq!(source_bytes, after_result_bytes);
    println!(
        "{}",
        json!({
            "fixture": fixture.name, "operation": if verifying { "verify-all" } else { "sign-raw" },
            "variant": if incremental { "incremental" } else { "collected" }, "repetition": repetition,
            "payload_elements": fixture.payload_elements, "payload_rows": fixture.payload_rows,
            "references": fixture.references.len(), "signatures": fixture.signatures,
            "target_pattern": fixture.target_pattern, "whole": fixture.whole,
            "canonicalization": fixture.method.as_str(), "xslt_enabled": cfg!(feature = "dsig-xslt"),
            "expected_rejection": expected_rejection, "caller": "fnv",
            "oracle": "literal canonical reference and SignedInfo bytes; full request order checked before timing",
            "source_construction_ns": parse_ns, "source_drop_ns": source_drop_ns,
            "operation_ns": operation_ns, "complete_owned_ns": parse_ns + operation_ns + source_drop_ns,
            "construction_ns": caller.construction_ns, "caller_crypto_ns": caller.crypto_ns,
            "result_drop_ns": caller.result_drop_ns, "memory_drop_ns": memory_drop_ns,
            "resume_count": caller.resume.count, "resume_total_ns": caller.resume.total,
            "resume_max_ns": caller.resume.maximum, "resume_p50_upper_ns": caller.resume.percentile_upper_bound(50),
            "resume_p95_upper_ns": caller.resume.percentile_upper_bound(95),
            "requests": caller.requests, "requested_bytes": caller.bytes,
            "requested_bytes_per_second": caller.bytes as f64 * 1e9 / operation_ns.max(1) as f64,
            "allocations": stats.allocations, "allocated_bytes": stats.total, "peak_bytes": stats.peak,
            "source_bytes": source_bytes, "after_result_drop_bytes": after_result_bytes,
            "after_source_drop_bytes": stats.live, "pending_including_source_bytes": caller.pending_peak,
            "boundary": "input XML/options/oracles prebuilt; source parsing and destruction separately timed; allocations include source; operation includes result and per-operation provider drop; no external wait"
        })
    );
}

pub(super) fn run(repeats: usize, variants: &[bool], xslt_only: bool) {
    for repetition in 0..repeats {
        if !xslt_only {
            for elements in [100, 1000, 10000] {
                for signatures in [1, 8, 64] {
                    let fixture = fixed(elements, signatures);
                    for &incremental in variants {
                        sample(&fixture, true, incremental, repetition);
                    }
                }
            }
            for (count, references) in [(300, 5), (3000, 50), (30000, 500)] {
                for repeated in [false, true] {
                    let fixture = rows(count, references, repeated);
                    for verifying in [false, true] {
                        for &incremental in variants {
                            sample(&fixture, verifying, incremental, repetition);
                        }
                    }
                }
            }
            for whole in [false, true] {
                let mut fixture = rows(300, 1, false);
                fixture.name = format!("whole-{whole}");
                fixture.whole = whole;
                if whole {
                    fixture.references = vec![(String::new(), fixture.xml.clone())];
                }
                for verifying in [false, true] {
                    for &incremental in variants {
                        sample(&fixture, verifying, incremental, repetition);
                    }
                }
            }
            for method in [
                CanonicalizationMethod::C14n10,
                CanonicalizationMethod::C14n11,
                CanonicalizationMethod::Exclusive,
            ] {
                let fixture = context(method);
                for verifying in [false, true] {
                    for &incremental in variants {
                        sample(&fixture, verifying, incremental, repetition);
                    }
                }
            }
        }
        let mut fixture = fixed(100, 1);
        fixture.name = "xslt-text".into();
        fixture.xslt = true;
        fixture.references[0].1 = "expected&value".into();
        for &incremental in variants {
            sample(&fixture, true, incremental, repetition);
        }
    }
}
