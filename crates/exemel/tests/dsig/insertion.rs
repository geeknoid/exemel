#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "atomic insertion regression tests"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::hmac_sha1::{DIGEST, digest, drive, options};
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeHandle;
use exemel::dsig;
use exemel::dsig::{
    CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, sign_and_insert, verify,
};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn external_reference_rejection_preserves_the_document_and_revision() {
    let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let parent = doc.document_element().unwrap().handle().as_node();
    let before = doc.to_xml_string().unwrap();
    let revision = doc.revision();
    let options = options().with_references(vec![SignReference::new(
        "https://example.invalid/payload",
        DigestMethod::from_uri(DIGEST),
    )]);
    assert_eq!(
        sign_and_insert(&mut doc, parent, options)
            .unwrap_err()
            .context(),
        Some("external Reference URIs are not supported")
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);
}

#[test]
fn signature_placement_uses_actual_namespace_and_xml_base_context() {
    for method in [
        CanonicalizationMethod::C14n10,
        CanonicalizationMethod::C14n11,
        CanonicalizationMethod::Exclusive,
    ] {
        let mut doc = Document::parse(StringEventReader::from_str("<outer xmlns=\"urn:outer\" xmlns:a=\"urn:a\" xml:lang=\"en\" xml:base=\"https://example.test/base/\">\
             <target xmlns=\"\" xmlns:a=\"urn:shadow\" xml:base=\"../leaf/\"><payload Id=\"p\">data</payload></target></outer>")).unwrap();
        let parent = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|node| doc.local_name(*node) == Some("target"))
            .unwrap();
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let options = options()
            .with_canonicalization_method(method)
            .with_signature_parent(parent);
        let signature = drive(sign_and_insert(&mut doc, parent, options).unwrap()).unwrap();
        assert_eq!(doc.cursor_parent(signature), Some(parent));
        assert_eq!(doc.local_name(signature), Some("Signature"));
        assert_eq!(doc.cursor_children(parent).last(), Some(signature));
        let verdict = drive(
            verify(NavigatorExt::node(&doc, signature).expect("retained source node")).unwrap(),
        )
        .unwrap();
        assert!(verdict.is_valid(), "placement context under {method:?}");
        assert!(verdict.covers(root));
        assert!(
            !verdict.covers(signature),
            "enveloped transform excludes the inserted signature"
        );
    }
}

#[test]
fn parent_outside_referenced_subtree_does_not_require_enveloped_transform() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<root><data Id=\"p\">payload</data><signatures/></root>",
    ))
    .unwrap();
    let parent = doc
        .cursor_descendants(doc.root_handle().as_node())
        .find(|node| doc.local_name(*node) == Some("signatures"))
        .unwrap();
    let options = options().with_references(vec![SignReference::new(
        "#p",
        DigestMethod::from_uri(DIGEST),
    )]);
    let signature = drive(sign_and_insert(&mut doc, parent, options).unwrap()).unwrap();
    assert!(
        drive(verify(NavigatorExt::node(&doc, signature).expect("retained source node")).unwrap())
            .unwrap()
            .is_valid()
    );
}

#[test]
fn rejects_signed_ancestors_and_conflicting_or_invalid_parents() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<root Id=\"r\"><target/><other/></root>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let parent = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let other = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let before = doc.to_xml_string().unwrap();
    let revision = doc.revision();
    for insertion_parent in [root, parent] {
        for uri in ["", "#r"] {
            let options = options().with_references(vec![SignReference::new(
                uri,
                DigestMethod::from_uri(DIGEST),
            )]);
            assert_eq!(
                sign_and_insert(&mut doc, insertion_parent, options)
                    .unwrap_err()
                    .context(),
                Some(
                    "a reference containing the insertion parent requires the enveloped transform"
                )
            );
        }
    }
    assert_eq!(
        sign_and_insert(&mut doc, parent, options().with_detached_signature())
            .unwrap_err()
            .context(),
        Some("declared signature placement conflicts with the insertion parent")
    );
    assert_eq!(
        sign_and_insert(&mut doc, parent, options().with_signature_parent(other))
            .unwrap_err()
            .context(),
        Some("declared signature placement conflicts with the insertion parent")
    );
    let document_root = doc.root_handle().as_node();
    assert_eq!(
        sign_and_insert(&mut doc, document_root, options())
            .unwrap_err()
            .context(),
        Some("signature parent must be a connected element in the source navigator")
    );
    let foreign = Document::parse(StringEventReader::from_str("<foreign/>")).unwrap();
    assert_eq!(
        sign_and_insert(
            &mut doc,
            foreign
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
            options()
        )
        .unwrap_err()
        .context(),
        Some("signature parent must be a connected element in the source navigator")
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);
}

#[test]
fn invalid_parents_keep_the_placement_error_in_all_signing_modes() {
    let mut document = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let foreign = Document::parse(StringEventReader::from_str("<other/>")).unwrap();
    let detached = document
        .create_element("detached")
        .unwrap()
        .handle()
        .as_node();
    let parents = [
        foreign.document_element().unwrap().as_node().handle(),
        document.root_handle().as_node(),
        detached,
    ];
    let memory = bytesbuf::mem::GlobalPool::new();
    let before = document.to_xml_string().unwrap();
    let revision = document.revision();
    let expected = Some("signature parent must be a connected element in the source navigator");
    for parent in parents {
        assert_eq!(
            sign_and_insert(&mut document, parent, options())
                .unwrap_err()
                .context(),
            expected
        );
        assert_eq!(
            dsig::sign_and_insert_incremental(&mut document, parent, options(), &memory)
                .unwrap_err()
                .context(),
            expected
        );
        assert_eq!(
            dsig::sign(&document, options().with_signature_parent(parent))
                .unwrap_err()
                .context(),
            expected
        );
        assert_eq!(
            dsig::sign_incremental(&document, options().with_signature_parent(parent), &memory)
                .unwrap_err()
                .context(),
            expected
        );
        assert_eq!(document.to_xml_string().unwrap(), before);
        assert_eq!(document.revision(), revision);
    }
}

#[test]
fn cancellation_and_crypto_failures_leave_document_and_revision_unchanged() {
    let mut doc = Document::parse(StringEventReader::from_str("<root><data/></root>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let before = doc.to_xml_string().unwrap();
    let revision = doc.revision();
    drop(sign_and_insert(&mut doc, root, options()).unwrap());
    let SignatureStep::Crypto(CryptoRequest::Digest(request)) =
        sign_and_insert(&mut doc, root, options()).unwrap()
    else {
        panic!("digest")
    };
    let value = digest(request.data());
    let step = request.provide(value).unwrap();
    assert!(matches!(
        step,
        SignatureStep::Crypto(CryptoRequest::Sign(_))
    ));
    drop(step);
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);

    let SignatureStep::Crypto(CryptoRequest::Digest(request)) =
        sign_and_insert(&mut doc, root, options()).unwrap()
    else {
        panic!("digest")
    };
    let value = digest(request.data());
    let SignatureStep::Crypto(CryptoRequest::Sign(request)) = request.provide(value).unwrap()
    else {
        panic!("sign")
    };
    let error = Error::well_formedness(Position::START).with_context("signing device failed");
    assert_eq!(
        request.fail(error).unwrap_err().context(),
        Some("signing device failed")
    );
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);
}

#[test]
fn staged_xml_failure_does_not_partially_append_nodes() {
    let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let before = doc.to_xml_string().unwrap();
    let revision = doc.revision();
    let options = options().with_signature_method(SignatureMethod::from_uri("urn:invalid:\0"));
    let err = sign_and_insert(&mut doc, root, options)
        .expect_err("illegal XML 1.0 metadata must fail before issuing crypto or modifying doc");
    assert_eq!(err.category(), ErrorCategory::InvalidInput);
    assert_eq!(doc.to_xml_string().unwrap(), before);
    assert_eq!(doc.revision(), revision);
    let marker = doc.create_element("after").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(marker).unwrap();
    assert_eq!(
        doc.child_elements(root)
            .map(|element| element.as_node().handle())
            .collect::<Vec<_>>(),
        [marker]
    );
}

#[test]
fn every_edit_to_a_verified_document_withdraws_coverage() {
    type Edit = fn(&mut Document, NodeHandle);
    let rows: [(&str, Edit); 4] = [
        ("second sign_and_insert", |doc, signatures| {
            let options = options().with_references(vec![SignReference::new(
                "#p",
                DigestMethod::from_uri(DIGEST),
            )]);
            drive(sign_and_insert(doc, signatures, options).unwrap()).unwrap();
        }),
        ("value edit through root_mut", |doc, _| {
            doc.root_mut().for_each_descendant(|mut node| {
                if node.kind() == NodeKind::Text {
                    node.set_value("forged").unwrap();
                }
            });
        }),
        ("append_document", |doc, _| {
            let other = Document::parse(StringEventReader::from_str("<other/>")).unwrap();
            doc.append_document(&other).unwrap();
        }),
        ("declare_id_attribute", |doc, _| {
            doc.declare_id_attribute(None, "code").unwrap();
        }),
    ];
    for (name, edit) in rows {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<root><data Id=\"p\">payload</data><signatures/></root>",
        ))
        .unwrap();
        let named = |doc: &Document, name: &str| {
            doc.cursor_descendants(doc.root_handle().as_node())
                .find(|node| doc.local_name(*node) == Some(name))
                .unwrap()
        };
        let data = named(&doc, "data");
        let signatures = named(&doc, "signatures");
        let options = options().with_references(vec![SignReference::new(
            "#p",
            DigestMethod::from_uri(DIGEST),
        )]);
        let signature = drive(sign_and_insert(&mut doc, signatures, options).unwrap()).unwrap();
        let verdict = drive(
            verify(NavigatorExt::node(&doc, signature).expect("retained source node")).unwrap(),
        )
        .unwrap();
        assert!(verdict.is_valid() && verdict.covers(data), "{name}");

        edit(&mut doc, signatures);
        assert!(!verdict.covers(data), "{name} must withdraw coverage");
    }
}
