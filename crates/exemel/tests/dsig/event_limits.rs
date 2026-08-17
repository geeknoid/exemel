//! Resource limits of event-stream signing and verification sessions.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::support::events::{Cpu, MIB, exact_error, options, root, sign, verify};
use crate::support::reader_options;
use bytesbuf::mem::GlobalPool;
use exemel::ErrorCategory;
use exemel::Result;
use exemel::dom::{Document, ElementRef};
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::StringEventReader;

fn accounted(doc: &Document) -> (usize, usize) {
    let nodes: Vec<_> = doc.root().as_node().descendants().collect();
    let bytes = nodes
        .iter()
        .map(|node| {
            let text = node
                .node_text()
                .as_deref()
                .map(str::len)
                .unwrap_or_default();
            let local = node.local_name().map(str::len).unwrap_or_default();
            let attributes: usize = node
                .as_element()
                .into_iter()
                .flat_map(ElementRef::attributes)
                .map(|attribute| attribute.value().len() + attribute.local_name().len())
                .sum();
            let namespaces: usize = node
                .as_element()
                .into_iter()
                .flat_map(ElementRef::namespaces)
                .map(|namespace| {
                    let (prefix, uri) = namespace.binding();
                    prefix.map(str::len).unwrap_or_default() + uri.len()
                })
                .sum();
            text + local + attributes + namespaces
        })
        .sum();
    (nodes.len(), bytes)
}

fn signing_finish<'a>(
    config: &SigningOptions,
    memory: &'a GlobalPool,
) -> SignatureStep<'a, dsig::Signature> {
    let mut signer = dsig::sign_events(config.clone(), memory).unwrap();
    let mut cpu = Cpu::default();
    let mut reader = StringEventReader::from_str_with_options("<r/>", &reader_options());
    while let Some(event) = reader.next_event() {
        cpu.drive(signer.push(&event.unwrap()).unwrap()).unwrap();
    }
    signer.finish().unwrap()
}

fn answer_digests<'a, T: 'a>(
    mut step: SignatureStep<'a, T>,
    lengths: &[usize],
) -> Result<SignatureStep<'a, T>> {
    for (id, length) in lengths.iter().enumerate() {
        let SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) = step else {
            panic!("expected digest {id}")
        };
        assert_eq!(request.id(), id);
        step = request.provide(vec![1; *length])?;
    }
    Ok(step)
}

fn id_attributes(value: &str) -> [Attribute<'_>; 1] {
    [Attribute {
        name: XmlName::new("Id"),
        value,
    }]
}

fn child(
    signer: &mut dsig::EventSigner<'_>,
    event: &XmlEvent<'_, '_>,
    cpu: &mut Cpu,
) -> Result<()> {
    cpu.drive(signer.push(event)?)?;
    let EventKind::StartElement { name, .. } = event.kind() else {
        unreachable!()
    };
    cpu.drive(signer.push(&XmlEvent::end_element(name))?)
}

#[test]
fn compiled_metadata_node_and_accounted_byte_boundaries() {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""])).unwrap();
    let xml = signature.to_xml();
    let (base_nodes, base_bytes) =
        accounted(&Document::parse(StringEventReader::from_str(&xml)).unwrap());
    for extra in [0, 1] {
        let padded = xml.replace(
            "</ds:Signature>",
            &format!(
                "{}{}",
                "<!--x-->".repeat(16_384 - base_nodes + extra),
                "</ds:Signature>"
            ),
        );
        let doc = Document::parse(StringEventReader::from_str(&padded)).unwrap();
        assert_eq!(accounted(&doc).0, 16_384 + extra);
        let result = SignatureForStreaming::compile(doc);
        if extra == 0 {
            let _ = result.unwrap();
        } else {
            exact_error(result, "streaming signature metadata limit exceeded");
        }
        let padded = xml.replace(
            "</ds:Signature>",
            &format!(
                "<!--{}--></ds:Signature>",
                "x".repeat(MIB - base_bytes + extra)
            ),
        );
        let doc = Document::parse(StringEventReader::from_str(&padded)).unwrap();
        assert_eq!(accounted(&doc).1, MIB + extra);
        let result = SignatureForStreaming::compile(doc);
        if extra == 0 {
            let _ = result.unwrap();
        } else {
            exact_error(result, "streaming signature metadata limit exceeded");
        }
    }
}

#[test]
fn signature_response_empty_exact_and_one_over_fail_at_response_boundary() {
    let memory = GlobalPool::new();
    for length in [0, 1, MIB, MIB + 1] {
        let step = answer_digests(
            signing_finish(&options(C14n::Exclusive, &[""]), &memory),
            &[8],
        )
        .unwrap();
        let SignatureStep::Crypto(CryptoRequest::Sign(request)) = step else {
            panic!("sign request")
        };
        let result = request.provide(vec![1; length]);
        if length == 0 || length > MIB {
            exact_error(result, "invalid or oversized signature response");
        } else {
            let SignatureStep::Complete(signature) = result.unwrap() else {
                panic!("must complete without more crypto")
            };
            assert!(signature.to_xml().contains("<ds:SignatureValue>"));
        }
    }
}

#[test]
fn aggregate_digest_responses_empty_exact_and_one_over_fail_before_completion() {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &["", ""])).unwrap();
    let metadata = SignatureForStreaming::compile(
        Document::parse(StringEventReader::from_str(&(signature.to_xml()))).unwrap(),
    )
    .unwrap();
    let memory = GlobalPool::new();
    for lengths in [[0, 8], [MIB / 2, MIB / 2], [MIB / 2, MIB / 2 + 1]] {
        let mut cpu = Cpu::default();
        let mut verifier = cpu.drive(metadata.verify_events(&memory).unwrap()).unwrap();
        let mut reader = StringEventReader::from_str_with_options("<r/>", &reader_options());
        while let Some(event) = reader.next_event() {
            cpu.drive(verifier.push(&event.unwrap()).unwrap()).unwrap();
        }
        let result = answer_digests(verifier.finish().unwrap(), &lengths);
        if lengths[0] == 0 || lengths.iter().sum::<usize>() > MIB {
            exact_error(result, "invalid or oversized incremental digest response");
        } else {
            let SignatureStep::Complete(verdict) = result.unwrap() else {
                panic!("no later request")
            };
            assert!(!verdict.is_valid());
            assert!(verdict.signature_valid());
            assert_eq!(verdict.references(), []);
        }
    }
    // Signing must reject a legal aggregate answer if its base64 SignedInfo is too large.
    exact_error(
        answer_digests(
            signing_finish(&options(C14n::Exclusive, &[""]), &memory),
            &[MIB],
        ),
        "streaming SignedInfo metadata limit exceeded",
    );
}

/// Authenticate every `SignedInfo` and answer every digest with no bytes.
fn empty_digests<'a, T: 'a>(mut step: SignatureStep<'a, T>) -> Result<T> {
    loop {
        step = match step {
            SignatureStep::Complete(value) => return Ok(value),
            SignatureStep::Crypto(CryptoRequest::Verify(request)) => request.provide(true)?,
            SignatureStep::Crypto(CryptoRequest::Digest(request)) => request.provide(Vec::new())?,
            SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => request.provide(())?,
            SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => request.provide(())?,
            SignatureStep::Crypto(CryptoRequest::DigestFinish(request)) => {
                request.provide(Vec::new())?
            }
            SignatureStep::Crypto(_) => panic!("verification does not sign"),
        };
    }
}

#[test]
fn empty_digest_answers_fail_dom_and_streaming_verification_alike() {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""])).unwrap();
    let signed = signature.to_xml();
    let open = signed.find("DigestValue>").unwrap() + "DigestValue>".len();
    let close = open + signed[open..].find('<').unwrap();
    let xml = format!("{}{}", &signed[..open], &signed[close..]);
    let memory = GlobalPool::new();
    let metadata =
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap();
    let streaming = (|| {
        let mut verifier = empty_digests(metadata.verify_events(&memory)?)?;
        let mut reader = StringEventReader::from_str_with_options("<r/>", &reader_options());
        while let Some(event) = reader.next_event() {
            empty_digests(verifier.push(&event?)?)?;
        }
        empty_digests(verifier.finish()?)
    })()
    .unwrap_err();
    assert_eq!(
        streaming.context(),
        Some("invalid or oversized incremental digest response")
    );
    let doc = Document::parse(StringEventReader::from_str(&format!("<r>{xml}</r>"))).unwrap();
    let collected = dsig::verify_first(&doc).and_then(empty_digests);
    let incremental = dsig::verify_first_incremental(&doc, &memory).and_then(empty_digests);
    for result in [collected, incremental] {
        assert_eq!(result.unwrap_err(), streaming);
    }
}

#[test]
fn signing_preflight_bounds_aggregate_metadata_before_building_or_consuming_payload() {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    for candidate in [
        config
            .clone()
            .with_signature_method(SignatureMethod::from_uri("a".repeat(MIB + 1))),
        config.clone().with_references((0..2).map(|_| {
            SignReference::new(format!("#{}", "a".repeat(MIB / 2)), DigestMethod::Sha256)
                .with_canonicalization_method(C14n::Exclusive)
        })),
    ] {
        exact_error(
            dsig::sign_events(candidate, &memory),
            "event signing metadata exceeds the supported profile",
        );
    }
    let escaped = config.with_signature_method(SignatureMethod::from_uri("&".repeat(MIB / 5 + 1)));
    exact_error(
        dsig::sign_events(escaped, &memory),
        "streaming SignedInfo metadata limit exceeded",
    );
}

#[test]
fn generated_and_compiled_signed_info_exact_canonical_byte_boundaries() {
    let memory = GlobalPool::new();
    let small = options(C14n::Exclusive, &[""]);
    let step = answer_digests(signing_finish(&small, &memory), &[8]).unwrap();
    let SignatureStep::Crypto(CryptoRequest::Sign(request)) = step else {
        panic!("sign request")
    };
    let base = request.data().len() - SignatureMethod::RsaSha256.as_str().len();
    drop(request);
    for extra in [0, 1] {
        // Ampersands expand fivefold in canonical attribute values, leaving accounted
        // metadata comfortably below 1 MiB and isolating the canonical-output guard.
        let required = MIB - base + extra;
        let algorithm = format!("{}{}", "&".repeat(required / 5), "a".repeat(required % 5));
        let config = SigningOptions::new(C14n::Exclusive, SignatureMethod::from_uri(&algorithm))
            .with_detached_signature()
            .with_references(vec![
                SignReference::new("", DigestMethod::Sha256)
                    .with_canonicalization_method(C14n::Exclusive),
            ]);
        // Empty digest preflight is smaller by 12 bytes, so both options are admitted.
        let result = answer_digests(signing_finish(&config, &memory), &[8]);
        if extra == 0 {
            let SignatureStep::Crypto(CryptoRequest::Sign(request)) = result.unwrap() else {
                panic!("sign request")
            };
            assert_eq!(request.data().len(), MIB);
            let SignatureStep::Complete(signature) = request.provide(vec![1]).unwrap() else {
                panic!("completed")
            };
            let doc = Document::parse(StringEventReader::from_str(&(signature.to_xml()))).unwrap();
            assert!(accounted(&doc).1 < MIB);
            let _ = SignatureForStreaming::compile(doc).unwrap();
        } else {
            exact_error(result, "streaming SignedInfo metadata limit exceeded");
        }
    }
    // Compile uses the same canonical-output policy, independently of signing.
    let (signature, _) = sign("<r/>", &small).unwrap();
    for extra in [0, 1] {
        let required = MIB - base + extra;
        let algorithm = format!(
            "{}{}",
            "&amp;".repeat(required / 5),
            "a".repeat(required % 5)
        );
        let xml = signature
            .to_xml()
            .replace(SignatureMethod::RsaSha256.as_str(), &algorithm);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert!(accounted(&doc).1 < MIB);
        let result = SignatureForStreaming::compile(doc);
        if extra == 0 {
            let _ = result.unwrap();
        } else {
            exact_error(result, "streaming signature metadata limit exceeded");
        }
    }
}

#[test]
fn public_id_count_accepts_65536_and_rejects_the_next_distinct_id() {
    let memory = GlobalPool::new();
    for extra in [0, 1] {
        let outer = root();
        let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
        let mut cpu = Cpu::default();
        cpu.drive(
            signer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        )
        .unwrap();
        cpu.drive(signer.push(&outer).unwrap()).unwrap();
        for index in 0..65_536 {
            let value = format!("i{index}");
            let attributes = id_attributes(&value);
            let event = root().with_attributes(&attributes).unwrap();
            child(&mut signer, &event, &mut cpu).unwrap();
        }
        if extra == 0 {
            let EventKind::StartElement { name, .. } = outer.kind() else {
                unreachable!()
            };
            cpu.drive(signer.push(&XmlEvent::end_element(name)).unwrap())
                .unwrap();
            cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap())
                .unwrap();
            cpu.drive(signer.finish().unwrap()).unwrap();
        } else {
            let attributes = id_attributes("one-over");
            let event = root().with_attributes(&attributes).unwrap();
            exact_error(
                signer.push(&event),
                "streaming signature ID metadata limit exceeded",
            );
            exact_error(
                signer.finish(),
                "streaming signature ID metadata limit exceeded",
            );
        }
    }
}

#[test]
fn public_id_bytes_are_aggregate_not_open_frame_bytes() {
    let memory = GlobalPool::new();
    for extra in [0, 1] {
        let outer = root();
        let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
        let mut cpu = Cpu::default();
        cpu.drive(
            signer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        )
        .unwrap();
        cpu.drive(signer.push(&outer).unwrap()).unwrap();
        let first = "a".repeat(2 * MIB);
        let attributes = id_attributes(&first);
        let event = root().with_attributes(&attributes).unwrap();
        child(&mut signer, &event, &mut cpu).unwrap();
        let second = "b".repeat(2 * MIB + extra);
        let attributes = id_attributes(&second);
        let event = root().with_attributes(&attributes).unwrap();
        let result = child(&mut signer, &event, &mut cpu);
        if extra == 0 {
            result.unwrap();
            let attributes = id_attributes("");
            let empty = root().with_attributes(&attributes).unwrap();
            child(&mut signer, &empty, &mut cpu).unwrap();
            let EventKind::StartElement { name, .. } = outer.kind() else {
                unreachable!()
            };
            cpu.drive(signer.push(&XmlEvent::end_element(name)).unwrap())
                .unwrap();
            cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap())
                .unwrap();
            cpu.drive(signer.finish().unwrap()).unwrap();
        } else {
            exact_error(result, "streaming signature ID metadata limit exceeded");
            exact_error(
                signer.finish(),
                "streaming signature ID metadata limit exceeded",
            );
        }
    }
}

#[test]
fn reference_count_and_supported_metadata_cardinality_matrix() {
    let memory = GlobalPool::new();
    for count in [0, 64, 65] {
        let config = options(C14n::Exclusive, &vec![""; count]);
        if count == 64 {
            let (signature, cpu) = sign("<r/>", &config).unwrap();
            assert_eq!(cpu.starts, 64);
            assert!(
                verify("<r/>", &signature, &mut Cpu::default())
                    .unwrap()
                    .is_valid()
            );
        } else {
            exact_error(
                dsig::sign_events(config, &memory),
                if count == 0 {
                    "invalid streaming signature algorithms or reference count"
                } else {
                    "streaming signature reference count limit exceeded"
                },
            );
        }
    }
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""])).unwrap();
    let xml = signature.to_xml();
    let start = xml.find("<ds:Reference").unwrap();
    let end = xml.find("</ds:Reference>").unwrap() + "</ds:Reference>".len();
    let reference = &xml[start..end];
    for count in [0, 64, 65] {
        let variant = format!(
            "{}{}{}",
            &xml[..start],
            reference.repeat(count),
            &xml[end..]
        );
        let result = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&variant)).unwrap(),
        );
        match count {
            0 => exact_error(
                result,
                "unsupported streaming signature metadata structure or method parameters",
            ),
            64 => {
                let _ = result.unwrap();
            }
            _ => exact_error(result, "streaming signature reference count limit exceeded"),
        }
    }
    let transform_start = reference.find("<ds:Transforms>").unwrap();
    let transform_end = reference.find("</ds:Transforms>").unwrap() + "</ds:Transforms>".len();
    let no_transform = xml.replace(&reference[transform_start..transform_end], "");
    let _ = SignatureForStreaming::compile(
        Document::parse(StringEventReader::from_str(&no_transform)).unwrap(),
    )
    .unwrap();
    let duplicated = xml.replace("</ds:Transform>", "</ds:Transform><ds:Transform Algorithm='http://www.w3.org/2001/10/xml-exc-c14n#'></ds:Transform>");
    exact_error(
        SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&duplicated)).unwrap(),
        ),
        "unsupported streaming signature metadata structure or method parameters",
    );
    for bad in [
        xml.replace(
            "</ds:SignedInfo>",
            "<ds:Reference URI=''></ds:Reference></ds:SignedInfo>",
        ),
        xml.replace(
            "</ds:Signature>",
            "<ds:SignatureValue>AA==</ds:SignatureValue></ds:Signature>",
        ),
        xml.replace("</ds:DigestMethod>", "<ds:Parameter/></ds:DigestMethod>"),
    ] {
        exact_error(
            SignatureForStreaming::compile(
                Document::parse(StringEventReader::from_str(&bad)).unwrap(),
            ),
            "unsupported streaming signature metadata structure or method parameters",
        );
    }
}

#[test]
fn depth_accepts_256_and_fails_at_the_257th_start() {
    let memory = GlobalPool::new();
    let start = root();
    for over in [false, true] {
        let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
        let mut cpu = Cpu::default();
        cpu.drive(
            signer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        )
        .unwrap();
        for _ in 0..256 {
            cpu.drive(signer.push(&start).unwrap()).unwrap();
        }
        if over {
            exact_error(
                signer.push(&start),
                "streaming signature depth limit exceeded",
            );
            exact_error(signer.finish(), "streaming signature depth limit exceeded");
        } else {
            for _ in 0..256 {
                cpu.drive(
                    signer
                        .push(&XmlEvent::end_element(XmlName::new("r")))
                        .unwrap(),
                )
                .unwrap();
            }
            cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap())
                .unwrap();
            cpu.drive(signer.finish().unwrap()).unwrap();
        }
    }
}

#[test]
fn constructed_events_enforce_attribute_and_namespace_limits_before_interning() {
    use exemel::model::NamespaceBinding;

    let memory = GlobalPool::new();
    let start_doc = XmlEvent::new(EventKind::StartDocument { declaration: None });

    // >4,096 unique attributes on a caller-constructed StartElement must fail closed.
    let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(&start_doc).unwrap()).unwrap();
    let attr_names: Vec<String> = (0..4097).map(|i| format!("a{i}")).collect();
    let attrs: Vec<_> = attr_names
        .iter()
        .map(|name| Attribute {
            name: XmlName::new(name),
            value: "v",
        })
        .collect();
    let wide_attrs = XmlEvent::start_element(XmlName::new("r"))
        .with_attributes(&attrs)
        .unwrap();
    let err = signer.push(&wide_attrs).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);

    // >4,096 unique namespace bindings on a caller-constructed StartElement must fail closed.
    let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(&start_doc).unwrap()).unwrap();
    let ns_pairs: Vec<(String, String)> = (0..4097)
        .map(|i| (format!("p{i}"), format!("urn:ns:{i}")))
        .collect();
    let bindings: Vec<_> = ns_pairs
        .iter()
        .map(|(p, u)| NamespaceBinding {
            prefix: Some(p.as_str()),
            uri: u.as_str(),
        })
        .collect();
    let wide_ns = XmlEvent::start_element(XmlName::new("r"))
        .with_namespaces(&bindings)
        .unwrap();
    let err = signer.push(&wide_ns).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn streaming_c14n11_xml_base_caching_matches_dom_across_siblings_and_deep_chains() {
    use core::fmt::Write as _;

    let depth = 80;
    let mut xml = String::new();
    for i in 0..depth {
        let _ = write!(xml, r#"<w xml:base="d{i}/">"#);
    }
    xml.push_str(r#"<item Id="a" xml:base="subA/">one</item><item Id="b">two</item>"#);
    for _ in 0..depth {
        xml.push_str("</w>");
    }
    let opts = options(C14n::C14n11, &["#a", "#b"]);
    let (sig, _) = sign(&xml, &opts).unwrap();
    let mut cpu = Cpu::default();
    let verified = verify(&xml, &sig, &mut cpu).unwrap();
    assert!(verified.is_valid());

    // Confirm streaming C14N 1.1 matches DOM C14N 1.1 verification byte-for-byte.
    let dom_xml = format!("<doc>{xml}{}</doc>", sig.to_xml());
    let doc = Document::parse(StringEventReader::from_str_with_options(
        &dom_xml,
        &reader_options(),
    ))
    .unwrap();
    let mut dom_cpu = Cpu::default();
    let dom_step = dsig::verify_first(&doc).unwrap();
    let dom_verdict = dom_cpu.drive(dom_step).unwrap();
    assert!(dom_verdict.is_valid());
}

#[test]
fn streaming_metadata_rejects_unrecognized_method_and_transform_children() {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""])).unwrap();
    let xml = signature.to_xml();
    for bad in [
        xml.replace(
            "</ds:CanonicalizationMethod>",
            "<other:Param xmlns:other='urn:other'/></ds:CanonicalizationMethod>",
        ),
        xml.replace(
            "</ds:Transforms>",
            "<other:Extra xmlns:other='urn:other'/></ds:Transforms>",
        ),
        xml.replace(
            "</ds:Transform>",
            "<ec:InclusiveNamespaces xmlns:ec='http://www.w3.org/2001/10/xml-exc-c14n#' PrefixList='p'/></ds:Transform>",
        ),
    ] {
        exact_error(
            SignatureForStreaming::compile(
                Document::parse(StringEventReader::from_str(&bad)).unwrap(),
            ),
            "unsupported streaming signature metadata structure or method parameters",
        );
    }
}

#[test]
fn constructed_events_reject_oversized_name_prefix_namespace_and_binding_prefix() {
    use exemel::model::NamespaceBinding;

    let memory = GlobalPool::new();
    let start_doc = XmlEvent::new(EventKind::StartDocument { declaration: None });
    let oversized = "p".repeat(4 * MIB + 1);
    let bindings = [NamespaceBinding {
        prefix: Some(&oversized),
        uri: "urn:x",
    }];

    let cases = [
        XmlEvent::start_element(XmlName {
            local: "r",
            prefix: Some(&oversized),
            namespace: Some("urn:x"),
        }),
        XmlEvent::start_element(XmlName {
            local: "r",
            prefix: Some("p"),
            namespace: Some(&oversized),
        }),
        XmlEvent::start_element(XmlName::new("r"))
            .with_namespaces(&bindings)
            .unwrap(),
    ];

    for event in &cases {
        let mut signer = dsig::sign_events(options(C14n::Exclusive, &[""]), &memory).unwrap();
        let mut cpu = Cpu::default();
        cpu.drive(signer.push(&start_doc).unwrap()).unwrap();
        let err = signer.push(event).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    }
}
