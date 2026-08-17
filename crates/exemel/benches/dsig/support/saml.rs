use std::hint::black_box;
use std::time::Instant;

use bytesbuf::mem::GlobalPool;
use exemel::dom::{Document, Navigator, ReadOnlyDocument};
use exemel::dsig;
use exemel::stream::adapters::StringEventReader;
use serde_json::json;

use super::{Caller, DIGEST, SIGNATURE, alloc, hash};

#[path = "saml_fixture.rs"]
mod saml_fixture;

fn fixture(rows: usize, sha1: bool) -> (String, String, String) {
    saml_fixture::fixture(rows, DIGEST, SIGNATURE, |bytes| hash(bytes, sha1))
}

#[inline(never)]
fn profile_verify(operation: &mut dyn FnMut()) {
    operation();
}

fn sample<N: Navigator>(
    doc: &N,
    reference: &str,
    info: &str,
    rows: usize,
    representation: &str,
    sha1: bool,
    incremental: bool,
    repetition: usize,
) {
    let memory = GlobalPool::new();
    let mut oracle = Caller {
        sha1,
        ..Caller::default()
    };
    let step = if incremental {
        dsig::verify_first_incremental(doc, &memory)
    } else {
        dsig::verify_first(doc)
    };
    let verified =
        oracle.drive_checked(step.unwrap(), Some((reference.as_bytes(), info.as_bytes())));
    assert!(verified.is_valid());
    assert_eq!(verified.references().len(), 1);
    drop(verified);
    drop(memory);
    let mut caller = Caller {
        sha1,
        ..Caller::default()
    };
    let mut measurement = None;
    profile_verify(&mut || {
        measurement = Some(alloc::measure(|| {
            let start = Instant::now();
            let memory = GlobalPool::new();
            let result = caller.run(|| {
                if incremental {
                    dsig::verify_first_incremental(black_box(doc), &memory)
                } else {
                    dsig::verify_first(black_box(doc))
                }
            });
            let verify_ns = start.elapsed().as_nanos();
            assert!(result.is_valid());
            assert_eq!(result.references().len(), 1);
            let result_and_provider = alloc::snapshot().live;
            black_box(&result);
            drop(result);
            let provider = alloc::snapshot().live;
            drop(memory);
            (verify_ns, result_and_provider, provider)
        }));
    });
    let ((elapsed_ns, retained, provider), stats) = measurement.unwrap();
    assert_eq!(stats.live, 0);
    assert_eq!(caller.bytes, reference.len() + info.len());
    assert_eq!(caller.updates > 0, incremental);
    println!(
        "{}",
        json!({
            "fixture": "saml-enveloped-exclusive-inclusive-prefixes",
            "payload_elements": rows, "depth": 8, "representation": representation,
            "caller": if sha1 { "sha1" } else { "fnv" }, "repetition": repetition,
            "variant": if incremental { "incremental" } else { "collected" },
            "uri": "", "inclusive_prefixes": ["keep", "xsi"],
            "elapsed_ns": elapsed_ns, "caller_crypto_ns": caller.crypto_ns,
            "requests": caller.requests, "digest_updates": caller.updates,
            "reference_bytes": reference.len(), "signed_info_bytes": info.len(),
            "allocations": stats.allocations, "allocated_bytes": stats.total,
            "peak_bytes": stats.peak, "result_and_provider_bytes": retained,
            "after_result_drop_bytes": provider, "verification_retained_bytes": retained - provider,
            "after_provider_drop_bytes": stats.live, "oracle": "pass",
            "boundary": "Prebuilt borrowed input. Preflight checks exact reference and SignedInfo bytes. Caller CPU and the tracking allocator are included. Elapsed time ends at the returned verification. Heap and instruction regions include result/provider drop. No serialization. Benchmark signature algorithm only."
        })
    );
}

pub(super) fn run(repeats: usize, variants: &[bool]) {
    for rows in [1_000, 10_000, 100_000] {
        for sha1 in [false, true] {
            let (xml, reference, info) = fixture(rows, sha1);
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
            let changed_xml = xml.replacen(">0</m:Value>", ">changed</m:Value>", 1);
            assert_ne!(changed_xml, xml);
            let changed = Document::parse(StringEventReader::from_str(&changed_xml)).unwrap();
            let invalid = Caller {
                sha1,
                ..Caller::default()
            }
            .drive(dsig::verify_first(&changed).unwrap());
            assert!(
                !invalid.is_valid(),
                "payload tampering must invalidate the digest"
            );
            drop(invalid);
            drop(changed);
            drop(changed_xml);
            for repetition in 0..repeats {
                for &incremental in variants {
                    sample(
                        &doc,
                        &reference,
                        &info,
                        rows,
                        "mutable",
                        sha1,
                        incremental,
                        repetition,
                    );
                    sample(
                        &read_only,
                        &reference,
                        &info,
                        rows,
                        "read-only",
                        sha1,
                        incremental,
                        repetition,
                    );
                }
            }
        }
    }
}
