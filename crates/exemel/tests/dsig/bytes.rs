//! Byte-input signing and verification sessions.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::support::events::{Cpu, assert_error, options, sign, verify};
use std::iter;

use bytesbuf::mem::GlobalPool;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dsig::{
    self, CanonicalizationMethod as C14n, CryptoRequest, Signature, SignatureForStreaming,
    SignatureStep,
};
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};
use exemel::{Error, Position, Result};

fn sign_chunks(
    bytes: &[u8],
    chunk_size: usize,
    config: &dsig::SigningOptions,
) -> Result<Signature> {
    let memory = GlobalPool::new();
    let mut signer = dsig::sign_bytes(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push([])?)?;
    for chunk in bytes.chunks(chunk_size) {
        cpu.drive(signer.push(chunk)?)?;
        cpu.drive(signer.push([])?)?;
    }
    let signature = cpu.drive(signer.finish()?)?;
    assert_eq!(cpu.starts, config.references().len());
    assert_eq!(cpu.finishes, config.references().len());
    assert!(cpu.max_update <= 65_536);
    Ok(signature)
}

fn verify_chunks(
    bytes: &[u8],
    chunk_size: usize,
    signature: &Signature,
) -> Result<dsig::StreamVerification> {
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let memory = GlobalPool::new();
    let mut cpu = Cpu::default();
    let mut verifier = cpu.drive(plan.verify_bytes(&memory)?)?;
    assert!(verifier.signature_valid());
    for chunk in bytes.chunks(chunk_size) {
        cpu.drive(verifier.push(chunk)?)?;
    }
    cpu.drive(verifier.finish()?)
}

fn utf16(xml: &str, little: bool, bom: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if bom {
        bytes.extend_from_slice(if little { &[0xff, 0xfe] } else { &[0xfe, 0xff] });
    }
    for unit in xml.encode_utf16() {
        let encoded = if little {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        };
        bytes.extend_from_slice(&encoded);
    }
    bytes
}

fn cancel(mut step: SignatureStep<'_, ()>, update: bool, fail: bool) -> Result<()> {
    let failure =
        Error::well_formedness(Position::new(31, 2, 3)).with_context("crypto unavailable");
    if update {
        let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = step else {
            panic!("digest start");
        };
        step = request.provide(())?;
        assert!(matches!(
            &step,
            SignatureStep::Crypto(CryptoRequest::DigestUpdate(_))
        ));
    } else {
        assert!(matches!(
            &step,
            SignatureStep::Crypto(CryptoRequest::DigestStart(_))
        ));
    }
    if fail {
        let actual = match step {
            SignatureStep::Crypto(CryptoRequest::DigestStart(request)) => {
                request.fail(failure.clone())
            }
            SignatureStep::Crypto(CryptoRequest::DigestUpdate(request)) => {
                request.fail(failure.clone())
            }
            _ => panic!("digest request"),
        };
        assert_eq!(actual.expect_err("provider failure"), failure);
    } else {
        drop(step);
    }
    Ok(())
}

#[test]
fn encoded_signature_limits_count_source_bytes_not_decoded_utf8() -> Result<()> {
    let mut latin = b"<?xml version='1.0' encoding='ISO-8859-1'?><r>".to_vec();
    latin.extend([0xe9; 32]);
    latin.extend_from_slice(b"</r>");
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("<r>value</r>".encode_utf16().flat_map(u16::to_le_bytes));
    let memory = GlobalPool::new();
    let config = options(C14n::C14n10, &[""]);
    for bytes in [latin, utf16] {
        let signature = sign_chunks(&bytes, bytes.len(), &config)?;
        let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
            &signature.to_xml(),
        ))?)?;
        for chunk_size in [1, bytes.len()] {
            for limit in [bytes.len(), bytes.len() - 1] {
                let options = ReaderOptions::default()
                    .with_dtd(DtdPolicy::Prohibit)
                    .with_max_document_size(limit);
                let signed = (|| -> Result<Signature> {
                    let mut signer =
                        dsig::sign_bytes_with_options(config.clone(), &options, &memory)?;
                    let mut cpu = Cpu::default();
                    for chunk in bytes.chunks(chunk_size) {
                        cpu.drive(signer.push(chunk)?)?;
                    }
                    cpu.drive(signer.finish()?)
                })();
                let verified = (|| -> Result<bool> {
                    let mut cpu = Cpu::default();
                    let mut verifier =
                        cpu.drive(plan.verify_bytes_with_options(&options, &memory)?)?;
                    for chunk in bytes.chunks(chunk_size) {
                        cpu.drive(verifier.push(chunk)?)?;
                    }
                    Ok(cpu.drive(verifier.finish()?)?.is_valid())
                })();
                if limit == bytes.len() {
                    assert_eq!(signed?.to_xml(), signature.to_xml());
                    assert!(verified?);
                } else {
                    assert_eq!(signed.unwrap_err().category(), ErrorCategory::ResourceLimit);
                    assert_eq!(
                        verified.unwrap_err().category(),
                        ErrorCategory::ResourceLimit
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn owned_as_ref_input_survives_crypto_suspension() -> Result<()> {
    struct Input(Vec<u8>);
    impl AsRef<[u8]> for Input {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let memory = GlobalPool::new();
    let config = options(C14n::C14n10, &[""]);
    let mut signer = dsig::sign_bytes(config, &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(Input(b"<r>payload</r>".to_vec()))?)?;
    let signature = cpu.drive(signer.finish()?)?;
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let mut cpu = Cpu::default();
    let mut verifier = cpu.drive(plan.verify_bytes(&memory)?)?;
    cpu.drive(verifier.push(Input(b"<r>payload</r>".to_vec()))?)?;
    assert!(cpu.drive(verifier.finish()?)?.is_valid());
    Ok(())
}

#[test]
fn caller_crypto_failures_are_retained_by_event_and_byte_sessions() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::C14n10, &[""]);
    let original =
        Error::resource_limit(Position::new(17, 2, 3)).with_context("caller crypto quota");
    let mut bytes = dsig::sign_bytes(config.clone(), &memory)?;
    let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = bytes.push(b"<r/>")? else {
        panic!("digest start request");
    };
    assert_eq!(request.fail(original.clone()).unwrap_err(), original);
    assert_eq!(bytes.push(b"").unwrap_err(), original);
    assert_eq!(bytes.finish().unwrap_err(), original);
    let mut events = dsig::sign_events(config, &memory)?;
    let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    let SignatureStep::Crypto(CryptoRequest::DigestStart(request)) = events.push(&start)? else {
        panic!("digest start request");
    };
    assert_eq!(request.fail(original.clone()).unwrap_err(), original);
    assert_eq!(events.push(&start).unwrap_err(), original);
    assert_eq!(events.finish().unwrap_err(), original);
    Ok(())
}

#[test]
fn all_modes_and_reference_orders_match_events_and_navigators() -> Result<()> {
    let xml = "<r xmlns='urn:r' xmlns:p='urn:p' xml:lang='en' xml:id='outer' xml:base='https://example.test/a/'><p:c Id='early' xml:base='../b/'><inner Id='late'>caf\u{e9}\r\n&amp; more<!--omit--></inner></p:c></r>";
    for method in [
        C14n::C14n10,
        C14n::C14n10Comments,
        C14n::C14n11,
        C14n::C14n11Comments,
        C14n::Exclusive,
        C14n::ExclusiveComments,
    ] {
        for uris in [&["", "#early", "#late"][..], &["#late", "#early", ""][..]] {
            let config = options(method, uris);
            let expected = sign(xml, &config)?.0;
            let doc = Document::parse(StringEventReader::from_str(xml))?;
            let navigator = Cpu::default().drive(dsig::sign(&doc, config.clone())?)?;
            assert_eq!(expected.to_xml(), navigator.to_xml());
            for size in [1, 2, 7, 8192] {
                let actual = sign_chunks(xml.as_bytes(), size, &config)?;
                assert_eq!(
                    actual.to_xml(),
                    expected.to_xml(),
                    "{method:?}, chunk {size}"
                );
                let verified = verify_chunks(xml.as_bytes(), size, &actual)?;
                assert!(verified.is_valid());
                assert_eq!(verified.references().len(), uris.len());
                for (reference, uri) in verified.references().iter().zip(uris) {
                    assert_eq!(reference.uri(), *uri);
                    assert!(reference.end_event() > reference.start_event());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn encodings_and_every_two_chunk_split_preserve_signature_bytes() -> Result<()> {
    let xml = "<r>caf\u{e9} \u{20ac}\r\n&amp; x</r>";
    let config = options(C14n::C14n11, &[""]);
    let expected = sign(xml, &config)?.0;
    let wide = format!("<?xml version='1.0' encoding='UTF-16'?>{xml}");
    let mut utf8 = vec![0xef, 0xbb, 0xbf];
    utf8.extend_from_slice(xml.as_bytes());
    let mut sources = vec![
        utf8,
        b"<?xml version='1.0' encoding='windows-1252'?><r>caf\xe9 \x80\r\n&amp; x</r>".to_vec(),
    ];
    for little in [false, true] {
        for bom in [false, true] {
            sources.push(utf16(&wide, little, bom));
        }
    }
    for source in sources {
        assert!(verify_chunks(&source, 1, &expected)?.is_valid());
        let memory = GlobalPool::new();
        for split in 0..=source.len() {
            let mut signer = dsig::sign_bytes(config.clone(), &memory)?;
            let mut cpu = Cpu::default();
            cpu.drive(signer.push(&source[..split])?)?;
            cpu.drive(signer.push(&source[split..])?)?;
            let actual = cpu.drive(signer.finish()?)?;
            assert_eq!(actual.to_xml(), expected.to_xml(), "split {split}");
        }
    }
    let astral = "<r>\u{1f642}</r>";
    let encoded = utf16(astral, true, true);
    assert_eq!(
        sign_chunks(&encoded, 1, &config)?.to_xml(),
        sign(astral, &config)?.0.to_xml(),
    );
    Ok(())
}

#[test]
fn authentication_failure_prevents_even_parsing_the_payload() -> Result<()> {
    let signature = sign("<r/>", &options(C14n::Exclusive, &[""]))?.0;
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let memory = GlobalPool::new();
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = plan.verify_bytes(&memory)? else {
        panic!("authenticate metadata first");
    };
    let SignatureStep::Complete(mut verifier) = request.provide(false)? else {
        panic!("no digest requests for invalid metadata");
    };
    assert!(!verifier.signature_valid());
    assert_error(verifier.push([0xff]), "cannot feed payload");
    let SignatureStep::Complete(result) = verifier.finish()? else {
        panic!("no crypto requests for invalid metadata");
    };
    assert!(!result.is_valid());
    assert!(!result.signature_valid());
    assert!(!result.references_valid());
    assert_eq!(result.references(), []);
    Ok(())
}

#[test]
fn tampering_and_missing_or_duplicate_ids_never_release_coverage() -> Result<()> {
    let original = "<r><c Id='c'>good</c><other/></r>";
    let signature = sign(original, &options(C14n::Exclusive, &["#c"]))?.0;
    let changed = original.replace("good", "bad");
    let result = verify_chunks(changed.as_bytes(), 3, &signature)?;
    assert!(result.signature_valid());
    assert!(!result.references_valid());
    assert!(!result.is_valid());
    assert_eq!(result.references(), []);
    assert_error(
        verify_chunks(b"<r/>", 1, &signature),
        "reference did not match",
    );
    assert_error(
        verify_chunks(b"<r><c Id='c'/><other Id='c'/></r>", 5, &signature),
        "duplicate element ID",
    );
    let unchanged = verify_chunks(original.as_bytes(), original.len(), &signature)?;
    assert_eq!(
        unchanged,
        verify(original, &signature, &mut Cpu::default())?
    );
    Ok(())
}

#[test]
fn malformed_and_truncated_inputs_fail_without_a_signature_or_verdict() -> Result<()> {
    let config = options(C14n::Exclusive, &[""]);
    let signature = sign("<r/>", &config)?.0;
    let sources: &[&[u8]] = &[
        b"",
        b"<r>",
        b"<r></wrong>",
        b"<r/><s/>",
        b"<r/><!--",
        b"<r>&bogus;</r>",
        b"<r>\xff</r>",
        b"<r>\xe2",
        b"<r/>\xe2",
        &[0xff, 0xfe, b'<'],
        b"<!DOCTYPE r><r/>",
        b"<!DOCTYPE r SYSTEM 'https://example.invalid/forbidden'><r/>",
        b"<!DOCTYPE r [<!ENTITY x 'replacement'>]><r>&x;</r>",
        b"<?xml version='1.0' encoding='unknown'?><r/>",
        b"\xef\xbb\xbf<?xml version='1.0' encoding='UTF-16'?><r/>",
    ];
    for source in sources {
        for size in [1, 8192] {
            assert!(sign_chunks(source, size, &config).is_err(), "{source:?}");
            assert!(
                verify_chunks(source, size, &signature).is_err(),
                "{source:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn parser_options_are_checked_before_crypto_and_limits_are_preserved() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let signature = sign("<r/>", &config)?.0;
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    let safe = ReaderOptions::default().with_dtd(DtdPolicy::Prohibit);
    for invalid in [
        ReaderOptions::default(),
        safe.with_dtd(DtdPolicy::Validate),
        safe.with_namespaces(false),
        safe.with_entity_references_as_events(true),
        safe.with_recover(true),
    ] {
        assert_eq!(
            dsig::sign_bytes_with_options(config.clone(), &invalid, &memory)
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature,
        );
        assert_eq!(
            plan.verify_bytes_with_options(&invalid, &memory)
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature,
        );
    }
    for (limits, bytes) in [
        (safe.with_max_depth(1), &b"<r><c/></r>"[..]),
        (safe.with_max_text_len(2), &b"<r>long</r>"[..]),
        (
            safe.with_max_attributes_per_element(1),
            &b"<r a='1' b='2'/>"[..],
        ),
        (safe.with_max_name_len(2), &b"<long/>"[..]),
    ] {
        let mut signer = dsig::sign_bytes_with_options(config.clone(), &limits, &memory)?;
        let mut cpu = Cpu::default();
        let error = cpu
            .drive(signer.push(bytes)?)
            .expect_err("configured parser limit");
        assert_eq!(
            signer.push(b"<r/>").expect_err("failure persists on push"),
            error
        );
        assert_eq!(
            signer.finish().expect_err("failure persists on finish"),
            error
        );

        let mut verifier =
            Cpu::default().drive(plan.verify_bytes_with_options(&limits, &memory)?)?;
        let error = Cpu::default()
            .drive(verifier.push(bytes)?)
            .expect_err("verification parser limit");
        assert_eq!(
            verifier
                .push(b"<r/>")
                .expect_err("failure persists on push"),
            error
        );
        assert_eq!(
            verifier.finish().expect_err("failure persists on finish"),
            error
        );
    }
    Ok(())
}

#[test]
fn encoded_document_budget_counts_consumed_chunks_and_bom_at_exact_boundary() -> Result<()> {
    let source = utf16("<r><c/><c/></r>", false, true);
    let config = options(C14n::Exclusive, &[""]);
    let memory = GlobalPool::new();
    for limit in [source.len() - 1, source.len()] {
        let limits = ReaderOptions::default()
            .with_dtd(DtdPolicy::Prohibit)
            .with_max_document_size(limit);
        let mut signer = dsig::sign_bytes_with_options(config.clone(), &limits, &memory)?;
        let mut cpu = Cpu::default();
        let result: Result<Signature> = (|| {
            for chunk in source.chunks(1) {
                cpu.drive(signer.push(chunk)?)?;
            }
            cpu.drive(signer.finish()?)
        })();
        assert_eq!(result.is_ok(), limit == source.len());
    }
    Ok(())
}

#[test]
fn dropped_requests_cancel_and_failed_requests_retain_errors_in_both_byte_sessions() -> Result<()> {
    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let signature = sign("<r/>", &config)?.0;
    let plan = SignatureForStreaming::compile(Document::parse(StringEventReader::from_str(
        &(signature.to_xml()),
    ))?)?;
    for fail in [false, true] {
        let context = if fail {
            "crypto unavailable"
        } else {
            "cancelled"
        };
        // The text fills the pending digest update, so the push requests an update after its start.
        let xml = format!("<r>{}</r>", "x".repeat(4096));
        for update in [false, true] {
            let mut signer = dsig::sign_bytes(config.clone(), &memory)?;
            cancel(signer.push(xml.as_bytes())?, update, fail)?;
            assert_error(signer.push(b""), context);
            assert_error(signer.finish(), context);
            let mut verifier = Cpu::default().drive(plan.verify_bytes(&memory)?)?;
            cancel(verifier.push(xml.as_bytes())?, update, fail)?;
            assert_error(verifier.push(b""), context);
            assert_error(verifier.finish(), context);
        }
    }
    Ok(())
}

#[test]
fn large_chunks_do_not_recurse_or_change_canonical_bytes() -> Result<()> {
    let xml = format!(
        "<r>{}<c Id='last'>{}</c></r>",
        "<empty/>".repeat(20_000),
        "x&amp;".repeat(10_000)
    );
    let config = options(C14n::Exclusive, &["#last"]);
    let expected = sign(&xml, &config)?.0;
    let actual = sign_chunks(xml.as_bytes(), xml.len(), &config)?;
    assert_eq!(actual.to_xml(), expected.to_xml());
    assert!(verify_chunks(xml.as_bytes(), xml.len(), &actual)?.is_valid());
    Ok(())
}

#[test]
fn byte_signing_rejects_unsupported_profiles_before_input() {
    let memory = GlobalPool::new();
    for config in [
        dsig::SigningOptions::default(),
        options(C14n::Exclusive, &["https://example.invalid/data"]),
        options(C14n::Exclusive, &["#xpointer(/)"]),
        options(C14n::Exclusive, &[""]).with_references(vec![
            dsig::SignReference::new("", dsig::DigestMethod::Sha256).with_enveloped(true),
        ]),
        options(C14n::Exclusive, &[""]).with_key_info(Some(
            iter::once(dsig::KeyInfoItem::KeyName("key".into())).collect(),
        )),
    ] {
        dsig::sign_bytes(config, &memory).expect_err("unsupported signing profile");
    }
}

#[test]
fn byte_signer_constructors_and_lending_attribute_count_limit() -> Result<()> {
    use core::fmt::Write as _;
    use exemel::dsig::ByteSigner;

    let memory = GlobalPool::new();
    let config = options(C14n::Exclusive, &[""]);
    let expected = sign("<r>hello</r>", &config)?.0;

    let mut signer = ByteSigner::new(config.clone(), &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer.push(b"<r>hello</r>")?)?;
    assert_eq!(cpu.drive(signer.finish()?)?.to_xml(), expected.to_xml());

    let reader_opts = ReaderOptions::default()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_attributes_per_element(4097);
    let mut signer_with_opts = ByteSigner::with_options(config.clone(), &reader_opts, &memory)?;
    let mut cpu = Cpu::default();
    cpu.drive(signer_with_opts.push(b"<r>hello</r>")?)?;
    assert_eq!(
        cpu.drive(signer_with_opts.finish()?)?.to_xml(),
        expected.to_xml()
    );

    // A parser-borrowed StartElement with >4096 attributes must fail closed in translate_cached.
    let mut wide = String::from("<r");
    for index in 0..4097 {
        let _ = write!(wide, " a{index}='0'");
    }
    wide.push_str("/>");
    let mut wide_signer = ByteSigner::with_options(config, &reader_opts, &memory)?;
    let err = wide_signer
        .push(wide.as_bytes())
        .and_then(|step| Cpu::default().drive(step))
        .expect_err("more than 4096 lending attributes must be rejected");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("streaming signature attribute or namespace count limit exceeded")
    );
    Ok(())
}
