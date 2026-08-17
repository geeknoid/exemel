/// A single referenced `<item>` signed under a given canonicalization algorithm URI, for the
/// canonicalization-variant comparison (inclusive vs. exclusive, with vs. without comments). The
/// signature is appended outside the referenced subtree, so no enveloped transform is needed.
fn c14n_variant_document(alg: CanonicalizationMethod) -> Document {
    // Bare ID references exclude comments, independently of the canonicalization mode.
    let xml = r#"<doc><item id="x1">value</item></doc>"#;
    let src =
        Document::parse(StringEventReader::from_str(xml))
            .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![
            SignReference::new("#x1", DigestMethod::from_uri("urn:test:dig"))
                .with_canonicalization_method(alg),
        ])
        .with_signature_parent(
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig = sign(&src, &options, &Fnv).unwrap();
    let signed = xml.replace("</doc>", &format!("{sig}</doc>"));
    Document::parse(StringEventReader::from_str(
        &signed,
    ))
    .unwrap()
}

consuming_benchmark!(
    BENCH_VERIFY_CANONICALIZATION,
    register_case_bench_verify_canonicalization,
    DSIG_GROUP,
    "bench_verify_canonicalization",
    [
        exclusive(c14n_variant_document(CanonicalizationMethod::Exclusive)),
        inclusive_with_comments(c14n_variant_document(
            CanonicalizationMethod::C14n10Comments
        )),
        exclusive_with_comments(c14n_variant_document(
            CanonicalizationMethod::ExclusiveComments
        )),
    ],
    fn bench_verify_canonicalization(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);
