//! Hand-built signature fixtures for reference and transform tests.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test helpers")]

use crate::c14n_collected::CollectCanonicalization as _;
use crate::dsig_crypto::{DSIG_NS, TRANSFORM_XPATH, verify_first};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::C14N_1_0;
use crate::support::mock_crypto::{MockCrypto, fnv1a};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::NavigatorExt;
use exemel::dom::{Document, NodeHandle};
use exemel::dsig::{self, CryptoRequest, SignatureStep};
use exemel::stream::adapters::StringEventReader;

pub(crate) fn base64_encode(bytes: impl AsRef<[u8]>) -> String {
    STANDARD.encode(bytes)
}

pub(crate) fn named(doc: &Document, name: &str) -> NodeHandle {
    doc.cursor_descendants(doc.root_handle().as_node())
        .find(|&node| doc.local_name(node) == Some(name))
        .unwrap()
}

pub(crate) fn xpath(expression: &str) -> String {
    format!(
        r#"<ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath>{expression}</ds:XPath></ds:Transform>"#
    )
}

pub(crate) fn transform(algorithm: &str) -> String {
    format!(r#"<ds:Transform xmlns:ds="{DSIG_NS}" Algorithm="{algorithm}"/>"#)
}

pub(crate) fn reference(uri: &str, transforms: &str) -> String {
    let uri = uri.replace('"', "&quot;");
    format!(
        r#"<ds:Reference URI="{uri}"><ds:Transforms>{transforms}</ds:Transforms><ds:DigestMethod Algorithm="urn:test:digest"/><ds:DigestValue>AA==</ds:DigestValue></ds:Reference>"#
    )
}

pub(crate) fn fixture(body: &str, references: &str) -> Document {
    Document::parse(StringEventReader::from_str(&(format!(r#"<root xmlns:ds="{DSIG_NS}">{body}<ds:Signature><ds:SignedInfo><ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/><ds:SignatureMethod Algorithm="urn:test:signature"/>{references}</ds:SignedInfo><ds:SignatureValue>AA==</ds:SignatureValue></ds:Signature></root>"#)))).unwrap()
}

pub(crate) fn sign_info(doc: &mut Document) {
    let bytes = CanonicalizationEngine::builder().build().collect_subtree(
        NavigatorExt::node(doc, named(doc, "SignedInfo")).expect("retained source node"),
    );
    doc.edit(named(doc, "SignatureValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(base64_encode(fnv1a(bytes.as_bytes())))
        .unwrap();
}

pub(crate) fn seal(doc: &mut Document) {
    let mut digests = Vec::new();
    {
        let mut step = dsig::verify_first(doc).unwrap();
        loop {
            step = match step {
                SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                    request.provide(true).unwrap()
                }
                SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                    let digest = fnv1a(request.data());
                    digests.push(base64_encode(&digest));
                    request.provide(digest).unwrap()
                }
                SignatureStep::Complete(_) => break,
                SignatureStep::Crypto(_) => panic!("unexpected crypto request"),
            };
        }
    }
    let signed_info = named(doc, "SignedInfo");
    let values: Vec<_> = doc
        .cursor_descendants(signed_info)
        .filter(|&node| doc.local_name(node) == Some("DigestValue"))
        .collect();
    assert_eq!(values.len(), digests.len());
    for (node, digest) in values.into_iter().zip(digests) {
        doc.edit(node)
            .unwrap()
            .into_element()
            .unwrap()
            .set_text(digest)
            .unwrap();
    }
    sign_info(doc);
    assert!(verify_first(doc, &MockCrypto).unwrap().is_valid());
}

pub(crate) fn requested_bytes(doc: &Document) -> Vec<u8> {
    let SignatureStep::Crypto(CryptoRequest::Verify(request)) = dsig::verify_first(doc).unwrap()
    else {
        panic!("authentication must come first");
    };
    assert_eq!(fnv1a(request.data()), request.signature());
    let SignatureStep::Crypto(CryptoRequest::Digest(request)) = request.provide(true).unwrap()
    else {
        panic!("expected reference digest");
    };
    request.data().to_vec()
}

pub(crate) fn manifest_fixture(filter: &str, manifest_transform: &str) -> Document {
    let body = format!(
        r#"<target Id="t">payload</target><ds:Manifest Id="m">{}</ds:Manifest>"#,
        reference("#t", manifest_transform)
    );
    let mut doc = fixture(&body, &reference("#m", &xpath(filter)));
    let bytes = CanonicalizationEngine::builder().build().collect_subtree(
        NavigatorExt::node(&doc, named(&doc, "target")).expect("retained source node"),
    );
    doc.edit(named(&doc, "DigestValue"))
        .unwrap()
        .into_element()
        .unwrap()
        .set_text(base64_encode(fnv1a(bytes.as_bytes())))
        .unwrap();
    seal(&mut doc);
    doc
}
