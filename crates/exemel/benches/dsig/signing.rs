fn source_xml() -> String {
    let mut s = String::from(r#"<doc id="d1">"#);
    for i in 0..200 {
        s.push_str(&format!("<item n=\"{i}\">value {i}</item>"));
    }
    s.push_str("</doc>");
    s
}

fn source() -> Document {
    Document::parse(StringEventReader::from_str(
        &source_xml(),
    ))
    .unwrap()
}

fn options(parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        // The signature is embedded as a child of the very element the reference points at
        // (`#d1`), so the enveloped-signature transform must strip it before canonicalizing —
        // otherwise the digest computed at verify time (over the modified subtree) would never
        // match the digest computed at sign time (before the signature existed).
        .with_references(vec![
            SignReference::new("#d1", DigestMethod::from_uri("urn:test:dig")).with_enveloped(true),
        ])
        .with_signature_parent(parent)
}

fn detached_options() -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![
            SignReference::new("#d1", DigestMethod::from_uri("urn:test:dig")).with_enveloped(true),
        ])
        .with_detached_signature()
}

fn signed_document_xml() -> String {
    let xml = source_xml();
    let src =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let sig = sign(
        &src,
        &options(
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &Fnv,
    )
    .unwrap();
    xml.replace("</doc>", &format!("{sig}</doc>"))
}

fn signed_document() -> Document {
    Document::parse(StringEventReader::from_str(
        &signed_document_xml(),
    ))
    .unwrap()
}

consuming_benchmark!(
    BENCH_SIGN,
    register_case_bench_sign,
    DSIG_GROUP,
    "bench_sign",
    [sign(source()),],
    fn bench_sign(src: Document) -> usize {
        let parent = src
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        checked_sign(black_box(&src), &options(parent))
    }
);

consuming_benchmark!(
    BENCH_SIGN_DETACHED,
    register_case_bench_sign_detached,
    DSIG_GROUP,
    "bench_sign_detached",
    [detached(source()),],
    fn bench_sign_detached(src: Document) -> usize {
        checked_sign(black_box(&src), &detached_options())
    }
);

fn checked_sign(doc: &Document, options: &SigningOptions) -> usize {
    let signature = dsig_crypto::drive(dsig::sign(doc, options.clone()).unwrap(), &Fnv).unwrap();
    assert_eq!(signature.references().len(), options.references().len());
    assert_eq!(
        signature.signature_value().len(),
        8,
        "fixture signature is FNV-1a"
    );
    for (actual, expected) in signature.references().iter().zip(options.references()) {
        assert_eq!(actual.uri(), expected.uri());
        assert_eq!(actual.digest_value().len(), 8, "fixture digest is FNV-1a");
    }
    signature.to_xml().len()
}
