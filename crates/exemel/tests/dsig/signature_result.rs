#![expect(clippy::unwrap_used, reason = "immutable signature result regressions")]

use crate::support::hmac_sha1::{DIGEST, SIGNATURE, digest, drive, options};

use core::fmt;
use exemel::dom::Document;
use exemel::dsig::{CanonicalizationMethod, KeyInfo, sign};
use exemel::stream::adapters::StringEventReader;

#[test]
fn completed_signature_owns_metadata_digests_and_exact_serialization() {
    let completed = {
        let doc = Document::parse(StringEventReader::from_str("<root>payload</root>")).unwrap();
        let mut key_info = KeyInfo::new();
        key_info.push_key_name(String::from("test key"));
        drive(sign(&doc, options().with_key_info(Some(key_info))).unwrap()).unwrap()
    };
    assert_eq!(
        completed.canonicalization_method(),
        CanonicalizationMethod::Exclusive
    );
    assert_eq!(completed.signature_method().as_str(), SIGNATURE);
    let reference = &completed.references()[0];
    assert_eq!(reference.uri(), "");
    assert!(reference.enveloped());
    assert_eq!(
        reference.canonicalization_method(),
        CanonicalizationMethod::C14n10
    );
    assert_eq!(reference.digest_method().as_str(), DIGEST);
    assert_eq!(reference.digest_value(), digest(b"<root>payload</root>"));
    assert_eq!(completed.signature_value().len(), 20);
    assert_eq!(completed.key_info().unwrap().items().len(), 1);
    let xml = completed.to_xml();
    let mut written = String::new();
    completed.write_xml(&mut written).unwrap();
    assert_eq!(xml, written);
    assert_eq!(xml, completed.to_string());
    assert_eq!(completed, completed.clone());
    assert!(xml.contains("<ds:KeyName>test key</ds:KeyName>"));
    Document::parse(StringEventReader::from_str(&xml))
        .expect("serialized signature must be well-formed XML");
}

#[test]
fn direct_serialization_propagates_destination_errors() {
    struct Refuse;
    impl fmt::Write for Refuse {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            Err(fmt::Error)
        }
    }
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let completed = drive(sign(&doc, options()).unwrap()).unwrap();
    assert_eq!(completed.write_xml(&mut Refuse), Err(fmt::Error));
    assert_ne!(completed.to_xml(), "");
}
