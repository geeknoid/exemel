#![expect(missing_docs, reason = "test code")]

use std::iter;

use exemel_test_corpus::generate::{
    schema_and_valid_instance, xml_document, xml_document_with_prolog, xpath_expression,
};
use exemel_test_corpus::{C14nCase, Suite};
use exemel_test_corpus::{c14n_cases, general_documents};

#[test]
fn suite_names_and_vendored_status_are_stable() {
    assert_eq!(Suite::Xmlconf.dir_name(), "xmlconf");
    assert_eq!(Suite::Xsdtests.dir_name(), "xsdtests");
    assert_eq!(Suite::Libxml2C14n.dir_name(), "libxml2");
    assert_eq!(Suite::Merlin.dir_name(), "merlin");
    assert_eq!(Suite::SchXslt.dir_name(), "schxslt");
    assert_eq!(Suite::Oasis.dir_name(), "oasis");
    assert!(Suite::SchXslt.is_vendored());
    assert!(!Suite::Oasis.is_vendored());
}

#[test]
fn first_party_fixtures_are_available_through_the_helper() {
    let documents = general_documents().expect("general XML documents");
    assert_eq!(documents.len(), 7);
    assert!(documents.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert!(documents.iter().all(|(_, xml)| !xml.is_empty()));

    let cases = c14n_cases().expect("Canonical XML cases");
    assert_ne!(cases, [] as [C14nCase; 0]);
    assert!(
        cases
            .iter()
            .all(|case| !case.input.is_empty() && !case.expected.is_empty())
    );
}

#[test]
fn generators_handle_empty_and_small_seeds() {
    for seed in [&[][..], &[0], &[255], &[1, 2, 3, 4, 5]] {
        let doc = xml_document(seed);
        assert!(doc.starts_with("<root") && doc.ends_with("</root>"));
        assert!(xml_document_with_prolog(seed).contains("<root"));
        assert_ne!(xpath_expression(seed), "");
        let (schema, instance) = schema_and_valid_instance(seed);
        assert!(schema.contains("xs:element"));
        assert!(instance.starts_with("<doc>") || instance.starts_with("<doc "));
        assert!(instance.ends_with("</doc>"));
    }
}

fn fingerprint(values: impl IntoIterator<Item = String>) -> u64 {
    values
        .into_iter()
        .fold(0xcbf2_9ce4_8422_2325, |mut hash, value| {
            for byte in value.bytes().chain([0xff]) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash
        })
}

#[test]
fn generators_have_stable_exhaustive_small_seed_fingerprints() {
    let seeds = iter::once(Vec::new())
        .chain((0_u8..=u8::MAX).map(|byte| vec![byte]))
        .chain((0_u8..16).flat_map(|first| (0_u8..16).map(move |second| vec![first, second])));
    let mut seeds: Vec<_> = seeds.collect();
    seeds.extend((0_u8..=u8::MAX).map(|byte| vec![byte; 32]));
    seeds.extend([
        vec![1, 0, 255, 255, 255, 255, 255, 255],
        vec![1, 0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 0, 0, 0, 1],
        vec![5, 5, 5, 5, 5, 5, 5, 5],
        vec![0, 5, 0, 1, 0, 0, 0, 0],
        vec![4, 3, 2, 1, 0, 255, 17, 9],
    ]);
    let xml = fingerprint(seeds.iter().map(|seed| xml_document(seed)));
    let prolog = fingerprint(seeds.iter().map(|seed| xml_document_with_prolog(seed)));
    let xpath = fingerprint(seeds.iter().map(|seed| xpath_expression(seed)));
    let schema = fingerprint(seeds.iter().flat_map(|seed| {
        let (schema, instance) = schema_and_valid_instance(seed);
        <[String; 2]>::from((schema, instance))
    }));
    assert_eq!(
        [xml, prolog, xpath, schema],
        [
            17_407_651_551_720_190_463,
            9_325_217_420_740_100_316,
            7_958_382_660_175_426_632,
            11_419_703_901_422_080_733,
        ]
    );
}
