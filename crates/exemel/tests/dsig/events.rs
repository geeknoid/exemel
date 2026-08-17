//! Event-stream signing and verification sessions.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::support::events::{
    Cpu, MIB, assert_error, exact_error, fixture, next_event, options, root, sign, sign_sequence,
    verify, verify_sequence,
};
use std::num::NonZeroUsize;

use crate::support::reader_options;
use bytesbuf::mem::GlobalPool;
use core::sync::atomic;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::Result;
use exemel::dom::Document;
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, DigestMethod, SignReference,
    SignatureForStreaming, SignatureMethod, SignatureStep, SigningOptions,
};
use exemel::model::{Attribute, EventKind, NamespaceBinding, XmlEvent, XmlName};
use exemel::stream::DtdPolicy;
use exemel::stream::adapters::StringEventReader;
use std::iter;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

fn admit_root(event: &XmlEvent<'_, '_>, expected_error: Option<&str>) {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let mut signer = dsig::sign_events(config, &memory).unwrap();
    let mut cpu = Cpu::default();
    cpu.drive(
        signer
            .push(&XmlEvent::new(EventKind::StartDocument {
                declaration: None,
            }))
            .unwrap(),
    )
    .unwrap();
    let result = signer.push(event).and_then(|step| cpu.drive(step));
    if let Some(context) = expected_error {
        exact_error(result, context);
        exact_error(signer.push(&XmlEvent::new(EventKind::EndDocument)), context);
        exact_error(signer.finish(), context);
    } else {
        result.unwrap();
        let EventKind::StartElement { name, .. } = event.kind() else {
            panic!("root")
        };
        cpu.drive(signer.push(&XmlEvent::end_element(name)).unwrap())
            .unwrap();
        cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap())
            .unwrap();
        cpu.drive(signer.finish().unwrap()).unwrap();
        assert!(cpu.max_update <= 65_536);
    }
}

#[test]
fn caller_namespaces_and_attributes_must_have_a_consistent_unique_context() {
    for namespaces in [
        vec![
            NamespaceBinding {
                prefix: Some("p"),
                uri: "urn:p",
            },
            NamespaceBinding {
                prefix: Some("p"),
                uri: "urn:p",
            },
        ],
        vec![NamespaceBinding {
            prefix: Some("xml"),
            uri: "urn:wrong",
        }],
        vec![NamespaceBinding {
            prefix: Some("p"),
            uri: XML_NS,
        }],
        vec![NamespaceBinding {
            prefix: Some("xmlns"),
            uri: "http://www.w3.org/2000/xmlns/",
        }],
    ] {
        admit_root(
            &root().with_namespaces(&namespaces).unwrap(),
            Some("duplicate or invalid event namespace binding"),
        );
    }
    let duplicate = [
        Attribute {
            name: XmlName::new("id"),
            value: "first",
        },
        Attribute {
            name: XmlName::new("id"),
            value: "second",
        },
    ];
    admit_root(
        &root().with_attributes(&duplicate).unwrap(),
        Some("duplicate attribute or inconsistent event attribute namespace"),
    );
    let inconsistent = [Attribute {
        name: XmlName {
            prefix: None,
            namespace: Some("urn:missing"),
            local: "id",
        },
        value: "value",
    }];
    admit_root(
        &root().with_attributes(&inconsistent).unwrap(),
        Some("duplicate attribute or inconsistent event attribute namespace"),
    );
}

#[test]
fn independently_named_events_compare_by_value() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    let mut first = StringEventReader::from_str("<r/>");
    for _ in 0..2 {
        cpu.drive(signer.push(&next_event(&mut first)?)?)?;
    }
    let mut second = StringEventReader::from_str("<?different?><r/>");
    for _ in 0..3 {
        next_event(&mut second)?;
    }
    while let Some(event) = second.next_event() {
        cpu.drive(signer.push(&event?)?)?;
    }
    let signature = cpu.drive(signer.finish()?)?;
    assert_eq!(signature.to_xml(), sign("<r/>", &config)?.0.to_xml());

    let mut signer = dsig::sign_events(config, &memory)?;
    let mut reader = StringEventReader::from_str_with_options("<r/>", &reader_options());
    let mut cpu = Cpu::default();
    for _ in 0..2 {
        let event = next_event(&mut reader)?;
        cpu.drive(signer.push(&event)?)?;
    }
    assert_error(
        signer.push(&XmlEvent::end_element(XmlName::new("wrong"))),
        "mismatched end element",
    );
    Ok(())
}

#[test]
fn batched_crypto_continuations_preserve_signatures_and_configured_update_limits() -> Result<()> {
    let xml = "<r>é😀 &amp; text</r>";
    let fixture = crate::owned_events::OwnedEvents::parse(xml);
    let prepared = fixture.prepare();
    let events = prepared.events();
    let memory = GlobalPool::new();
    for method in [C14n::C14n10, C14n::C14n11, C14n::Exclusive] {
        let expected = sign(xml, &options(method, &[""]))?.0;
        for limit in [1, 2, 7, 65_536] {
            let size = NonZeroUsize::new(limit).unwrap();
            let config = options(method, &[""]).with_output_chunk_size(size);
            let mut signer = dsig::sign_events(config.clone(), &memory)?;
            let mut cpu = Cpu::default();
            cpu.drive(signer.push_many(iter::empty::<XmlEvent<'static, 'static>>())?)?;
            let consumed = atomic::AtomicUsize::new(0);
            let input = events.iter().inspect(|_| {
                consumed.fetch_add(1, atomic::Ordering::Relaxed);
            });
            let operation = signer.push_many(input)?;
            assert!(consumed.load(atomic::Ordering::Relaxed) < events.len());
            cpu.drive(operation)?;
            assert_eq!(consumed.load(atomic::Ordering::Relaxed), events.len());
            assert!(cpu.max_update <= limit);
            assert_eq!(cpu.drive(signer.finish()?)?, expected);
            let plan = SignatureForStreaming::compile(Document::parse(
                StringEventReader::from_str(&(expected.to_xml())),
            )?)?
            .with_output_chunk_size(size);
            let mut cpu = Cpu::default();
            let mut verifier = cpu.drive(plan.verify_events(&memory)?)?;
            cpu.drive(verifier.push_many(prepared.events())?)?;
            assert!(cpu.max_update <= limit);
            assert!(cpu.drive(verifier.finish()?)?.is_valid());
            let mut signer = dsig::sign_events(config, &memory)?;
            drop(signer.push_many(&events)?);
            let error = signer
                .push_many(iter::empty::<XmlEvent<'static, 'static>>())
                .unwrap_err();
            assert_eq!(error.category(), ErrorCategory::Cancelled);
            assert_eq!(signer.finish().unwrap_err(), error);
        }
    }
    Ok(())
}

#[test]
fn event_signatures_equal_navigator_signatures_for_all_canonicalization_modes() -> Result<()> {
    let input = r#"<r xmlns="urn:root" xmlns:p="urn:p" xml:lang="en" xml:base="https://example.test/a/"><before/><p:claim ID="early" xml:base="../b/"><!--omitted--><inner Id="late" xml:base="c/">text &amp; more</inner></p:claim><after/></r>"#;
    for method in [
        C14n::C14n10,
        C14n::C14n10Comments,
        C14n::C14n11,
        C14n::C14n11Comments,
        C14n::Exclusive,
        C14n::ExclusiveComments,
    ] {
        for uris in [&["", "#late", "#early"][..], &["#early", "#late", ""][..]] {
            let options = options(method, uris);
            let (event_signature, cpu) = sign(input, &options)?;
            let doc = Document::parse(StringEventReader::from_str(input))?;
            let general = Cpu::default().drive(dsig::sign(&doc, options)?)?;
            assert_eq!(event_signature.to_xml(), general.to_xml(), "{method:?}");
            assert_eq!(cpu.starts, 3);
            assert_eq!(cpu.finishes, 3);
            assert_eq!(cpu.max_live, 3);
            let verified = verify(input, &event_signature, &mut Cpu::default())?;
            assert!(verified.is_valid());
            assert_eq!(verified.references().len(), 3);
            for (reference, uri) in verified.references().iter().zip(uris) {
                assert_eq!(reference.uri(), *uri);
                assert!(reference.end_event() > reference.start_event());
            }
        }
    }
    Ok(())
}

#[test]
fn subtree_events_match_general_verification_and_hide_coverage_on_tampering() -> Result<()> {
    let input = "<r><claim Id='c'>good</claim><other/></r>";
    let (signature, _) = sign(input, &options(C14n::C14n10, &["#c"]))?;
    let combined = Document::parse(StringEventReader::from_str(
        &(format!("<container>{input}{}</container>", signature.to_xml())),
    ))?;
    let general = Cpu::default().drive(dsig::verify_first(&combined)?)?;
    assert!(general.is_valid());
    let invalid = verify(
        "<r><claim Id='c'>bad</claim><other/></r>",
        &signature,
        &mut Cpu::default(),
    )?;
    assert!(!invalid.is_valid());
    assert!(invalid.signature_valid());
    assert!(!invalid.references_valid());
    assert_eq!(invalid.references(), []);
    assert_error(
        verify(
            "<r><claim Id='c'>good</claim><other Id='c'/></r>",
            &signature,
            &mut Cpu::default(),
        ),
        "duplicate element ID",
    );
    assert_error(
        verify("<r><other/></r>", &signature, &mut Cpu::default()),
        "reference did not match a complete payload subtree",
    );
    Ok(())
}

#[test]
#[expect(
    clippy::panic,
    reason = "assert the exact authentication request and completion variants"
)]
fn authentication_precedes_payload_and_failed_authentication_never_starts_digests() -> Result<()> {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""]))?;
    let metadata = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let memory = GlobalPool::new();
    let step = metadata.verify_events(&memory)?;
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = step else {
        panic!("authenticate first")
    };
    let SignatureStep::Complete(mut verifier) = request.provide(false)? else {
        panic!("no payload requests")
    };
    assert!(!verifier.signature_valid());
    assert_error(
        verifier.push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        })),
        "cannot feed payload to an unauthenticated signature",
    );
    let consumed = atomic::AtomicBool::new(false);
    let events = core::iter::once_with(|| {
        consumed.store(true, atomic::Ordering::Relaxed);
        XmlEvent::new(EventKind::StartDocument { declaration: None })
    });
    assert_error(
        verifier.push_many(events),
        "cannot feed payload to an unauthenticated signature",
    );
    assert!(!consumed.load(atomic::Ordering::Relaxed));
    let invalid = Cpu::default().drive(verifier.finish()?)?;
    assert!(!invalid.is_valid());
    assert_eq!(invalid.references(), []);
    Ok(())
}

#[test]
fn event_signing_requires_both_signed_info_methods() {
    let memory = GlobalPool::new();
    let missing = SigningOptions::default()
        .with_detached_signature()
        .with_references(vec![SignReference::new("", DigestMethod::Sha256)]);
    exact_error(
        dsig::sign_events(missing.clone(), &memory),
        "sign requires a canonicalization method",
    );
    exact_error(
        dsig::sign_events(
            missing.with_canonicalization_method(C14n::Exclusive),
            &memory,
        ),
        "sign requires a signature method",
    );
}

#[test]
fn compiling_metadata_requires_a_root_element() {
    exact_error(
        SignatureForStreaming::compile(crate::tiny_document::TinyDocument::empty()),
        "standalone signature metadata is missing its root",
    );
}

#[test]
fn profile_rejections_happen_before_payload_consumption() -> Result<()> {
    let memory = GlobalPool::new();
    for uri in ["https://example.test/data", "#", "#xpointer(/)", "#a%20b"] {
        assert_error(
            dsig::sign_events(options(C14n::Exclusive, &[uri]), &memory),
            "require an empty URI or a bare #id reference",
        );
    }
    assert_error(
        dsig::sign_events(
            SigningOptions::new(C14n::Exclusive, SignatureMethod::RsaSha256)
                .with_references(vec![SignReference::new("", DigestMethod::Sha256)]),
            &memory,
        ),
        "requires explicit detached signature placement",
    );
    assert_error(
        dsig::sign_events(
            options(C14n::Exclusive, &[""]).with_references(vec![
                SignReference::new("", DigestMethod::Sha256).with_enveloped(true),
            ]),
            &memory,
        ),
        "does not support enveloped transforms",
    );
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""]))?;
    let unsupported = signature.to_xml().replace(
        "<ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#",
        "<ds:Transform Algorithm=\"http://www.w3.org/TR/1999/REC-xpath-19991116",
    );
    assert_error(
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(&unsupported))?),
        "unsupported canonicalization algorithm",
    );
    assert_error(
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
            &(format!("<wrapper>{}</wrapper>", signature.to_xml())),
        ))?),
        "requires standalone ds:Signature metadata",
    );
    let parameterized = signature.to_xml().replace("</ds:CanonicalizationMethod>",
        "<ec:InclusiveNamespaces xmlns:ec='http://www.w3.org/2001/10/xml-exc-c14n#' PrefixList='p'/></ds:CanonicalizationMethod>");
    assert_error(
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
            &parameterized,
        ))?),
        "unsupported streaming signature metadata structure or method parameters",
    );
    let malformed = signature.to_xml().replace(
        "</ds:SignedInfo>",
        "<ds:SignatureValue>AA==</ds:SignatureValue></ds:SignedInfo>",
    );
    assert_error(
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(&malformed))?),
        "unsupported streaming signature metadata structure or method parameters",
    );
    Ok(())
}

#[test]
fn streaming_metadata_carries_a_checked_hmac_output_length() -> Result<()> {
    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""]))?;
    let xml = signature.to_xml();
    let method_start = xml.find("<ds:SignatureMethod").unwrap();
    let method_end = xml.find("</ds:SignatureMethod>").unwrap() + "</ds:SignatureMethod>".len();
    let value_start = xml.find("<ds:SignatureValue>").unwrap() + "<ds:SignatureValue>".len();
    let value_end = xml.find("</ds:SignatureValue>").unwrap();
    let compile = |parameters: &str, value: &str| -> Result<SignatureForStreaming> {
        let variant = format!(
            "{}<ds:SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#hmac-sha1\">{parameters}</ds:SignatureMethod>{}{value}{}",
            &xml[..method_start],
            &xml[method_end..value_start],
            &xml[value_end..],
        );
        SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(&variant))?)
    };
    let ten_bytes = "AAAAAAAAAAAAAA==";
    let memory = GlobalPool::new();
    let metadata = compile("<ds:HMACOutputLength>80</ds:HMACOutputLength>", ten_bytes)?;
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = metadata.verify_events(&memory)?
    else {
        panic!("authenticate first")
    };
    assert_eq!(request.hmac_output_length(), Some(80));
    assert_eq!(request.signature().len(), 10);
    assert_error(
        compile(
            "<ds:HMACOutputLength>72</ds:HMACOutputLength>",
            "AAAAAAAAAAAA",
        ),
        "HMACOutputLength is below the minimum for its HMAC method",
    );
    for parameters in [
        "<ds:HMACOutputLength>80</ds:HMACOutputLength>".repeat(2),
        "<ds:HMACOutputLength><ds:Value/>80</ds:HMACOutputLength>".to_owned(),
    ] {
        assert_error(
            compile(&parameters, ten_bytes),
            "unsupported streaming signature metadata structure or method parameters",
        );
    }
    Ok(())
}

#[test]
#[expect(
    clippy::panic,
    reason = "the namespace fixture must produce a start-element event"
)]
fn invalid_namespace_context_and_depth_limits_are_explicit_terminal_errors() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    let mut reader =
        StringEventReader::from_str_with_options("<p:r xmlns:p='urn:actual'/>", &reader_options());
    let start = next_event(&mut reader)?;
    cpu.drive(signer.push(&start)?)?;
    let original = next_event(&mut reader)?;
    let EventKind::StartElement {
        mut name,
        attributes,
        namespaces,
        empty,
    } = original.kind()
    else {
        panic!("root")
    };
    name.namespace = Some("urn:wrong");
    let root = XmlEvent::new(EventKind::StartElement {
        name,
        attributes,
        namespaces,
        empty,
    });
    assert_error(signer.push(&root), "namespace context does not match");
    assert_error(signer.finish(), "namespace context does not match");

    let input = format!("{}{}", "<r>".repeat(257), "</r>".repeat(257));
    let mut reader = StringEventReader::from_str_with_options(&input, &reader_options());
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    let mut failure = None;
    while let Some(event) = reader.next_event() {
        match signer.push(&event?) {
            Ok(step) => {
                cpu.drive(step)?;
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let failure = failure.expect("the 257th nested element exceeds the depth limit");
    assert_eq!(
        failure.context(),
        Some("streaming signature depth limit exceeded")
    );
    assert_eq!(signer.finish().unwrap_err(), failure);

    let mut reader = StringEventReader::from_str_with_options(
        "<!DOCTYPE r><r/>",
        &reader_options().with_dtd(DtdPolicy::Parse),
    );
    let mut signer = dsig::sign_events(config, &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(&next_event(&mut reader)?)?)?;
    let doctype = next_event(&mut reader)?;
    assert!(matches!(doctype.kind(), EventKind::Doctype(_)));
    let error = signer
        .push(&doctype)
        .expect_err("streaming signature sessions must reject DOCTYPE events");
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    assert_eq!(
        error.context(),
        Some("signature readers require DTD prohibition")
    );

    let (signature, _) = sign("<r/>", &options(C14n::Exclusive, &[""]))?;
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &signature.to_xml(),
    ))?)?;
    let mut verifier_reader = StringEventReader::from_str_with_options(
        "<!DOCTYPE r><r/>",
        &reader_options().with_dtd(DtdPolicy::Parse),
    );
    let mut verifier_cpu = Cpu::default();
    let mut verifier = verifier_cpu.drive(plan.verify_events(&memory)?)?;
    verifier_cpu.drive(verifier.push(&next_event(&mut verifier_reader)?)?)?;
    let doctype = next_event(&mut verifier_reader)?;
    let error = verifier
        .push(&doctype)
        .expect_err("streaming signature verifiers must reject DOCTYPE events");
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    assert_eq!(
        error.context(),
        Some("signature readers require DTD prohibition")
    );
    Ok(())
}

#[test]
#[expect(
    clippy::panic,
    reason = "assert the exact digest-start and digest-update request boundaries"
)]
fn cancellation_provider_failure_and_malformed_event_order_are_terminal() -> Result<()> {
    let memory = GlobalPool::new();
    let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
    let config = options(C14n::Exclusive, &[""]);
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    drop(signer.push(&event)?);
    assert_eq!(
        signer.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    drop(signer.push(&event)?);
    assert_eq!(
        signer.push(&event).unwrap_err().category(),
        ErrorCategory::Cancelled
    );
    assert_eq!(
        signer.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = signer.push(&event)? else {
        panic!("digest start")
    };
    let failure = Error::well_formedness(Position::START).with_context("provider offline");
    assert_error(request.fail(failure), "provider offline");
    assert_error(signer.push(&event), "provider offline");
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    assert_error(
        signer.push(&XmlEvent::new(EventKind::EndDocument)),
        "unexpected XML event",
    );
    assert_error(signer.push(&event), "unexpected XML event");

    let mut signer = dsig::sign_events(config, &memory)?;
    let mut cpu = Cpu::default();
    let mut reader = StringEventReader::from_str_with_options("<r></r>", &reader_options());
    let start = next_event(&mut reader)?;
    cpu.drive(signer.push(&start)?)?;
    cpu.drive(signer.push(&next_event(&mut reader)?)?)?;
    // Small canonical output is held until the pending digest update fills.
    let text = "x".repeat(4096);
    let text = XmlEvent::text(&text);
    let SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) = signer.push(&text)? else {
        panic!("first canonical output");
    };
    drop(request);
    assert_error(
        signer.push(&XmlEvent::new(EventKind::EndDocument)),
        "cancelled",
    );
    assert_error(signer.finish(), "cancelled");
    Ok(())
}

#[test]
#[expect(
    clippy::panic,
    reason = "the child fixture must produce a start-element event"
)]
fn partial_document_and_mismatched_end_tags_never_complete() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let mut signer = dsig::sign_events(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    crate::owned_events::event_fixture!(events, "<r><x/></r>");
    let start = &events[0];
    cpu.drive(signer.push(start)?)?;
    let root = &events[1];
    cpu.drive(signer.push(root)?)?;
    assert_error(signer.finish(), "incomplete");
    let mut signer = dsig::sign_events(config, &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(start)?)?;
    cpu.drive(signer.push(root)?)?;
    let EventKind::StartElement { name, .. } = events[2].kind() else {
        panic!("child")
    };
    assert_error(
        signer.push(&XmlEvent::end_element(name)),
        "mismatched end element",
    );
    assert_error(signer.finish(), "mismatched end element");
    Ok(())
}

#[test]
fn large_single_text_event_uses_bounded_independent_incremental_contexts() -> Result<()> {
    fn run(size: usize) -> Result<Cpu> {
        let memory = GlobalPool::new();
        let config = options(C14n::Exclusive, &["", "#root"]);
        let mut signer = dsig::sign_events(config, &memory)?;
        let mut cpu = Cpu::default();
        let mut reader =
            StringEventReader::from_str_with_options("<r Id='root'/>", &reader_options());
        for _ in 0..2 {
            let event = next_event(&mut reader)?;
            cpu.drive(signer.push(&event)?)?;
        }
        let text = "a&<é".repeat(size);
        let event = XmlEvent::text(&text);
        cpu.drive(signer.push(&event)?)?;
        while let Some(event) = reader.next_event() {
            cpu.drive(signer.push(&event?)?)?;
        }
        cpu.drive(signer.finish()?)?;
        Ok(cpu)
    }
    let small = run(10)?;
    let large = run(256_000)?;
    assert_eq!((small.starts, small.finishes, small.max_live), (2, 2, 2));
    assert_eq!((large.starts, large.finishes, large.max_live), (2, 2, 2));
    assert!(large.updates > small.updates * 10);
    assert!(large.max_update <= 65_536);
    Ok(())
}

#[test]
fn comments_follow_reference_uri_semantics_and_trailing_content_is_checked() -> Result<()> {
    let (signature, _) = sign(
        "<r Id='r'><!--one-->text</r>",
        &options(C14n::C14n11Comments, &["", "#r"]),
    )?;
    assert!(
        verify(
            "<r Id='r'><!--two-->text</r>",
            &signature,
            &mut Cpu::default()
        )?
        .is_valid()
    );
    assert!(
        !verify(
            "<r Id='r'><!--one-->text</r><?after changed?>",
            &signature,
            &mut Cpu::default()
        )?
        .is_valid()
    );
    let mut cpu = Cpu::default();
    cpu.corrupt_digest = true;
    let invalid = verify("<r Id='r'><!--one-->text</r>", &signature, &mut cpu)?;
    assert!(!invalid.is_valid());
    assert_eq!(invalid.references(), []);
    Ok(())
}

#[test]
fn mixed_algorithms_route_starts_updates_and_answers_in_encounter_order() {
    let fixture = fixture(1);
    let prepared = fixture.prepare();
    let events = prepared.events();
    for entries in [
        [
            ("#b", DigestMethod::Sha256),
            ("", DigestMethod::Sha512),
            ("#a", DigestMethod::Sha512),
        ],
        [
            ("#a", DigestMethod::Sha256),
            ("#b", DigestMethod::Sha512),
            ("", DigestMethod::Sha256),
        ],
    ] {
        let config = options(C14n::Exclusive, &[]).with_references(entries.iter().map(
            |(uri, algorithm)| {
                SignReference::new(*uri, algorithm.clone())
                    .with_canonicalization_method(C14n::Exclusive)
            },
        ));
        let (signature, cpu) = sign_sequence(&events, &config);
        let expected_order = if entries[0].0 == "#b" {
            [1, 2, 0]
        } else {
            [2, 0, 1]
        };
        let expected: Vec<_> = expected_order
            .into_iter()
            .map(|id| (id, entries[id].1.as_str().to_owned()))
            .collect();
        assert_eq!(cpu.start_log, expected);
        assert_eq!(
            cpu.finish_log.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        for (id, (uri, _)) in entries.iter().enumerate() {
            let expected = match *uri {
                "" => {
                    "<?pre x?>\n<r><a Id=\"a\"><b Id=\"b\">abcd</b></a><c Id=\"c\"></c></r>\n<?post y?>"
                }
                "#a" => "<a Id=\"a\"><b Id=\"b\">abcd</b></a>",
                "#b" => "<b Id=\"b\">abcd</b>",
                _ => unreachable!(),
            };
            assert_eq!(cpu.payloads[&id], expected.as_bytes());
        }
        let mut verified_cpu = Cpu::default();
        assert!(verify_sequence(&events, &signature, &mut verified_cpu).is_valid());
        assert_eq!(verified_cpu.start_log, expected);
        assert_eq!(verified_cpu.payloads, cpu.payloads);
        assert_eq!(verified_cpu.finish_log, cpu.finish_log);
    }
}

#[test]
fn refused_incremental_algorithm_preserves_error_in_failed_session() {
    let memory = GlobalPool::new();
    for uri in ["", "#a"] {
        let config = options(C14n::Exclusive, &[]).with_references(vec![
            SignReference::new(uri, DigestMethod::from_uri("urn:refused"))
                .with_canonicalization_method(C14n::Exclusive),
        ]);
        let mut signer = dsig::sign_events(config, &memory).unwrap();
        let mut reader = StringEventReader::from_str_with_options("<a Id='a'/>", &reader_options());
        let mut cpu = Cpu::default();
        loop {
            let event = reader.next_event().unwrap().unwrap();
            match cpu.drive(signer.push(&event).unwrap()) {
                Ok(()) => {}
                Err(error) => {
                    assert_eq!(
                        error.context(),
                        Some("test caller refused digest algorithm")
                    );
                    assert_eq!(error.position(), Position::new(123, 7, 9));
                    assert!(error.is_well_formedness());
                    break;
                }
            }
        }
        assert_eq!(cpu.starts, 0);
        exact_error(
            signer.push(&XmlEvent::new(EventKind::EndDocument)),
            "test caller refused digest algorithm",
        );
        exact_error(signer.finish(), "test caller refused digest algorithm");
    }
}

#[test]
fn attributes_namespaces_and_shared_borrowed_context_exact_boundaries() {
    for count in [0, 4096, 4097] {
        for namespace in [false, true] {
            let names: Vec<_> = (0..count).map(|index| format!("n{index}")).collect();
            let mut attributes = Vec::new();
            let mut namespaces = Vec::new();
            for local in &names {
                if namespace {
                    namespaces.push(NamespaceBinding {
                        prefix: Some(local.as_str()),
                        uri: "urn:x",
                    });
                } else {
                    attributes.push(Attribute {
                        name: XmlName::new(local),
                        value: "",
                    });
                }
            }
            let event = root()
                .with_attributes(&attributes)
                .unwrap()
                .with_namespaces(&namespaces)
                .unwrap();
            admit_root(
                &event,
                (count > 4096)
                    .then_some("streaming signature attribute or namespace count limit exceeded"),
            );
        }
    }
    for extra in [0, 1] {
        let shared = "x".repeat(1024 * 1024 - 64);
        let final_value = format!("{shared}{}", "x".repeat(extra));
        let names: Vec<_> = (0..4).map(|index| format!("a{index}")).collect();
        let attributes: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(index, local)| Attribute {
                name: XmlName {
                    local,
                    namespace: Some(XML_NS),
                    prefix: Some("xml"),
                },
                value: if index == 3 {
                    final_value.as_str()
                } else {
                    shared.as_str()
                },
            })
            .collect();
        let event = root().with_attributes(&attributes).unwrap();
        admit_root(
            &event,
            (extra == 1).then_some("streaming signature open-element context limit exceeded"),
        );
    }
    // Only 1 MiB of input storage backs a logical 4 GiB of attribute values.
    let shared = "x".repeat(MIB);
    let names: Vec<_> = (0..4096).map(|index| format!("a{index}")).collect();
    let attributes: Vec<_> = names
        .iter()
        .map(|local| Attribute {
            name: XmlName {
                local,
                namespace: Some(XML_NS),
                prefix: Some("xml"),
            },
            value: &shared,
        })
        .collect();
    let event = root().with_attributes(&attributes).unwrap();
    admit_root(
        &event,
        Some("streaming signature open-element context limit exceeded"),
    );
}

#[test]
fn repeated_references_preserve_reference_major_order_across_large_event_chunks() {
    let memory = GlobalPool::new();
    let event = root();
    let mut signer = dsig::sign_events(
        options(C14n::Exclusive, &["", ""])
            .with_output_chunk_size(NonZeroUsize::new(4096).unwrap()),
        &memory,
    )
    .unwrap();
    let mut cpu = Cpu::default();
    cpu.drive(
        signer
            .push(&XmlEvent::new(EventKind::StartDocument {
                declaration: None,
            }))
            .unwrap(),
    )
    .unwrap();
    cpu.drive(signer.push(&event).unwrap()).unwrap();
    let text = "x".repeat(8192);
    cpu.drive(signer.push(&XmlEvent::text(&text)).unwrap())
        .unwrap();
    cpu.drive(
        signer
            .push(&XmlEvent::end_element(XmlName::new("r")))
            .unwrap(),
    )
    .unwrap();
    cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument)).unwrap())
        .unwrap();
    cpu.drive(signer.finish().unwrap()).unwrap();
    assert_eq!(
        cpu.request_order,
        [
            ("start", 0),
            ("start", 1),
            ("update", 0),
            ("update", 0),
            ("update", 0),
            ("update", 1),
            ("update", 1),
            ("update", 1),
            ("update", 0),
            ("update", 1),
            ("finish", 0),
            ("finish", 1),
        ]
    );
    assert_eq!(cpu.payloads[&0], cpu.payloads[&1]);
    assert_eq!(cpu.max_update, 4096);
}

#[test]
fn small_canonical_events_share_digest_updates() -> Result<()> {
    let xml = format!("<r>{}</r>", "<a>x</a>".repeat(1000));
    let (_, cpu) = sign(&xml, &options(C14n::Exclusive, &[""]))?;
    assert_eq!(cpu.payloads[&0], xml.as_bytes());
    assert_eq!(cpu.updates, 2);
    assert!(cpu.max_update <= 4096);
    Ok(())
}

#[test]
fn namespace_shadowing_undeclaration_and_sibling_rollback_preserve_apex_bytes() {
    let input = "<r xmlns='urn:one' xmlns:p='urn:p1' xml:lang='en'><a xmlns='urn:two' xmlns:p='urn:p2'><p:x Id='a'/></a><b xmlns=''><x Id='b'/></b><p:x Id='c'/></r>";
    for method in [
        C14n::C14n10,
        C14n::C14n10Comments,
        C14n::C14n11,
        C14n::C14n11Comments,
        C14n::Exclusive,
        C14n::ExclusiveComments,
    ] {
        let config = options(method, &["", "#a", "#b", "#c"]);
        let (signature, _) = sign(input, &config).unwrap();
        let document = Document::parse(StringEventReader::from_str(input)).unwrap();
        let general = Cpu::default()
            .drive(dsig::sign(&document, config).unwrap())
            .unwrap();
        assert_eq!(signature.to_xml(), general.to_xml(), "{method:?}");
        assert!(
            verify(input, &signature, &mut Cpu::default())
                .unwrap()
                .is_valid()
        );
    }
}

#[test]
fn event_signer_new_and_manually_constructed_cdata_entity_ref_and_doctype_events() -> Result<()> {
    use exemel::dsig::EventSigner;
    use exemel::model::{DoctypeInfo, XmlText};

    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let expected = sign("<r>payload</r>", &config)?.0;

    // EventSigner::new + manually constructed CData event (non-lending translate_public path).
    let mut signer = EventSigner::new(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(&XmlEvent::new(EventKind::StartDocument {
        declaration: None,
    }))?)?;
    cpu.drive(signer.push(&root())?)?;
    cpu.drive(signer.push(&XmlEvent::new(EventKind::CData("payload")))?)?;
    cpu.drive(signer.push(&XmlEvent::end_element(XmlName::new("r")))?)?;
    cpu.drive(signer.push(&XmlEvent::new(EventKind::EndDocument))?)?;
    assert_eq!(cpu.drive(signer.finish()?)?.to_xml(), expected.to_xml());

    // Manually constructed EntityReference event must be rejected after translation.
    let mut entity_signer = EventSigner::new(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(entity_signer.push(&XmlEvent::new(EventKind::StartDocument {
        declaration: None,
    }))?)?;
    cpu.drive(entity_signer.push(&root())?)?;
    let entity_err = entity_signer
        .push(&XmlEvent::new(EventKind::EntityReference("ent")))
        .and_then(|step| cpu.drive(step))
        .expect_err("entity reference must be rejected");
    assert_eq!(entity_err.category(), ErrorCategory::InvalidInput);

    // Manually constructed Doctype event must be rejected after translation.
    let mut doctype_signer = EventSigner::new(config, &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(
        doctype_signer.push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        }))?,
    )?;
    let doctype = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
        name: XmlText::from("r"),
        public_id: None,
        system_id: None,
    }));
    let doctype_err = doctype_signer
        .push(&doctype)
        .and_then(|step| cpu.drive(step))
        .expect_err("doctype must be rejected");
    assert_eq!(doctype_err.category(), ErrorCategory::UnsupportedFeature);
    Ok(())
}
