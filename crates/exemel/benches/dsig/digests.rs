/// A single large referenced element, so digest computation (proportional to the canonicalized
/// octet count) dominates over the fixed per-reference resolution/transform overhead.
fn digest_document(n_items: usize) -> Document {
    let mut body = String::from(r#"<item id="x1">"#);
    for i in 0..n_items {
        body.push_str(&format!("<row>payload value number {i}</row>"));
    }
    body.push_str("</item>");
    let xml = format!("<doc>{body}</doc>");
    let src =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            "#x1",
            DigestMethod::from_uri("urn:test:dig"),
        )])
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

// Digest-computation scaling: the same single-reference shape over 300 / 3,000 / 30,000 payload
// rows, isolating the digest (canonicalize-then-hash) cost from the fixed per-reference overhead.
consuming_benchmark!(
    BENCH_VERIFY_DIGEST_SCALE,
    register_case_bench_verify_digest_scale,
    DSIG_GROUP,
    "bench_verify_digest_scale",
    [
        x1(digest_document(300)),
        x10(digest_document(3_000)),
        x100(digest_document(30_000)),
    ],
    fn bench_verify_digest_scale(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);
