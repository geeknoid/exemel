//! Property-based tests.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::dsig_crypto::verify_first;
use crate::support::events::{
    Cpu, fixture, options, partitioned_events, sign_sequence, verify_sequence,
};
use crate::support::mock_crypto::{RejectVerifyCrypto, StrictAcceptingCrypto};
use bolero::check;
use exemel::dom::Document;
use exemel::dsig::CanonicalizationMethod as C14n;
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;

#[test]
fn generated_signed_documents_reject_payload_changes_and_wrong_keys() {
    use crate::dsig_crypto::sign;
    use crate::dsig_real_crypto::{HmacSha256Crypto, SIGNATURE_HMAC_SHA256};
    use exemel::dom::Document;
    use exemel::dsig::{DigestMethod, SignReference, SignatureMethod, SigningOptions};
    use exemel::stream::adapters::StringEventReader;

    check!()
        .with_type::<(Vec<u8>, bool)>()
        .for_each(|(seed, exclusive)| {
            let source = format!(
                "<doc><payload Id='payload'>{}</payload></doc>",
                exemel_test_corpus::generate::xml_document(seed)
            );
            let document = Document::parse(StringEventReader::from_str(&source)).unwrap();
            let parent = document.document_element_handle().unwrap().as_node();
            let method = if *exclusive {
                C14n::Exclusive
            } else {
                C14n::C14n11Comments
            };
            let options =
                SigningOptions::new(method, SignatureMethod::from_uri(SIGNATURE_HMAC_SHA256))
                    .with_references(vec![SignReference::new("#payload", DigestMethod::Sha256)])
                    .with_signature_parent(parent);
            let crypto = HmacSha256Crypto::new(b"generated-document-regression-key");
            let signature = sign(&document, &options, &crypto).unwrap();
            let signed_xml = format!(
                "{}{signature}</doc>",
                source.strip_suffix("</doc>").unwrap()
            );
            let signed = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
            assert!(verify_first(&signed, &crypto).unwrap().is_valid());
            let wrong_key = HmacSha256Crypto::new(b"wrong-generated-document-key");
            let rejected = verify_first(&signed, &wrong_key).unwrap();
            assert!(!rejected.is_valid());
            assert!(!rejected.signature_valid());

            let modified =
                signed_xml.replacen("<payload Id='payload'>", "<payload Id='payload'>changed", 1);
            assert_ne!(modified, signed_xml);
            let modified = Document::parse(StringEventReader::from_str(&modified)).unwrap();
            let rejected = verify_first(&modified, &crypto).unwrap();
            assert!(!rejected.is_valid());
            assert!(!rejected.references_valid());
            assert!(rejected.signature_valid());
        });
}

const ACCEPTING_CRYPTO: StrictAcceptingCrypto = StrictAcceptingCrypto::with_constant_digest(0, 32);

fn coordinate_case(parts: usize, reverse: bool) {
    let fixture = fixture(parts);
    let prepared = fixture.prepare();
    let events = prepared.events();
    let uris = if reverse {
        ["#c", "#a", "#b", "", "#a"]
    } else {
        ["", "#b", "#a", "#a", "#c"]
    };
    let config = options(C14n::C14n11Comments, &uris);
    let (baseline, baseline_cpu) =
        self::fixture(1).with_events(|events| sign_sequence(events, &config));
    let (signature, cpu) = sign_sequence(&events, &config);
    assert_eq!(signature.to_xml(), baseline.to_xml(), "partition {parts}");
    assert_eq!(cpu.payloads, baseline_cpu.payloads);
    let valid = verify_sequence(&events, &signature, &mut Cpu::default());
    assert!(valid.is_valid());
    let extra = parts as u64;
    let expected: Vec<_> = uris
        .iter()
        .map(|uri| {
            let (start, end) = match *uri {
                "" => (1, 13 + extra),
                "#a" => (4, 8 + extra),
                "#b" => (6, 7 + extra),
                "#c" => (9 + extra, 10 + extra),
                _ => unreachable!(),
            };
            (*uri, start, end)
        })
        .collect();
    let actual: Vec<_> = valid
        .references()
        .iter()
        .map(|r| (r.uri(), r.start_event(), r.end_event()))
        .collect();
    assert_eq!(actual, expected);
    let mut cpu = Cpu::default();
    cpu.corrupt_digest = true;
    let invalid = verify_sequence(&events, &signature, &mut cpu);
    assert!(!invalid.is_valid());
    assert!(invalid.signature_valid());
    assert!(!invalid.references_valid());
    assert_eq!(invalid.references(), []);
}

#[test]
fn verify_never_panics() {
    let signed = Document::parse(StringEventReader::from_str(
        "<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">\
         <SignedInfo>\
         <CanonicalizationMethod Algorithm=\"http://www.w3.org/TR/2001/REC-xml-c14n-20010315\"/>\
         <SignatureMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#dsa-sha1\"/>\
         <Reference URI=\"#data\">\
         <DigestMethod Algorithm=\"http://www.w3.org/2000/09/xmldsig#sha1\"/>\
         <DigestValue>AAAAAAAAAAAAAAAAAAAAAAAAAAA=</DigestValue>\
         </Reference></SignedInfo><SignatureValue>AA==</SignatureValue>\
         <Object Id=\"data\"><n/></Object></Signature>",
    ))
    .unwrap();
    verify_first(&signed, &ACCEPTING_CRYPTO).expect("supported signature must be processed");

    check!().with_type::<String>().for_each(|s: &String| {
        if let Ok(doc) = Document::parse(StringEventReader::from_str(s)) {
            let _ = verify_first(&doc, &RejectVerifyCrypto);
            // Accepting authentication also exercises reference and transform handling.
            let _ = verify_first(&doc, &ACCEPTING_CRYPTO);
        }
    });
}

#[test]
fn exact_inclusive_coordinates_and_text_partition_metamorphism() {
    for parts in 1..=4 {
        for reverse in [false, true] {
            coordinate_case(parts, reverse);
        }
    }
    bolero::check!()
        .with_type::<(u8, bool)>()
        .for_each(|(parts, reverse)| {
            coordinate_case(usize::from(*parts % 4) + 1, *reverse);
        });
}

#[test]
fn bounded_balanced_event_families_have_independent_exact_positions() {
    bolero::check!()
        .with_type::<(u8, u8, bool)>()
        .for_each(|(depth, partition, reversed)| {
            let depth = usize::from(depth % 4) + 1;
            let parts = usize::from(partition % 4) + 1;
            let make = |parts: usize| {
                let mut xml = String::from("<r>");
                for index in 0..depth {
                    write!(xml, "<r Id='id{index}'>").unwrap();
                }
                xml.push_str("abcd");
                for _ in 0..=depth {
                    xml.push_str("</r>");
                }
                partitioned_events(&xml, parts)
            };
            let mut selected: Vec<_> = (0..depth).collect();
            if *reversed {
                selected.reverse();
            }
            selected.push(0);
            let mut uris: Vec<_> = selected.iter().map(|id| format!("#id{id}")).collect();
            uris.insert(0, String::new());
            let config = options(
                C14n::Exclusive,
                &uris.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            let fixture = make(parts);
            let prepared = fixture.prepare();
            let events = prepared.events();
            let (single, _) = make(1).with_events(|events| sign_sequence(events, &config));
            let (partitioned, _) = sign_sequence(&events, &config);
            assert_eq!(single.to_xml(), partitioned.to_xml());
            let verdict = verify_sequence(&events, &single, &mut Cpu::default());
            assert!(verdict.is_valid());
            let actual: Vec<_> = verdict
                .references()
                .iter()
                .map(|reference| (reference.start_event(), reference.end_event()))
                .collect();
            let mut expected = vec![(1, (2 * depth + parts + 4) as u64)];
            expected.extend(
                selected
                    .iter()
                    .map(|id| ((3 + id) as u64, (2 * depth + parts + 2 - id) as u64)),
            );
            assert_eq!(
                actual, expected,
                "depth={depth} parts={parts} reversed={reversed}"
            );
        });
}
